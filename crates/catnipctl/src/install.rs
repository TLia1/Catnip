//! `catnipctl install` and `catnipctl update` (DESIGN.md, catnipctl):
//! copy the packaged bootloader onto the ESP, and give it a boot entry in
//! NVRAM.
//!
//! The boot entry is a `Boot####` variable holding an `EFI_LOAD_OPTION`:
//! a hard-drive device path node (the ESP's GPT partition) and a file
//! path node (`\EFI\catnip\catnipx64.efi`). `install` adds it at the end
//! of `BootOrder`, which leaves the machine booting what it booted before;
//! `--set-first` puts it first, which makes Catnip the boot loader, and
//! `--bootnext` boots it once.
//!
//! For Secure Boot (DESIGN.md, Secure Boot paths), the copy on the ESP is
//! signed with sbctl's keys when sbctl has some ([`crate::sign`]), and
//! `--shim` installs shim in front of Catnip: the boot entry then starts
//! shim, with Catnip's path as its load option.

use std::fs;
use std::path::{Path, PathBuf};

use catnip_core::discover::Role;
use catnip_core::guid::Guid;
use catnip_core::version;

use crate::efivars::{Efivars, GLOBAL_GUID};
use crate::sign::{self, Mode};
use crate::volumes;

/// Where the package puts the bootloader and the themes.
pub const PACKAGED_DIR: &str = "/usr/lib/catnip";
pub const PACKAGED_THEMES: &str = "/usr/share/catnip/themes";
/// The bootloader's name and folder on the ESP, and the names firmware
/// and shim look for, for the architecture catnipctl was built for.
#[cfg(not(target_arch = "aarch64"))]
mod names {
    pub const EFI_NAME: &str = "catnipx64.efi";
    pub const REMOVABLE: &str = "EFI/BOOT/BOOTX64.EFI";
    pub const SHIM: &str = "shimx64.efi";
    pub const MOK_MANAGER: &str = "mmx64.efi";
    /// What shim starts when its load options name nothing.
    pub const SHIM_DEFAULT: &str = "grubx64.efi";
}
#[cfg(target_arch = "aarch64")]
mod names {
    pub const EFI_NAME: &str = "catnipaa64.efi";
    pub const REMOVABLE: &str = "EFI/BOOT/BOOTAA64.EFI";
    pub const SHIM: &str = "shimaa64.efi";
    pub const MOK_MANAGER: &str = "mmaa64.efi";
    pub const SHIM_DEFAULT: &str = "grubaa64.efi";
}
use names::REMOVABLE;
pub use names::{EFI_NAME, MOK_MANAGER, SHIM, SHIM_DEFAULT};
pub const ESP_DIR: &str = "EFI/catnip";
const LABEL: &str = "Catnip";
/// The marker `catnip-efi` carries, followed by its version and a NUL.
const VERSION_MARKER: &[u8] = b"catnip-version:";

pub const INSTALL_USAGE: &str = "\
usage: catnipctl install [--esp DIR] [--source FILE] [--removable]
                         [--set-first | --bootnext] [--no-nvram]
                         [--sign | --no-sign] [--shim FILE]

Copies the bootloader to ESP/EFI/catnip/catnipx64.efi (and the bundled themes
to ESP/EFI/catnip/themes, when missing), then creates or updates the NVRAM
boot entry \"Catnip\". The entry goes at the end of the boot order: the
current boot loader stays the default until you choose otherwise.

When sbctl is installed and has keys, the copy is signed with them
(`sbctl sign`) before it replaces the old one.

  --esp DIR      the ESP's mount point (default: found among /efi, /boot,
                 /boot/efi)
  --source FILE  the catnipx64.efi to install (default: /usr/lib/catnip)
  --removable    also install as EFI/BOOT/BOOTX64.EFI, the path firmware
                 boots with no boot entry (replacing whatever is there)
  --set-first    put Catnip first in the boot order: it becomes the boot
                 loader
  --bootnext     boot Catnip on the next boot only (BootNext), to try it
  --no-nvram     copy the files only
  --sign         sign with sbctl, or fail if sbctl has no keys
  --no-sign      never sign
  --shim FILE    install FILE (a signed shimx64.efi) as
                 ESP/EFI/catnip/shimx64.efi, with MokManager from the same
                 folder, and boot Catnip through it; with --removable, shim
                 becomes BOOTX64.EFI and Catnip EFI/BOOT/grubx64.efi
";

pub const UPDATE_USAGE: &str = "\
usage: catnipctl update [--esp DIR] [--source FILE] [--force]
                        [--sign | --no-sign]

Replaces ESP/EFI/catnip/catnipx64.efi with the packaged one when that is
newer, and the removable copy too (EFI/BOOT/BOOTX64.EFI, or grubx64.efi
behind shim) if it is a copy of Catnip. The package's pacman hook runs this.
--force also installs an older or equal version.

When sbctl has keys, the new copy is signed with them (as with install), and
an installed copy of this same version that is not signed yet gets signed.
";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub esp: Option<PathBuf>,
    pub source: Option<PathBuf>,
    pub removable: bool,
    pub set_first: bool,
    pub bootnext: bool,
    pub no_nvram: bool,
    pub force: bool,
    pub sign: Mode,
    pub shim: Option<PathBuf>,
}

impl Options {
    /// `update` takes `--force` and not the NVRAM options.
    pub fn parse(args: &[String], update: bool) -> Result<Self, String> {
        let mut options = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
                _ => (arg.as_str(), None),
            };
            let mut value = || inline.clone().or_else(|| args.next().cloned()).ok_or(format!("{name} needs a value"));
            match (name, update) {
                ("--esp", _) => options.esp = Some(value()?.into()),
                ("--source", _) => options.source = Some(value()?.into()),
                ("--force", true) => options.force = true,
                ("--sign", _) if options.sign != Mode::Never => options.sign = Mode::Always,
                ("--no-sign", _) if options.sign != Mode::Always => options.sign = Mode::Never,
                ("--sign" | "--no-sign", _) => return Err("--sign and --no-sign contradict each other".into()),
                ("--shim", false) => options.shim = Some(value()?.into()),
                ("--removable", false) => options.removable = true,
                ("--set-first", false) => options.set_first = true,
                ("--bootnext", false) => options.bootnext = true,
                ("--no-nvram", false) => options.no_nvram = true,
                _ => return Err(format!("unknown argument `{arg}`")),
            }
        }
        if options.no_nvram && (options.set_first || options.bootnext) {
            return Err("--no-nvram leaves the boot order alone; drop --set-first and --bootnext".into());
        }
        Ok(options)
    }
}

/// The ESP to install on.
struct Esp {
    root: PathBuf,
    device: Option<PathBuf>,
}

fn find_esp(esp: Option<&Path>) -> Result<Esp, String> {
    let found = volumes::find(esp, None);
    let volume = found
        .iter()
        .find(|v| v.info.role == Role::Esp)
        .ok_or("no ESP found among /efi, /boot and /boot/efi; pass --esp DIR")?;
    let root = volume.root.clone();
    let canonical = fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
    let device = volumes::fat_mounts().into_iter().find(|m| m.path == canonical).map(|m| m.device);
    Ok(Esp { root, device })
}

fn source(options: &Options) -> PathBuf {
    options.source.clone().unwrap_or_else(|| Path::new(PACKAGED_DIR).join(EFI_NAME))
}

pub fn install(options: &Options) -> Result<(), String> {
    let source = source(options);
    let binary = fs::read(&source).map_err(|e| format!("cannot read {}: {e}", source.display()))?;
    let shim = options.shim.as_deref().map(ShimFiles::read).transpose()?;
    let esp = find_esp(options.esp.as_deref())?;
    let sign = sign::wanted(options.sign)?;
    let dir = esp.root.join(ESP_DIR);
    let target = dir.join(EFI_NAME);
    let signed = put(&binary, &target, sign)?;
    println!(
        "Installed Catnip {} as {}{}",
        version_of(&binary).unwrap_or("?".into()),
        target.display(),
        if sign { ", signed with sbctl's keys" } else { "" }
    );
    if let Some(shim) = &shim {
        shim.install(&dir.join(SHIM), &dir.join(MOK_MANAGER))?;
    }
    if options.removable {
        let removable = esp.root.join(REMOVABLE);
        match &shim {
            None => {
                put(&binary, &removable, sign)?;
                println!("Installed it as {} too", removable.display());
            }
            Some(shim) => {
                let boot_dir = esp.root.join("EFI/BOOT");
                shim.install(&removable, &boot_dir.join(MOK_MANAGER))?;
                put(&binary, &boot_dir.join(SHIM_DEFAULT), sign)?;
                println!("Installed it as {} too, behind shim", boot_dir.join(SHIM_DEFAULT).display());
            }
        }
    }
    let themes = Path::new(PACKAGED_THEMES);
    if themes.is_dir() {
        let to = esp.root.join(ESP_DIR).join("themes");
        let copied = copy_missing(themes, &to)?;
        if copied > 0 {
            println!("Copied {copied} theme file(s) to {}", to.display());
        }
    }
    let vars = Efivars::system();
    warn_if_unsigned(&vars, signed);
    if options.no_nvram {
        return Ok(());
    }

    if !vars.available() {
        return Err(format!(
            "{} does not exist, so no boot entry can be made (did this system boot through UEFI?); \
             the files are in place: --no-nvram skips this step",
            vars.dir().display()
        ));
    }
    let device = esp.device.ok_or("cannot tell which partition the ESP is mounted from")?;
    let partition = Partition::of(&device)?;
    let catnip = esp_path(EFI_NAME);
    let shim_path = esp_path(SHIM);
    // Behind shim, the entry starts shim and names Catnip in its load
    // options, which shim reads as the loader to start.
    let (loader, data) = match &shim {
        Some(_) => (shim_path.clone(), utf16z(&catnip)),
        None => (catnip.clone(), Vec::new()),
    };
    let option = load_option(LABEL, &partition, &loader, &data);

    let entries = boot_entries(&vars);
    let mine = |data: &[u8]| is_ours(data, &catnip) || is_ours(data, &shim_path);
    let number = match entries.iter().find(|(_, data)| mine(data)) {
        Some((number, _)) => *number,
        None => (0..=0xffffu16).find(|n| !entries.iter().any(|(m, _)| m == n)).ok_or("no free Boot#### number")?,
    };
    let name = format!("Boot{number:04X}");
    let through = if shim.is_some() { format!(" (through {loader})") } else { String::new() };
    if vars.set(&name, GLOBAL_GUID, &option)? {
        println!(
            "Boot entry {name} \"{LABEL}\": {catnip}{through} on partition {} of {}",
            partition.number, partition.disk
        );
    } else {
        println!("Boot entry {name} \"{LABEL}\" is already in place");
    }

    let order = vars.get("BootOrder", GLOBAL_GUID)?.map(|d| decode_order(&d)).unwrap_or_default();
    let new_order = place(&order, number, options.set_first);
    if new_order != order {
        vars.set("BootOrder", GLOBAL_GUID, &encode_order(&new_order))?;
    }
    let shown: Vec<String> = new_order.iter().map(|n| format!("{n:04X}")).collect();
    println!("BootOrder: {}", shown.join(","));
    if options.set_first {
        println!(
            "Catnip is now the first boot entry. Your previous boot loader stays installed and in the boot order."
        );
    } else if options.bootnext {
        vars.set("BootNext", GLOBAL_GUID, &number.to_le_bytes())?;
        println!("BootNext: {number:04X}. The next boot starts Catnip; the one after, your current boot loader again.");
    } else {
        println!("Your current boot loader is still first. `catnipctl install --bootnext` tries Catnip once.");
    }
    Ok(())
}

pub fn update(options: &Options) -> Result<(), String> {
    let source = source(options);
    let binary = fs::read(&source).map_err(|e| format!("cannot read {}: {e}", source.display()))?;
    // No ESP mounted (a chroot before it is mounted, a container): nothing
    // to update, and the pacman hook must not fail over it.
    let esp = match find_esp(options.esp.as_deref()) {
        Ok(esp) => esp,
        Err(e) if options.esp.is_none() => {
            println!("Catnip is not on any ESP ({e}); `catnipctl install` installs it.");
            return Ok(());
        }
        Err(e) => return Err(e),
    };
    let target = esp.root.join(ESP_DIR).join(EFI_NAME);
    let installed = match fs::read(&target) {
        Ok(installed) => installed,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            println!("Catnip is not installed on {}; `catnipctl install` installs it.", esp.root.display());
            return Ok(());
        }
        Err(e) => return Err(format!("cannot read {}: {e}", target.display())),
    };
    let sign = sign::wanted(options.sign)?;
    // The removable copies are replaced only if they are this same Catnip.
    let copies: Vec<PathBuf> = [esp.root.join(REMOVABLE), esp.root.join("EFI/BOOT").join(SHIM_DEFAULT)]
        .into_iter()
        .filter(|path| fs::read(path).is_ok_and(|data| sign::same_program(&data, &installed)))
        .collect();
    if sign::same_program(&installed, &binary) {
        if sign && !sign::is_signed(&installed) {
            put(&binary, &target, true)?;
            println!("Signed Catnip {} in {}", version_of(&binary).as_deref().unwrap_or("?"), target.display());
            for copy in &copies {
                put(&binary, copy, true)?;
                println!("Signed {} too", copy.display());
            }
        } else {
            println!("Catnip on {} is up to date.", esp.root.display());
        }
        return Ok(());
    }
    let (new, old) = (version_of(&binary), version_of(&installed));
    let older = matches!((&new, &old), (Some(n), Some(o)) if version::compare(n, o).is_le());
    if older && !options.force {
        println!(
            "The ESP has Catnip {}, the package {}: leaving it (--force replaces it).",
            old.as_deref().unwrap_or("?"),
            new.as_deref().unwrap_or("?")
        );
        return Ok(());
    }
    let signed = put(&binary, &target, sign)?;
    println!(
        "Updated Catnip {} to {} in {}{}",
        old.as_deref().unwrap_or("?"),
        new.as_deref().unwrap_or("?"),
        target.display(),
        if sign { ", signed with sbctl's keys" } else { "" }
    );
    for copy in &copies {
        put(&binary, copy, sign)?;
        println!("Updated {} too", copy.display());
    }
    warn_if_unsigned(&Efivars::system(), signed);
    Ok(())
}

/// `\EFI\catnip\NAME`, as a load option's file path node has it.
fn esp_path(name: &str) -> String {
    format!("\\{}\\{name}", ESP_DIR.replace('/', "\\"))
}

/// Says so when Secure Boot is on and what was installed is not signed:
/// the firmware (or shim) would refuse it at the next boot.
fn warn_if_unsigned(vars: &Efivars, signed: bool) {
    let secure_boot = vars.get("SecureBoot", GLOBAL_GUID).ok().flatten().is_some_and(|v| v == [1]);
    if secure_boot && !signed {
        eprintln!(
            "warning: Secure Boot is on and {EFI_NAME} is not signed, so the firmware will refuse to start it. \
             Sign it with sbctl (sbctl create-keys, sbctl enroll-keys, then catnipctl update --sign), \
             or boot it through shim with a Machine Owner Key (docs/secure-boot.md)."
        );
    }
}

/// A signed shim and, from the same folder, MokManager.
struct ShimFiles {
    shim: Vec<u8>,
    mok_manager: Option<Vec<u8>>,
}

impl ShimFiles {
    fn read(path: &Path) -> Result<Self, String> {
        let shim = fs::read(path).map_err(|e| format!("--shim: cannot read {}: {e}", path.display()))?;
        catnip_core::pe::parse(&shim).map_err(|e| format!("--shim: {} is {e}", path.display()))?;
        if !sign::is_signed(&shim) {
            eprintln!("warning: {} is not signed: firmware with Secure Boot on refuses it", path.display());
        }
        let mok_path = path.with_file_name(MOK_MANAGER);
        let mok_manager = fs::read(&mok_path).ok();
        if mok_manager.is_none() {
            eprintln!(
                "warning: no {} next to {}: without MokManager, shim cannot enroll a key (mokutil --import)",
                MOK_MANAGER,
                path.display()
            );
        }
        Ok(Self { shim, mok_manager })
    }

    fn install(&self, shim: &Path, mok_manager: &Path) -> Result<(), String> {
        copy_in(&self.shim, shim)?;
        println!("Installed shim as {}", shim.display());
        if let Some(data) = &self.mok_manager {
            copy_in(data, mok_manager)?;
            println!("Installed MokManager as {}", mok_manager.display());
        }
        Ok(())
    }
}

/// Writes `data` to `path` like [`copy_in`], signed with sbctl's keys
/// first if `sign`. Returns whether what is now at `path` is signed.
fn put(data: &[u8], path: &Path, sign: bool) -> Result<bool, String> {
    if !sign {
        copy_in(data, path)?;
        return Ok(sign::is_signed(data));
    }
    let tmp = write_tmp(data, path)?;
    if let Err(e) = sign::sign(&tmp) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))?;
    Ok(true)
}

/// The version a `catnipx64.efi` carries, from its marker.
pub fn version_of(binary: &[u8]) -> Option<String> {
    let at = binary.windows(VERSION_MARKER.len()).position(|w| w == VERSION_MARKER)? + VERSION_MARKER.len();
    let rest = &binary[at..];
    let end = rest.iter().take(64).position(|&b| b == 0)?;
    std::str::from_utf8(&rest[..end]).ok().map(String::from)
}

/// Writes `data` to `path` through a temporary file and a rename,
/// making the folders it needs.
fn copy_in(data: &[u8], path: &Path) -> Result<(), String> {
    let tmp = write_tmp(data, path)?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
}

/// Writes `data` next to `path`, making the folders it needs; returns the
/// temporary file's path.
fn write_tmp(data: &[u8], path: &Path) -> Result<PathBuf, String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("catnip-tmp");
    fs::write(&tmp, data).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    Ok(tmp)
}

/// Copies the files under `from` that are missing under `to`: a theme
/// the user changed on the ESP stays as it is. Returns how many.
fn copy_missing(from: &Path, to: &Path) -> Result<usize, String> {
    let mut copied = 0;
    let entries = fs::read_dir(from).map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    for entry in entries.flatten() {
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if src.is_dir() {
            copied += copy_missing(&src, &dst)?;
        } else if !dst.exists() {
            let data = fs::read(&src).map_err(|e| format!("cannot read {}: {e}", src.display()))?;
            copy_in(&data, &dst)?;
            copied += 1;
        }
    }
    Ok(copied)
}

/// A GPT partition as a hard-drive device path node describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Partition {
    pub disk: String,
    pub number: u32,
    /// In the disk's logical blocks.
    pub start: u64,
    pub size: u64,
    pub partuuid: Guid,
}

impl Partition {
    /// From sysfs and udev, for the block device `device` (`/dev/nvme0n1p1`).
    fn of(device: &Path) -> Result<Self, String> {
        let real = fs::canonicalize(device).map_err(|e| format!("{}: {e}", device.display()))?;
        let name = real.file_name().and_then(|n| n.to_str()).ok_or("bad device name")?.to_string();
        let sys = Path::new("/sys/class/block").join(&name);
        let read = |file: &str| {
            fs::read_to_string(sys.join(file))
                .map_err(|e| format!("cannot read {}: {e}", sys.join(file).display()))
                .map(|s| s.trim().to_string())
        };
        let number: u32 = read("partition")?.parse().map_err(|_| format!("{name} is not a partition"))?;
        let start: u64 = read("start")?.parse().map_err(|_| "bad partition start")?;
        let size: u64 = read("size")?.parse().map_err(|_| "bad partition size")?;
        // The disk: the partition's parent in sysfs.
        let disk_dir = fs::canonicalize(&sys).ok().and_then(|p| p.parent().map(Path::to_path_buf)).ok_or("no disk")?;
        let disk = disk_dir.file_name().and_then(|n| n.to_str()).unwrap_or("?").to_string();
        let block: u64 = fs::read_to_string(disk_dir.join("queue/logical_block_size"))
            .ok()
            .and_then(|s| s.trim().parse().ok())
            .unwrap_or(512);
        let partuuid = volumes::partition(device).partuuid.ok_or_else(|| {
            format!(
                "cannot find the PARTUUID of {} (is it a GPT partition? catnipctl reads the GPT as root)",
                device.display()
            )
        })?;
        // sysfs counts 512-byte sectors whatever the disk's block size.
        Ok(Self {
            disk: format!("/dev/{disk}"),
            number,
            start: start * 512 / block,
            size: size * 512 / block,
            partuuid,
        })
    }
}

/// A GUID as UEFI lays it out in memory: the first three fields little-endian.
fn guid_bytes(guid: Guid) -> [u8; 16] {
    let b = guid.bytes();
    let mut out = b;
    out[..4].copy_from_slice(&[b[3], b[2], b[1], b[0]]);
    out[4..6].copy_from_slice(&[b[5], b[4]]);
    out[6..8].copy_from_slice(&[b[7], b[6]]);
    out
}

fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// An `EFI_LOAD_OPTION`, active, booting `loader` on `partition` and
/// passing it `data` as its load options.
pub fn load_option(label: &str, partition: &Partition, loader: &str, data: &[u8]) -> Vec<u8> {
    let mut path = Vec::new();
    // Hard drive: media (4), subtype 1, 42 bytes.
    path.extend_from_slice(&[4, 1, 42, 0]);
    path.extend_from_slice(&partition.number.to_le_bytes());
    path.extend_from_slice(&partition.start.to_le_bytes());
    path.extend_from_slice(&partition.size.to_le_bytes());
    path.extend_from_slice(&guid_bytes(partition.partuuid));
    path.extend_from_slice(&[2, 2]); // GPT, GUID signature
    // File path: media (4), subtype 4.
    let file = utf16z(loader);
    path.extend_from_slice(&[4, 4]);
    path.extend_from_slice(&((4 + file.len()) as u16).to_le_bytes());
    path.extend_from_slice(&file);
    // End of the whole path.
    path.extend_from_slice(&[0x7f, 0xff, 4, 0]);

    let mut out = Vec::new();
    out.extend_from_slice(&1u32.to_le_bytes()); // LOAD_OPTION_ACTIVE
    out.extend_from_slice(&(path.len() as u16).to_le_bytes());
    out.extend(utf16z(label));
    out.extend(path);
    out.extend_from_slice(data);
    out
}

/// Whether a load option boots `loader` (by its file path node), whatever
/// its label and partition: the entry to update rather than duplicate.
fn is_ours(option: &[u8], loader: &str) -> bool {
    let wanted: Vec<u16> = loader.to_ascii_lowercase().encode_utf16().collect();
    let units: Vec<u16> = option.as_chunks::<2>().0.iter().map(|&p| u16::from_le_bytes(p)).collect();
    // Unaligned too: try both byte phases.
    let odd: Vec<u16> =
        option.get(1..).unwrap_or_default().as_chunks::<2>().0.iter().map(|&p| u16::from_le_bytes(p)).collect();
    let lower = |u: &u16| if (u16::from(b'A')..=u16::from(b'Z')).contains(u) { u + 32 } else { *u };
    [units, odd].iter().any(|units| {
        let units: Vec<u16> = units.iter().map(lower).collect();
        units.windows(wanted.len()).any(|w| w == wanted.as_slice())
    })
}

/// Every `Boot####` variable, with its number.
fn boot_entries(vars: &Efivars) -> Vec<(u16, Vec<u8>)> {
    vars.names(GLOBAL_GUID)
        .into_iter()
        .filter_map(|name| {
            let hex = name.strip_prefix("Boot")?;
            if hex.len() != 4 {
                return None;
            }
            let number = u16::from_str_radix(hex, 16).ok()?;
            Some((number, vars.get(&name, GLOBAL_GUID).ok()??))
        })
        .collect()
}

pub fn decode_order(data: &[u8]) -> Vec<u16> {
    data.as_chunks::<2>().0.iter().map(|&p| u16::from_le_bytes(p)).collect()
}

fn encode_order(order: &[u16]) -> Vec<u8> {
    order.iter().flat_map(|n| n.to_le_bytes()).collect()
}

/// The boot order with `number` first, or at the end if it is not there.
fn place(order: &[u16], number: u16, first: bool) -> Vec<u16> {
    if first {
        let mut out = vec![number];
        out.extend(order.iter().copied().filter(|&n| n != number));
        out
    } else if order.contains(&number) {
        order.to_vec()
    } else {
        let mut out = order.to_vec();
        out.push(number);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn esp() -> Partition {
        Partition {
            disk: "/dev/vda".into(),
            number: 1,
            start: 2048,
            size: 1_048_576,
            partuuid: Guid::parse("ca7c0de0-0000-4000-8000-000000000e5b").unwrap(),
        }
    }

    #[test]
    fn load_option_layout() {
        let option = load_option("Catnip", &esp(), "\\EFI\\catnip\\catnipx64.efi", &[]);
        assert_eq!(&option[..4], &[1, 0, 0, 0]);
        let path_len = u16::from_le_bytes([option[4], option[5]]) as usize;
        let label_len = utf16z("Catnip").len();
        let path = &option[6 + label_len..];
        assert_eq!(path.len(), path_len);
        assert_eq!(&path[..4], &[4, 1, 42, 0]);
        assert_eq!(u32::from_le_bytes(path[4..8].try_into().unwrap()), 1);
        assert_eq!(u64::from_le_bytes(path[8..16].try_into().unwrap()), 2048);
        // The GUID's first field, little-endian.
        assert_eq!(&path[24..28], &[0xe0, 0x0d, 0x7c, 0xca]);
        assert_eq!(&path[40..42], &[2, 2]);
        assert_eq!(&path[42..44], &[4, 4]);
        assert_eq!(&path[path.len() - 4..], &[0x7f, 0xff, 4, 0]);
        assert!(is_ours(&option, "\\EFI\\catnip\\catnipx64.efi"));
        assert!(is_ours(&option, "\\efi\\CATNIP\\catnipx64.efi"));
        assert!(!is_ours(&option, "\\EFI\\systemd\\systemd-bootx64.efi"));
    }

    #[test]
    fn load_option_through_shim() {
        let catnip = esp_path(EFI_NAME);
        let option = load_option("Catnip", &esp(), &esp_path(SHIM), &utf16z(&catnip));
        let path_len = u16::from_le_bytes([option[4], option[5]]) as usize;
        let data = &option[6 + utf16z("Catnip").len() + path_len..];
        assert_eq!(data, utf16z(&catnip), "shim reads its load options as the loader to start");
        assert_eq!(catnip, format!("\\EFI\\catnip\\{EFI_NAME}"));
        assert!(is_ours(&option, &catnip), "an entry through shim is still Catnip's");
        assert!(is_ours(&option, &esp_path(SHIM)));
    }

    #[test]
    fn boot_order() {
        assert_eq!(place(&[0, 3], 5, false), [0, 3, 5]);
        assert_eq!(place(&[0, 5, 3], 5, false), [0, 5, 3]);
        assert_eq!(place(&[0, 5, 3], 5, true), [5, 0, 3]);
        assert_eq!(decode_order(&encode_order(&[1, 0x2a])), [1, 0x2a]);
    }

    #[test]
    fn versions() {
        let binary = b"MZ...catnip-version:0.2.0\0...".to_vec();
        assert_eq!(version_of(&binary).as_deref(), Some("0.2.0"));
        assert_eq!(version_of(b"nothing"), None);
    }

    #[test]
    fn arguments() {
        let parse =
            |args: &[&str], update| Options::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), update);
        let o = parse(&["--esp=/boot", "--set-first", "--removable"], false).unwrap();
        assert_eq!((o.esp.as_deref(), o.set_first, o.removable), (Some(Path::new("/boot")), true, true));
        assert!(parse(&["--force"], false).is_err());
        assert!(parse(&["--set-first"], true).is_err());
        assert!(parse(&["--no-nvram", "--bootnext"], false).is_err());
        assert!(parse(&["--force"], true).unwrap().force);
        assert_eq!(parse(&[], false).unwrap().sign, Mode::Auto);
        assert_eq!(parse(&["--sign"], true).unwrap().sign, Mode::Always);
        assert_eq!(parse(&["--no-sign"], false).unwrap().sign, Mode::Never);
        assert!(parse(&["--sign", "--no-sign"], false).is_err());
        let o = parse(&["--shim", "/usr/share/shim-signed/shimx64.efi"], false).unwrap();
        assert_eq!(o.shim.as_deref(), Some(Path::new("/usr/share/shim-signed/shimx64.efi")));
        assert!(parse(&["--shim=x"], true).is_err(), "update keeps what install chose");
    }
}
