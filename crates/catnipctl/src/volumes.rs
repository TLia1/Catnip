//! The ESP and other FAT volumes as Linux sees them: found in the mount
//! table, identified through udev's database, and read through
//! [`Storage`] with FAT's case-insensitive names, so discovery here sees
//! what it sees at boot.

use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use catnip_core::discover::{DirEntry, Role, Storage, VolumeInfo};
use catnip_core::entry::EfiPath;
use catnip_core::guid::{self, Guid};

/// Where distributions mount the ESP and XBOOTLDR, in the order
/// `bootctl` looks.
const MOUNT_POINTS: &[&str] = &["/efi", "/boot", "/boot/efi"];

/// A mounted FAT file system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub device: PathBuf,
    pub path: PathBuf,
}

/// What udev knows about a partition.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Partition {
    pub type_guid: Option<Guid>,
    pub partuuid: Option<Guid>,
    pub label: Option<String>,
}

/// The vfat mounts in `/proc/self/mounts`, after poking the usual mount
/// points so that systemd's automounts are mounted.
pub fn fat_mounts() -> Vec<Mount> {
    for path in MOUNT_POINTS {
        let _ = fs::read_dir(path);
    }
    fs::read_to_string("/proc/self/mounts").map(|text| parse_mounts(&text)).unwrap_or_default()
}

/// The vfat lines of a mount table.
pub fn parse_mounts(text: &str) -> Vec<Mount> {
    let mut mounts = Vec::new();
    for line in text.lines() {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if let [device, path, "vfat", ..] = fields[..] {
            mounts.push(Mount { device: unescape(device).into(), path: unescape(path).into() });
        }
    }
    mounts
}

/// Undoes the mount table's octal escapes (`\040` for a space).
fn unescape(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let octal = bytes.get(i + 1..i + 4).filter(|d| d.iter().all(|b| (b'0'..=b'7').contains(b)));
        match (bytes[i], octal) {
            (b'\\', Some(d)) => {
                out.push((d[0] - b'0') << 6 | (d[1] - b'0') << 3 | (d[2] - b'0'));
                i += 4;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What udev recorded about the block device behind `device`. Where udev's
/// database has nothing (in a chroot, which gets an empty `/run` of its
/// own), the type and PARTUUID come from the disk's GPT instead.
pub fn partition(device: &Path) -> Partition {
    let Some(name) = fs::canonicalize(device).ok().and_then(|p| p.file_name().map(|n| n.to_os_string())) else {
        return Partition::default();
    };
    let sys = Path::new("/sys/class/block").join(&name);
    let dev = fs::read_to_string(sys.join("dev")).unwrap_or_default();
    let data = fs::read_to_string(format!("/run/udev/data/b{}", dev.trim())).unwrap_or_default();
    let mut partition = parse_udev(&data);
    if (partition.type_guid.is_none() || partition.partuuid.is_none())
        && let Some((type_guid, partuuid)) = gpt_of(&sys)
    {
        partition.type_guid.get_or_insert(type_guid);
        partition.partuuid.get_or_insert(partuuid);
    }
    partition
}

/// The type and unique GUIDs of the partition at `sys`
/// (`/sys/class/block/nvme0n1p1`), read from its disk's GPT; needs read
/// access to the disk, so root.
fn gpt_of(sys: &Path) -> Option<(Guid, Guid)> {
    let number: u32 = fs::read_to_string(sys.join("partition")).ok()?.trim().parse().ok()?;
    let disk_dir = fs::canonicalize(sys).ok()?.parent()?.to_path_buf();
    let block: u64 = fs::read_to_string(disk_dir.join("queue/logical_block_size"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(512);
    let mut disk = File::open(Path::new("/dev").join(disk_dir.file_name()?)).ok()?;
    gpt_entry(&mut disk, block, number)
}

/// Partition `number` (from 1) of the GPT on `disk`, whose logical blocks
/// are `block` bytes: its type and unique GUIDs; `None` for an unused entry
/// or no GPT.
pub fn gpt_entry(disk: &mut (impl Read + Seek), block: u64, number: u32) -> Option<(Guid, Guid)> {
    let mut header = [0u8; 92];
    disk.seek(SeekFrom::Start(block)).ok()?;
    disk.read_exact(&mut header).ok()?;
    if &header[..8] != b"EFI PART" {
        return None;
    }
    let field = |at: usize, len: usize| header[at..at + len].iter().rev().fold(0u64, |n, &b| n << 8 | u64::from(b));
    let (entries_lba, count, size) = (field(72, 8), field(80, 4), field(84, 4));
    if number == 0 || u64::from(number) > count || size < 32 {
        return None;
    }
    let mut entry = [0u8; 32];
    let at = entries_lba.checked_mul(block)?.checked_add((u64::from(number) - 1).checked_mul(size)?)?;
    disk.seek(SeekFrom::Start(at)).ok()?;
    disk.read_exact(&mut entry).ok()?;
    let (type_guid, unique) = (written_order(&entry[..16]), written_order(&entry[16..]));
    (type_guid != Guid::from_bytes([0; 16])).then_some((type_guid, unique))
}

/// A GUID from the mixed-endian layout the GPT stores: the first three
/// fields little-endian.
fn written_order(b: &[u8]) -> Guid {
    let mut out = [0u8; 16];
    out.copy_from_slice(&b[..16]);
    out[..4].reverse();
    out[4..6].reverse();
    out[6..8].reverse();
    Guid::from_bytes(out)
}

pub fn parse_udev(data: &str) -> Partition {
    let mut partition = Partition::default();
    for line in data.lines() {
        let Some((key, value)) = line.strip_prefix("E:").and_then(|kv| kv.split_once('=')) else { continue };
        match key {
            "ID_PART_ENTRY_TYPE" => partition.type_guid = Guid::parse(value),
            "ID_PART_ENTRY_UUID" => partition.partuuid = Guid::parse(value),
            "ID_FS_LABEL" if !value.is_empty() => partition.label = Some(value.to_string()),
            _ => {}
        }
    }
    partition
}

/// A volume and the directory it is mounted on.
#[derive(Debug, Clone)]
pub struct HostVolume {
    pub info: VolumeInfo<usize>,
    pub root: PathBuf,
}

/// The volumes to look at: `esp` and `xbootldr` when given, otherwise the
/// ESP and XBOOTLDR found among the FAT mounts, then the other FAT mounts.
pub fn find(esp: Option<&Path>, xbootldr: Option<&Path>) -> Vec<HostVolume> {
    let mounts: Vec<(Mount, Partition)> = fat_mounts().into_iter().map(|m| (m.clone(), partition(&m.device))).collect();
    let mount_for = |path: &Path| {
        let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        mounts.iter().find(|(m, _)| m.path == path).map(|(_, p)| p.clone()).unwrap_or_default()
    };
    let esp_type = Guid::parse(guid::ESP_TYPE);
    let xbootldr_type = Guid::parse(guid::XBOOTLDR_TYPE);
    let of_type = |kind: Option<Guid>| {
        let mut found: Vec<&(Mount, Partition)> = mounts.iter().filter(|(_, p)| p.type_guid == kind).collect();
        found.sort_by_key(|(m, _)| MOUNT_POINTS.iter().position(|p| m.path == Path::new(p)).unwrap_or(usize::MAX));
        found.first().map(|(m, p)| (m.path.clone(), p.clone()))
    };

    let esp = match esp {
        Some(path) => Some((path.to_path_buf(), mount_for(path))),
        // Without udev's database, the first FAT file system at a usual place.
        None => of_type(esp_type).or_else(|| {
            MOUNT_POINTS
                .iter()
                .find_map(|p| mounts.iter().find(|(m, _)| m.path == Path::new(p)))
                .map(|(m, p)| (m.path.clone(), p.clone()))
        }),
    };
    let xbootldr = match xbootldr {
        Some(path) => Some((path.to_path_buf(), mount_for(path))),
        None => of_type(xbootldr_type),
    };

    let mut volumes = Vec::new();
    let mut add = |root: PathBuf, partition: Partition, role: Role| {
        if volumes.iter().any(|v: &HostVolume| same_dir(&v.root, &root)) {
            return;
        }
        let info = VolumeInfo { handle: volumes.len(), role, partuuid: partition.partuuid, label: partition.label };
        volumes.push(HostVolume { info, root });
    };
    if let Some((root, partition)) = esp {
        add(root, partition, Role::Esp);
    }
    if let Some((root, partition)) = xbootldr {
        add(root, partition, Role::Xbootldr);
    }
    for (mount, partition) in &mounts {
        add(mount.path.clone(), partition.clone(), Role::Other);
    }
    volumes
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Read access to mounted volumes, matching names without regard to case
/// as FAT does.
pub struct HostStorage {
    pub volumes: Vec<HostVolume>,
}

impl HostStorage {
    /// The real path of `path` on `volume`, if every component exists.
    pub fn resolve(&self, volume: usize, path: &EfiPath) -> Option<PathBuf> {
        let mut current = self.volumes.get(volume)?.root.clone();
        for part in path.as_str().split('\\').filter(|p| !p.is_empty()) {
            let exact = current.join(part);
            if exact.symlink_metadata().is_ok() {
                current = exact;
                continue;
            }
            let entry = fs::read_dir(&current)
                .ok()?
                .flatten()
                .find(|e| e.file_name().to_str().is_some_and(|name| name.eq_ignore_ascii_case(part)))?;
            current = entry.path();
        }
        Some(current)
    }

    fn file(&self, volume: usize, path: &EfiPath) -> Result<(PathBuf, u64), String> {
        let real = self.resolve(volume, path).ok_or("not found")?;
        let meta = fs::metadata(&real).map_err(|e| e.to_string())?;
        if !meta.is_file() {
            return Err("is a directory".into());
        }
        Ok((real, meta.len()))
    }
}

impl Storage for HostStorage {
    type Volume = usize;
    type Error = String;

    fn volumes(&self) -> Vec<VolumeInfo<usize>> {
        self.volumes.iter().map(|v| v.info.clone()).collect()
    }

    fn read(&self, volume: usize, path: &EfiPath, max: usize) -> Result<Vec<u8>, String> {
        let (real, size) = self.file(volume, path)?;
        if size > max as u64 {
            return Err(format!("is {size} bytes, over the {max}-byte limit"));
        }
        fs::read(real).map_err(|e| e.to_string())
    }

    fn read_at(&self, volume: usize, path: &EfiPath, offset: u64, len: usize) -> Result<Vec<u8>, String> {
        let (real, _) = self.file(volume, path)?;
        let mut file = File::open(real).map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        file.take(len as u64).read_to_end(&mut out).map_err(|e| e.to_string())?;
        Ok(out)
    }

    fn list_dir(&self, volume: usize, path: &EfiPath) -> Result<Vec<DirEntry>, String> {
        let real = self.resolve(volume, path).ok_or("not found")?;
        let mut out = Vec::new();
        for entry in fs::read_dir(real).map_err(|e| e.to_string())?.flatten() {
            let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
            out.push(DirEntry { name, is_dir: entry.file_type().is_ok_and(|t| t.is_dir()) });
        }
        Ok(out)
    }

    fn exists(&self, volume: usize, path: &EfiPath) -> bool {
        self.file(volume, path).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_table() {
        let text = "proc /proc proc rw 0 0\n/dev/nvme0n1p1 /efi vfat rw,fmask=0077 0 0\nsystemd-1 /boot autofs rw 0 0\n/dev/sdb1 /mnt/my\\040disk vfat ro 0 0\n";
        assert_eq!(
            parse_mounts(text),
            [
                Mount { device: "/dev/nvme0n1p1".into(), path: "/efi".into() },
                Mount { device: "/dev/sdb1".into(), path: "/mnt/my disk".into() },
            ]
        );
        assert_eq!(unescape(r"a\134b\0"), r"a\b\0");
    }

    #[test]
    fn udev_data() {
        let data = "S:disk/by-partuuid/x\nE:ID_FS_LABEL=ESP\nE:ID_PART_ENTRY_TYPE=c12a7328-f81f-11d2-ba4b-00a0c93ec93b\nE:ID_PART_ENTRY_UUID=CA7C0DE0-0000-4000-8000-000000000E5B\nG:systemd\n";
        let p = parse_udev(data);
        assert_eq!(p.type_guid, Guid::parse(guid::ESP_TYPE));
        assert_eq!(p.partuuid.unwrap().to_string(), "ca7c0de0-0000-4000-8000-000000000e5b");
        assert_eq!(p.label.as_deref(), Some("ESP"));
        assert_eq!(parse_udev(""), Partition::default());
    }

    #[test]
    fn gpt_entries() {
        // 4096-byte blocks; the entries at LBA 2, 128 bytes each.
        let block = 4096;
        let mut disk = vec![0u8; 4 * block];
        let header = &mut disk[block..];
        header[..8].copy_from_slice(b"EFI PART");
        header[72..80].copy_from_slice(&2u64.to_le_bytes());
        header[80..84].copy_from_slice(&4u32.to_le_bytes());
        header[84..88].copy_from_slice(&128u32.to_le_bytes());
        // Partition 2: the ESP, with PARTUUID ca7c0de0-0102-4304-8506-0708090a0b0c.
        let entry = &mut disk[2 * block + 128..];
        entry[..16].copy_from_slice(&[
            0x28, 0x73, 0x2a, 0xc1, 0x1f, 0xf8, 0xd2, 0x11, 0xba, 0x4b, 0x00, 0xa0, 0xc9, 0x3e, 0xc9, 0x3b,
        ]);
        entry[16..32].copy_from_slice(&[
            0xe0, 0x0d, 0x7c, 0xca, 0x02, 0x01, 0x04, 0x43, 0x85, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c,
        ]);
        let mut cursor = std::io::Cursor::new(disk);
        let (type_guid, partuuid) = gpt_entry(&mut cursor, block as u64, 2).unwrap();
        assert_eq!(Some(type_guid), Guid::parse(guid::ESP_TYPE));
        assert_eq!(partuuid.to_string(), "ca7c0de0-0102-4304-8506-0708090a0b0c");
        // Unused, past the end, and with 512-byte blocks no header.
        assert_eq!(gpt_entry(&mut cursor, block as u64, 1), None);
        assert_eq!(gpt_entry(&mut cursor, block as u64, 5), None);
        assert_eq!(gpt_entry(&mut cursor, block as u64, 0), None);
        assert_eq!(gpt_entry(&mut cursor, 512, 2), None);
    }
}
