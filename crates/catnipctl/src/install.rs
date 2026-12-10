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

use std::fs;
use std::path::{Path, PathBuf};

use catnip_core::discover::Role;
use catnip_core::guid::Guid;
use catnip_core::version;

use crate::efivars::{Efivars, GLOBAL_GUID};
use crate::volumes;

/// Where the package puts the bootloader and the themes.
pub const PACKAGED_DIR: &str = "/usr/lib/catnip";
pub const PACKAGED_THEMES: &str = "/usr/share/catnip/themes";
/// The bootloader's name and folder on the ESP.
pub const EFI_NAME: &str = "catnipx64.efi";
pub const ESP_DIR: &str = "EFI/catnip";
const REMOVABLE: &str = "EFI/BOOT/BOOTX64.EFI";
const LABEL: &str = "Catnip";
/// The marker `catnip-efi` carries, followed by its version and a NUL.
const VERSION_MARKER: &[u8] = b"catnip-version:";

pub const INSTALL_USAGE: &str = "\
usage: catnipctl install [--esp DIR] [--source FILE] [--removable]
                         [--set-first | --bootnext] [--no-nvram]

Copies the bootloader to ESP/EFI/catnip/catnipx64.efi (and the bundled themes
to ESP/EFI/catnip/themes, when missing), then creates or updates the NVRAM
boot entry \"Catnip\". The entry goes at the end of the boot order: the
current boot loader stays the default until you choose otherwise.

  --esp DIR      the ESP's mount point (default: found among /efi, /boot,
                 /boot/efi)
  --source FILE  the catnipx64.efi to install (default: /usr/lib/catnip)
  --removable    also install as EFI/BOOT/BOOTX64.EFI, the path firmware
                 boots with no boot entry (replacing whatever is there)
  --set-first    put Catnip first in the boot order: it becomes the boot
                 loader
  --bootnext     boot Catnip on the next boot only (BootNext), to try it
  --no-nvram     copy the files only
";

pub const UPDATE_USAGE: &str = "\
usage: catnipctl update [--esp DIR] [--source FILE] [--force]

Replaces ESP/EFI/catnip/catnipx64.efi with the packaged one when that is
newer, and EFI/BOOT/BOOTX64.EFI too if it is a copy of Catnip. The package's
pacman hook runs this. --force also installs an older or equal version.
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
    let esp = find_esp(options.esp.as_deref())?;
    let target = esp.root.join(ESP_DIR).join(EFI_NAME);
    copy_in(&binary, &target)?;
    println!("Installed Catnip {} as {}", version_of(&binary).unwrap_or("?".into()), target.display());
    if options.removable {
        let removable = esp.root.join(REMOVABLE);
        copy_in(&binary, &removable)?;
        println!("Installed it as {} too", removable.display());
    }
    let themes = Path::new(PACKAGED_THEMES);
    if themes.is_dir() {
        let to = esp.root.join(ESP_DIR).join("themes");
        let copied = copy_missing(themes, &to)?;
        if copied > 0 {
            println!("Copied {copied} theme file(s) to {}", to.display());
        }
    }
    if options.no_nvram {
        return Ok(());
    }

    let vars = Efivars::system();
    if !vars.available() {
        return Err(format!(
            "{} does not exist, so no boot entry can be made (did this system boot through UEFI?); \
             the files are in place: --no-nvram skips this step",
            vars.dir().display()
        ));
    }
    let device = esp.device.ok_or("cannot tell which partition the ESP is mounted from")?;
    let partition = Partition::of(&device)?;
    let loader = format!("\\{}\\{EFI_NAME}", ESP_DIR.replace('/', "\\"));
    let option = load_option(LABEL, &partition, &loader);

    let entries = boot_entries(&vars);
    let number = match entries.iter().find(|(_, data)| is_ours(data, &loader)) {
        Some((number, _)) => *number,
        None => (0..=0xffffu16).find(|n| !entries.iter().any(|(m, _)| m == n)).ok_or("no free Boot#### number")?,
    };
    let name = format!("Boot{number:04X}");
    if vars.set(&name, GLOBAL_GUID, &option)? {
        println!("Boot entry {name} \"{LABEL}\": {loader} on partition {} of {}", partition.number, partition.disk);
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
    if installed == binary {
        println!("Catnip on {} is up to date.", esp.root.display());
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
    // The removable copy is replaced only if it was this same Catnip.
    let removable = esp.root.join(REMOVABLE);
    let removable_is_ours = fs::read(&removable).is_ok_and(|data| data == installed);
    copy_in(&binary, &target)?;
    println!(
        "Updated Catnip {} to {} in {}",
        old.as_deref().unwrap_or("?"),
        new.as_deref().unwrap_or("?"),
        target.display()
    );
    if removable_is_ours {
        copy_in(&binary, &removable)?;
        println!("Updated {} too", removable.display());
    }
    Ok(())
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
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("catnip-tmp");
    fs::write(&tmp, data).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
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

/// An `EFI_LOAD_OPTION`, active, booting `loader` on `partition`.
pub fn load_option(label: &str, partition: &Partition, loader: &str) -> Vec<u8> {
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
        let option = load_option("Catnip", &esp(), "\\EFI\\catnip\\catnipx64.efi");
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
    }
}
