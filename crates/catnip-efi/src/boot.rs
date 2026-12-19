//! Booting an entry (DESIGN.md, Booting an entry).
//!
//! Catnip never implements an OS boot protocol itself: every kind ends in
//! `LoadImage` + `StartImage`, and the kernel's EFI stub, a UKI or Windows
//! Boot Manager does the rest. If `StartImage` returns, the boot failed, and
//! [`boot`] returns a [`Failure`] for the error dialog.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use catnip_core::entry::{EfiPath, Entry, EntryKind, VolumeRef};
use catnip_core::menu::ErrorReport;
use log::{info, warn};
use uefi::boot::{self, LoadImageSource};
use uefi::proto::loaded_image::LoadedImage;
use uefi::runtime::{self, ResetType, VariableAttributes, VariableVendor};
use uefi::{CStr16, CString16, Handle, Status, cstr16};

use crate::initrd::Initrd;
use crate::shim::{self, Shim};
use crate::volume::{self, FileError};
use crate::{clock, tpm};

/// Watchdog code for `SetWatchdogTimer`; 0x0000–0xFFFF are the firmware's.
const WATCHDOG_CODE: u64 = 0x1_0000;
/// Re-armed before `StartImage`, so an OS that hangs before
/// `ExitBootServices` resets the machine instead of freezing it.
const WATCHDOG_SECS: usize = 300;

/// Size limits, checked before allocating (DESIGN.md, Hygiene).
const MAX_KERNEL: usize = 256 << 20;
const MAX_INITRD: usize = 1 << 30;
const MAX_EFI_APP: usize = 128 << 20;
/// A UKI carries its initramfs, which may hold firmware for every GPU.
const MAX_UKI: usize = 512 << 20;

/// `EFI_OS_INDICATIONS_BOOT_TO_FW_UI` in `OsIndications`.
const BOOT_TO_FW_UI: u64 = 0x1;

/// Why a boot attempt came back.
#[derive(Debug)]
pub struct Failure {
    pub summary: String,
    pub status: Status,
}

impl Failure {
    fn new(summary: String, status: Status) -> Self {
        Self { summary, status }
    }

    fn file(what: &str, path: &EfiPath, error: &FileError) -> Self {
        Self::new(format!("Could not read the {what} {path}: {error}."), error.status())
    }

    /// The error dialog for this failure.
    pub fn report(&self, entry: &Entry) -> ErrorReport {
        ErrorReport {
            title: format!("Could not boot {}", entry.title),
            lines: vec![self.summary.clone(), String::new(), format!("EFI status: {}", self.status)],
        }
    }
}

/// Disables the watchdog the firmware armed before starting Catnip, while
/// the menu waits for the user.
pub fn disarm_watchdog() {
    if let Err(e) = boot::set_watchdog_timer(0, WATCHDOG_CODE, None) {
        warn!("could not disable the watchdog: {e}");
    }
}

/// What a boot needs besides the entry.
#[derive(Clone, Copy)]
struct Ctx<'a> {
    entry: &'a Entry,
    shim: Shim,
}

/// Boots `entry`, through `shim`'s checks if it is an older one. Returns
/// only if that failed. `leave` puts the handoff frame on screen, just
/// before `StartImage` (DESIGN.md, Handoff).
pub fn boot(entry: &Entry, shim: Shim, leave: &mut dyn FnMut()) -> Failure {
    let ctx = Ctx { entry, shim };
    match &entry.kind {
        EntryKind::Linux { volume, kernel, initrds, cmdline, legacy_initrd } => {
            linux(ctx, volume, kernel, initrds, &linux_cmdline(cmdline, initrds, *legacy_initrd), leave)
        }
        EntryKind::Uki { volume, path, cmdline, .. } => {
            efi_app(ctx, volume, path, cmdline.as_deref(), "Unified Kernel Image", MAX_UKI, leave)
        }
        EntryKind::Efi { volume, path, args } => {
            efi_app(ctx, volume, path, args.as_deref(), "EFI application", MAX_EFI_APP, leave)
        }
        EntryKind::FirmwareSetup => firmware_setup(),
        EntryKind::Reboot => reset(ResetType::COLD),
        EntryKind::Shutdown => reset(ResetType::SHUTDOWN),
    }
}

/// The command line, with an `initrd=` argument per initrd for kernels too
/// old to ask for LoadFile2 when `legacy` is set.
fn linux_cmdline(cmdline: &str, initrds: &[EfiPath], legacy: bool) -> String {
    let mut out = String::from(cmdline);
    for path in initrds.iter().filter(|_| legacy) {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str("initrd=");
        out.push_str(path.as_str());
    }
    out
}

/// A Linux kernel through its EFI stub: the command line in `LoadOptions`,
/// the initrds over LoadFile2. Initrds are read from the kernel's volume,
/// as the Boot Loader Specification requires, and before anything is loaded,
/// so that a missing file is reported here rather than as a kernel panic.
fn linux(
    ctx: Ctx<'_>,
    volume: &VolumeRef,
    kernel: &EfiPath,
    initrds: &[EfiPath],
    cmdline: &str,
    leave: &mut dyn FnMut(),
) -> Failure {
    let volume = match volume::resolve(volume, kernel) {
        Ok(handle) => handle,
        Err(e) => return Failure::file("kernel", kernel, &e),
    };
    let mut initrd = Vec::new();
    for path in initrds {
        match volume::read_into(volume, path, MAX_INITRD, &mut initrd) {
            Ok(size) => info!("initrd {path}: {size} bytes"),
            Err(e) => return Failure::file("initrd", path, &e),
        }
        catnip_core::initrd::pad(&mut initrd);
    }
    let options = match load_options(cmdline) {
        Ok(options) => options,
        Err(failure) => return failure,
    };
    let image = match load(ctx, volume, kernel, MAX_KERNEL, "kernel") {
        Ok(image) => image,
        Err(failure) => return failure,
    };
    if let Some(options) = &options
        && let Err(failure) = set_load_options(image, options)
    {
        let _ = boot::unload_image(image);
        return failure;
    }
    let initrd = if initrd.is_empty() {
        None
    } else {
        match Initrd::install(initrd) {
            Ok(initrd) => Some(initrd),
            Err(status) => {
                let _ = boot::unload_image(image);
                return Failure::new("Could not hand the initrd to the kernel (LoadFile2).".into(), status);
            }
        }
    };
    info!("starting {kernel} with command line: {cmdline}");
    measure_cmdline(ctx, Some(cmdline));
    let failure = start(image, kernel, leave);
    drop(initrd);
    failure
}

/// Any other EFI application: a UKI, Windows Boot Manager, another loader,
/// a tool. A UKI's stub takes `args` as the command line in place of its
/// embedded one, unless Secure Boot is on.
fn efi_app(
    ctx: Ctx<'_>,
    volume: &VolumeRef,
    path: &EfiPath,
    args: Option<&str>,
    what: &str,
    max: usize,
    leave: &mut dyn FnMut(),
) -> Failure {
    let volume = match volume::resolve(volume, path) {
        Ok(handle) => handle,
        Err(e) => return Failure::file(what, path, &e),
    };
    let options = match load_options(args.unwrap_or_default()) {
        Ok(options) => options,
        Err(failure) => return failure,
    };
    let image = match load(ctx, volume, path, max, what) {
        Ok(image) => image,
        Err(failure) => return failure,
    };
    if let Some(options) = &options
        && let Err(failure) = set_load_options(image, options)
    {
        let _ = boot::unload_image(image);
        return failure;
    }
    match args {
        Some(args) => info!("starting {path} with arguments: {args}"),
        None => info!("starting {path}"),
    }
    measure_cmdline(ctx, args);
    start(image, path, leave)
}

/// Measures the command line handed over, into PCR 12, the way
/// systemd-boot does for Type #1 entries. A UKI's stub measures its own.
fn measure_cmdline(ctx: Ctx<'_>, options: Option<&str>) {
    if let Some(line) = catnip_core::measure::measured_cmdline(ctx.entry, options).filter(|line| !line.is_empty()) {
        tpm::measure_cmdline(line);
    }
}

/// Reads an image into memory and loads it from there. Reading it ourselves
/// gives a precise error for a missing or oversized file, and a buffer for
/// shim to check; the device path tells the image where it came from.
fn load(ctx: Ctx<'_>, volume: Handle, path: &EfiPath, max: usize, what: &str) -> Result<Handle, Failure> {
    let mut data = Vec::new();
    volume::read_into(volume, path, max, &mut data).map_err(|e| Failure::file(what, path, &e))?;
    let device_path = volume::file_device_path(volume, path).map_err(|e| Failure::file(what, path, &e))?;
    let source = LoadImageSource::FromBuffer { buffer: &data, file_path: Some(&device_path) };
    // LoadImage copies the image, so `data` can go once it returns. Under
    // Secure Boot, this is where the firmware (or shim) checks the
    // signature, and where the firmware measures the image into PCR 4.
    shim::with_verification(ctx.shim, &data, || boot::load_image(boot::image_handle(), source)).map_err(|e| {
        if e.status() == Status::SECURITY_VIOLATION || e.status() == Status::ACCESS_DENIED {
            Failure::new(
                format!("Secure Boot refused {path}: it is not signed with a key this machine trusts."),
                e.status(),
            )
        } else {
            Failure::new(format!("The firmware refused to load {path}."), e.status())
        }
    })
}

/// A command line as the NUL-terminated UCS-2 string `LoadOptions` carries,
/// or `None` for an empty one.
fn load_options(text: &str) -> Result<Option<CString16>, Failure> {
    if text.is_empty() {
        return Ok(None);
    }
    CString16::try_from(text).map(Some).map_err(|_| {
        Failure::new(
            "The command line holds characters UEFI cannot pass (NUL or outside UCS-2).".into(),
            Status::INVALID_PARAMETER,
        )
    })
}

/// Points the loaded image's `LoadOptions` at `options`, which must outlive
/// the image's start.
fn set_load_options(image: Handle, options: &CStr16) -> Result<(), Failure> {
    let failed = |e: uefi::Error| Failure::new("Could not set the image's load options.".into(), e.status());
    let mut loaded = boot::open_protocol_exclusive::<LoadedImage>(image).map_err(failed)?;
    let size = u32::try_from(options.num_bytes())
        .map_err(|_| Failure::new("The command line is too long.".into(), Status::BAD_BUFFER_SIZE))?;
    // SAFETY: `options` lives until after `start` returns (the callers hold
    // it across that call), and the image only reads it while it runs.
    unsafe { loaded.set_load_options(options.as_ptr().cast(), size) };
    Ok(())
}

/// Hands over to the image, after the handoff frame. Comes back only if
/// it failed or exited.
fn start(image: Handle, path: &EfiPath, leave: &mut dyn FnMut()) -> Failure {
    info!("handing over at {} us", clock::now_us());
    leave();
    crate::vars::set_volatile_str(catnip_core::bli::LOADER_TIME_EXEC_USEC, &format!("{}", clock::since_reset_us()));
    if let Err(e) = boot::set_watchdog_timer(WATCHDOG_SECS, WATCHDOG_CODE, None) {
        warn!("could not arm the watchdog: {e}");
    }
    let result = boot::start_image(image);
    disarm_watchdog();
    // An application that exited was unloaded by the firmware already, and
    // this fails harmlessly; one that never started is still loaded.
    let _ = boot::unload_image(image);
    match result {
        Ok(()) => Failure::new(format!("{path} exited without booting anything."), Status::ABORTED),
        Err(e) => Failure::new(format!("{path} returned an error."), e.status()),
    }
}

/// Whether the firmware can reboot into its setup screen on request.
pub fn firmware_setup_supported() -> bool {
    read_u64(cstr16!("OsIndicationsSupported")).is_some_and(|bits| bits & BOOT_TO_FW_UI != 0)
}

fn firmware_setup() -> Failure {
    let bits = read_u64(cstr16!("OsIndications")).unwrap_or(0) | BOOT_TO_FW_UI;
    let attributes =
        VariableAttributes::NON_VOLATILE | VariableAttributes::BOOTSERVICE_ACCESS | VariableAttributes::RUNTIME_ACCESS;
    if let Err(e) = runtime::set_variable(
        cstr16!("OsIndications"),
        &VariableVendor::GLOBAL_VARIABLE,
        attributes,
        &bits.to_le_bytes(),
    ) {
        return Failure::new("Could not ask the firmware to open its setup screen.".into(), e.status());
    }
    reset(ResetType::COLD)
}

fn reset(kind: ResetType) -> Failure {
    runtime::reset(kind, Status::SUCCESS, None);
    // Only reached if the firmware ignores ResetSystem.
    Failure::new("The firmware ignored the reset request.".into(), Status::UNSUPPORTED)
}

fn read_u64(name: &CStr16) -> Option<u64> {
    let mut buf = [0u8; 8];
    let (data, _) = runtime::get_variable(name, &VariableVendor::GLOBAL_VARIABLE, &mut buf).ok()?;
    Some(u64::from_le_bytes(data.try_into().ok()?))
}
