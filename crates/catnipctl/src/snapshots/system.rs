//! What the running system says about a snapshot: its btrfs subvolume,
//! whether it is read-only, the kernel it was installed with, and whether
//! an initramfs carries Catnip's overlay hook.

use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use catnip_core::version;

/// A line of `/proc/self/mountinfo`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    /// The path inside the file system that is mounted: for btrfs, the
    /// subvolume, `/@snapshots`.
    pub root: String,
    pub point: PathBuf,
    pub fstype: String,
    pub source: String,
}

pub fn mountinfo() -> Vec<Mount> {
    fs::read_to_string("/proc/self/mountinfo").map(|t| parse_mountinfo(&t)).unwrap_or_default()
}

pub fn parse_mountinfo(text: &str) -> Vec<Mount> {
    let mut out = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let Some(dash) = fields.iter().position(|f| *f == "-") else { continue };
        let (Some(root), Some(point), Some(fstype), Some(source)) =
            (fields.get(3), fields.get(4), fields.get(dash + 1), fields.get(dash + 2))
        else {
            continue;
        };
        out.push(Mount {
            root: unescape(root),
            point: PathBuf::from(unescape(point)),
            fstype: (*fstype).to_string(),
            source: unescape(source),
        });
    }
    out
}

/// Undoes the kernel's octal escapes (`\040` for a space).
fn unescape(field: &str) -> String {
    let b = field.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let octal = b.get(i + 1..i + 4).filter(|d| d.iter().all(|c| (b'0'..=b'7').contains(c)));
        match (b[i], octal) {
            (b'\\', Some(d)) => {
                out.push((d[0] - b'0') << 6 | (d[1] - b'0') << 3 | (d[2] - b'0'));
                i += 4;
            }
            (c, _) => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The mount `path` is on: the one with the longest mount point above it
/// (the last such, as later mounts hide earlier ones).
pub fn mount_of<'a>(path: &Path, mounts: &'a [Mount]) -> Option<&'a Mount> {
    let mut best: Option<&Mount> = None;
    for m in mounts {
        if path.starts_with(&m.point)
            && best.is_none_or(|b| m.point.components().count() >= b.point.components().count())
        {
            best = Some(m);
        }
    }
    best
}

/// The btrfs subvolume path of `path`, as `rootflags=subvol=` names it:
/// the mount's subvolume, then the rest of the path.
pub fn subvolume(path: &Path, mounts: &[Mount]) -> Option<String> {
    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mount = mount_of(&path, mounts).filter(|m| m.fstype == "btrfs")?;
    let rest = path.strip_prefix(&mount.point).ok()?;
    let mut out = mount.root.trim_end_matches('/').to_string();
    for part in rest.components() {
        out.push('/');
        out.push_str(&part.as_os_str().to_string_lossy());
    }
    Some(if out.is_empty() { "/".into() } else { out })
}

/// Whether a btrfs subvolume is read-only; `None` if `btrfs` cannot say.
pub fn readonly(path: &Path) -> Option<bool> {
    let out = Command::new("btrfs")
        .args(["property", "get", "-ts"])
        .arg(path)
        .arg("ro")
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    match text.trim() {
        "ro=true" => Some(true),
        "ro=false" => Some(false),
        _ => None,
    }
}

/// The version a Linux bzImage was built as, from its setup header:
/// `6.12.4-arch1-1`.
pub fn bzimage_version(path: &Path) -> Option<String> {
    let mut head = Vec::new();
    File::open(path).ok()?.take(64 << 10).read_to_end(&mut head).ok()?;
    parse_bzimage_version(&head)
}

pub fn parse_bzimage_version(head: &[u8]) -> Option<String> {
    if head.get(0x202..0x206)? != b"HdrS" {
        return None;
    }
    let offset = u16::from_le_bytes([*head.get(0x20E)?, *head.get(0x20F)?]) as usize;
    if offset == 0 {
        return None;
    }
    let text = head.get(offset + 0x200..)?;
    let end = text.iter().position(|&b| b == 0 || b == b' ').unwrap_or(text.len().min(64));
    let version = std::str::from_utf8(&text[..end]).ok()?;
    (!version.is_empty() && version.len() <= 64).then(|| version.to_string())
}

/// The kernel package an Arch kernel file belongs to: `vmlinuz-linux-lts`
/// is `linux-lts`. `None` for names that carry a version instead
/// (`vmlinuz-6.11.4-301.fc41.x86_64`).
pub fn pkgbase(kernel_file: &str) -> Option<&str> {
    let rest = kernel_file.strip_prefix("vmlinuz-")?;
    (!rest.is_empty() && !rest.starts_with(|c: char| c.is_ascii_digit())).then_some(rest)
}

/// The kernel version installed in the system rooted at `root`: the
/// newest `/usr/lib/modules/<version>` with a `vmlinuz`, of package
/// `pkgbase` when given (Arch writes it next to the kernel).
pub fn installed_kernel(root: &Path, pkgbase: Option<&str>) -> Option<String> {
    let modules = root.join("usr/lib/modules");
    let mut versions: Vec<String> = Vec::new();
    for entry in fs::read_dir(&modules).ok()?.flatten() {
        let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
        let dir = entry.path();
        if !dir.join("vmlinuz").is_file() {
            continue;
        }
        if let Some(want) = pkgbase {
            match fs::read_to_string(dir.join("pkgbase")) {
                Ok(have) if have.trim() == want => {}
                Ok(_) => continue,
                // No pkgbase file: not Arch's layout; take any.
                Err(_) => {}
            }
        }
        versions.push(name);
    }
    versions.into_iter().max_by(|a, b| version::compare(a, b))
}

/// Whether an initramfs image holds Catnip's overlay hook, asking
/// mkinitcpio's or dracut's lister; `None` if neither can tell.
pub fn has_overlay_hook(image: &Path) -> Option<bool> {
    for (tool, args) in [("lsinitcpio", &["-l"][..]), ("lsinitrd", &[][..])] {
        let Ok(out) = Command::new(tool).args(args).arg(image).stderr(Stdio::null()).output() else { continue };
        if !out.status.success() {
            continue;
        }
        let list = String::from_utf8_lossy(&out.stdout);
        return Some(list.lines().any(|l| l.contains("catnip-overlay")));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const MOUNTINFO: &str = "\
22 1 0:25 /@ / rw,relatime shared:1 - btrfs /dev/nvme0n1p2 rw,ssd,subvol=/@
23 22 0:25 /@home /home rw,relatime shared:2 - btrfs /dev/nvme0n1p2 rw,subvol=/@home
24 22 0:25 /@snapshots /.snapshots rw,relatime shared:3 - btrfs /dev/nvme0n1p2 rw,subvol=/@snapshots
25 22 259:1 / /boot rw,relatime shared:4 - vfat /dev/nvme0n1p1 rw
26 22 0:30 / /mnt/my\\040disk rw - ext4 /dev/sdb1 rw
";

    #[test]
    fn subvolumes_from_the_mount_table() {
        let mounts = parse_mountinfo(MOUNTINFO);
        assert_eq!(mounts.len(), 5);
        assert_eq!(mounts[4].point, Path::new("/mnt/my disk"));
        let sub = |p: &str| subvolume(Path::new(p), &mounts);
        assert_eq!(sub("/.snapshots/142/snapshot").as_deref(), Some("/@snapshots/142/snapshot"));
        // Nested in the root subvolume, not mounted on its own.
        assert_eq!(sub("/var/lib/snaps/3").as_deref(), Some("/@/var/lib/snaps/3"));
        assert_eq!(sub("/home").as_deref(), Some("/@home"));
        assert_eq!(sub("/boot/x"), None);
        assert_eq!(sub("/mnt/my disk/x"), None);
    }

    #[test]
    fn kernel_versions() {
        let mut head = vec![0u8; 0x4000];
        head[0x202..0x206].copy_from_slice(b"HdrS");
        head[0x20E..0x210].copy_from_slice(&0x3000u16.to_le_bytes());
        let v = b"6.12.4-arch1-1 (linux@archlinux) #1 SMP PREEMPT_DYNAMIC\0";
        head[0x3200..0x3200 + v.len()].copy_from_slice(v);
        assert_eq!(parse_bzimage_version(&head).as_deref(), Some("6.12.4-arch1-1"));
        head[0x202] = b'X';
        assert_eq!(parse_bzimage_version(&head), None);
        assert_eq!(parse_bzimage_version(b"short"), None);

        assert_eq!(pkgbase("vmlinuz-linux"), Some("linux"));
        assert_eq!(pkgbase("vmlinuz-linux-lts"), Some("linux-lts"));
        assert_eq!(pkgbase("vmlinuz-6.11.4-301.fc41.x86_64"), None);
        assert_eq!(pkgbase("bzImage"), None);
    }

    #[test]
    fn installed_kernels_in_a_snapshot() {
        let root = std::env::temp_dir().join(format!("catnipctl-kernels-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let put = |version: &str, pkg: Option<&str>| {
            let dir = root.join("usr/lib/modules").join(version);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("vmlinuz"), "k").unwrap();
            if let Some(pkg) = pkg {
                fs::write(dir.join("pkgbase"), format!("{pkg}\n")).unwrap();
            }
        };
        put("6.12.4-arch1-1", Some("linux"));
        put("6.12.10-arch1-1", Some("linux"));
        put("6.6.60-1-lts", Some("linux-lts"));
        fs::create_dir_all(root.join("usr/lib/modules/6.13.0-leftover")).unwrap();
        assert_eq!(installed_kernel(&root, Some("linux")).as_deref(), Some("6.12.10-arch1-1"));
        assert_eq!(installed_kernel(&root, Some("linux-lts")).as_deref(), Some("6.6.60-1-lts"));
        assert_eq!(installed_kernel(&root, Some("linux-zen")), None);
        assert_eq!(installed_kernel(&root, None).as_deref(), Some("6.12.10-arch1-1"));
        assert_eq!(installed_kernel(&root.join("nothing"), None), None);
        fs::remove_dir_all(&root).unwrap();
    }
}
