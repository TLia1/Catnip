//! Booting through shim (DESIGN.md, Security, Secure Boot paths, path 2).
//!
//! When shim started Catnip, a kernel signed with a Machine Owner Key is
//! not in the firmware's `db`, so the firmware's `LoadImage` refuses it.
//!
//! - Shim 16 and later publish `SHIM_IMAGE_LOADER` and replace the system
//!   table's `LoadImage` with one that also trusts MOKs: nothing to do.
//! - Older shims publish `SHIM_LOCK`, whose `Verify` checks a buffer
//!   against `db`, `dbx`, the MOK list and SBAT. Around each `LoadImage`,
//!   Catnip points the firmware's security protocols at a hook that asks
//!   the firmware first (which also measures the image into PCR 4) and,
//!   when the firmware refuses, accepts what shim's `Verify` accepts. This
//!   is systemd-boot's approach, with the order reversed so the
//!   firmware's own checks and measurements always run.
//!
//! Catnip also sets `ShimRetainProtocol`, so that shim 15.8 and later keep
//! `SHIM_LOCK` installed for what Catnip boots (a UKI's stub uses it).

use core::ffi::c_void;
use core::ptr;

use log::{info, warn};
use uefi::runtime::{self, VariableAttributes, VariableVendor};
use uefi::{Guid, Status, cstr16, guid};
use uefi_raw::Boolean;
use uefi_raw::protocol::device_path::DevicePathProtocol;
use uefi_raw::protocol::security::{Security2ArchProtocol, SecurityArchProtocol};

use crate::sync::TryLock;

const SHIM_LOCK_GUID: Guid = guid!("605dab50-e046-4300-abb6-3dd810dd8b23");
/// Shim 16 and later: its `LoadImage` replaces the firmware's.
const SHIM_IMAGE_LOADER_GUID: Guid = guid!("1f492041-fadb-4e59-9e57-7cafe73a55ab");

/// Shim's `Verify`. Shim builds with the System V ABI on x86_64, not
/// UEFI's: a long-standing quirk that every caller has to match.
#[cfg(target_arch = "x86_64")]
type Verify = unsafe extern "sysv64" fn(buffer: *const c_void, size: u32) -> Status;
#[cfg(not(target_arch = "x86_64"))]
type Verify = unsafe extern "C" fn(buffer: *const c_void, size: u32) -> Status;

/// `SHIM_LOCK`: only `Verify` is called; the other two are never touched.
#[repr(C)]
struct ShimLock {
    verify: Verify,
    hash: *const c_void,
    context: *const c_void,
}

/// What shim, if any, Catnip runs under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shim {
    /// No shim: the firmware alone decides.
    None,
    /// Shim 16 or later, whose `LoadImage` checks MOKs by itself.
    Loader,
    /// An older shim: images go through its `Verify` when the firmware
    /// refuses them.
    Lock,
}

/// The `LoadImage` hook's state: shim's `Verify`, the protocols it
/// replaced, and the buffer being loaded.
struct Hook {
    verify: Verify,
    security: *mut SecurityArchProtocol,
    security_original: Option<SecurityFn>,
    security2: *mut Security2ArchProtocol,
    security2_original: Option<Security2Fn>,
    /// The image being loaded, for the old Security protocol, which is
    /// given only its device path.
    buffer: *const u8,
    size: usize,
}

type SecurityFn = unsafe extern "efiapi" fn(*const SecurityArchProtocol, u32, *const DevicePathProtocol) -> Status;
type Security2Fn = unsafe extern "efiapi" fn(
    *const Security2ArchProtocol,
    *const DevicePathProtocol,
    *const c_void,
    usize,
    Boolean,
) -> Status;

// SAFETY: boot services run on one processor; the raw pointers are only
// followed by the hooks, while `with_verification` holds them valid.
unsafe impl Send for Hook {}

static HOOK: TryLock<Option<Hook>> = TryLock::new(None);

/// The interface of the first handle with `guid`, through `LocateProtocol`.
fn locate(guid: &Guid) -> Option<*mut c_void> {
    let table = uefi::table::system_table_raw()?;
    // SAFETY: the system table the firmware passed to Catnip stays valid
    // while boot services run.
    let services = unsafe { table.as_ref().boot_services };
    if services.is_null() {
        return None;
    }
    let mut interface = ptr::null_mut();
    // SAFETY: `services` is the live boot services table.
    let locate_protocol = unsafe { (*services).locate_protocol };
    // SAFETY: the firmware's LocateProtocol; `guid` and `interface` outlive
    // the call, and a null registration is allowed.
    let status = unsafe { locate_protocol(guid, ptr::null(), &mut interface) };
    (status == Status::SUCCESS && !interface.is_null()).then_some(interface)
}

/// Which shim loaded Catnip. Sets `ShimRetainProtocol` for an older one.
pub fn detect() -> Shim {
    if locate(&SHIM_IMAGE_LOADER_GUID).is_some() {
        info!("shim: 16 or later (image loader protocol); it checks what Catnip loads");
        return Shim::Loader;
    }
    if locate(&SHIM_LOCK_GUID).is_none() {
        return Shim::None;
    }
    info!("shim: before 16 (shim lock protocol); images the firmware refuses are checked by shim");
    let attributes = VariableAttributes::BOOTSERVICE_ACCESS | VariableAttributes::RUNTIME_ACCESS;
    if let Err(e) =
        runtime::set_variable(cstr16!("ShimRetainProtocol"), &VariableVendor(SHIM_LOCK_GUID), attributes, &[1])
    {
        warn!("shim: cannot set ShimRetainProtocol: {}", e.status());
    }
    Shim::Lock
}

/// Runs `load` (a `LoadImage` of `image`) with shim's check behind the
/// firmware's, when `shim` is an older one.
pub fn with_verification<T>(shim: Shim, image: &[u8], load: impl FnOnce() -> T) -> T {
    if shim != Shim::Lock {
        return load();
    }
    let Some(installed) = install(image) else {
        warn!("shim: cannot hook the security protocols; only the firmware checks this image");
        return load();
    };
    let result = load();
    if installed {
        uninstall();
    }
    result
}

/// Points the security protocols at the hooks. `Some(true)` if installed.
fn install(image: &[u8]) -> Option<bool> {
    let lock = locate(&SHIM_LOCK_GUID)?.cast::<ShimLock>();
    let security: *mut SecurityArchProtocol =
        locate(&SecurityArchProtocol::GUID).map_or(ptr::null_mut(), <*mut c_void>::cast);
    let security2: *mut Security2ArchProtocol =
        locate(&Security2ArchProtocol::GUID).map_or(ptr::null_mut(), <*mut c_void>::cast);
    if security.is_null() && security2.is_null() {
        return None;
    }
    let mut hook = HOOK.try_lock()?;
    if hook.is_some() {
        return Some(false);
    }
    // SAFETY: `lock` is shim's live SHIM_LOCK interface (LocateProtocol
    // found it), whose first field is `Verify`.
    let verify = unsafe { (*lock).verify };
    let mut state = Hook {
        verify,
        security,
        security_original: None,
        security2,
        security2_original: None,
        buffer: image.as_ptr(),
        size: image.len(),
    };
    if !state.security.is_null() {
        // SAFETY: a live EFI_SECURITY_ARCH_PROTOCOL instance in firmware
        // memory, which nothing else touches while boot services run on
        // this one processor; replacing its function pointer is how such
        // hooks work (systemd-boot does the same), and `uninstall` puts it
        // back.
        let security = unsafe { &mut *state.security };
        state.security_original = Some(security.file_authentication_state);
        security.file_authentication_state = security_hook;
    }
    if !state.security2.is_null() {
        // SAFETY: as above, for EFI_SECURITY2_ARCH_PROTOCOL.
        let security2 = unsafe { &mut *state.security2 };
        state.security2_original = Some(security2.file_authentication);
        security2.file_authentication = security2_hook;
    }
    *hook = Some(state);
    Some(true)
}

fn uninstall() {
    let Some(mut hook) = HOOK.try_lock() else { return };
    let Some(state) = hook.take() else { return };
    if let Some(original) = state.security_original {
        // SAFETY: the protocol `install` hooked, still installed.
        unsafe { (*state.security).file_authentication_state = original };
    }
    if let Some(original) = state.security2_original {
        // SAFETY: as above.
        unsafe { (*state.security2).file_authentication = original };
    }
}

/// Whether shim accepts `size` bytes at `buffer`.
fn shim_accepts(verify: Verify, buffer: *const c_void, size: usize) -> bool {
    let Ok(size) = u32::try_from(size) else { return false };
    if buffer.is_null() {
        return false;
    }
    // SAFETY: `buffer` holds `size` bytes (the firmware's file buffer, or
    // the image `with_verification` was given), and `verify` is shim's.
    let status = unsafe { verify(buffer, size) };
    if status == Status::SUCCESS {
        info!("shim: the image is signed with a key shim trusts");
    }
    status == Status::SUCCESS
}

unsafe extern "efiapi" fn security2_hook(
    this: *const Security2ArchProtocol,
    file: *const DevicePathProtocol,
    buffer: *const c_void,
    size: usize,
    boot_policy: Boolean,
) -> Status {
    let (original, verify) = match HOOK.try_lock().as_deref() {
        Some(Some(state)) => (state.security2_original, state.verify),
        _ => return Status::SECURITY_VIOLATION,
    };
    let Some(original) = original else { return Status::SECURITY_VIOLATION };
    // SAFETY: the firmware's own handler, called with its own arguments.
    let status = unsafe { original(this, file, buffer, size, boot_policy) };
    if status == Status::SUCCESS || !shim_accepts(verify, buffer, size) {
        return status;
    }
    Status::SUCCESS
}

unsafe extern "efiapi" fn security_hook(
    this: *const SecurityArchProtocol,
    authentication_status: u32,
    file: *const DevicePathProtocol,
) -> Status {
    let (original, verify, buffer, size) = match HOOK.try_lock().as_deref() {
        Some(Some(state)) => (state.security_original, state.verify, state.buffer, state.size),
        _ => return Status::SECURITY_VIOLATION,
    };
    let Some(original) = original else { return Status::SECURITY_VIOLATION };
    // SAFETY: the firmware's own handler, called with its own arguments.
    let status = unsafe { original(this, authentication_status, file) };
    if status == Status::SUCCESS || !shim_accepts(verify, buffer.cast(), size) {
        return status;
    }
    Status::SUCCESS
}
