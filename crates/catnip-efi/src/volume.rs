//! Volumes and files: the ESP Catnip was loaded from, the other FAT volumes
//! the firmware sees and what identifies them (role, PARTUUID, label),
//! bounded reads, directory listings, and device paths for `LoadImage`.
//!
//! Every protocol is opened only for the duration of one call, so nothing
//! of Catnip's holds a volume open when an image it starts wants it.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use catnip_core::discover::{self, DirEntry, Role, Storage, VolumeInfo};
use catnip_core::entry::{EfiPath, VolumeRef};
use catnip_core::guid::{self, Guid};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::ProtocolPointer;
use uefi::proto::device_path::build::{self, DevicePathBuilder};
use uefi::proto::device_path::media::{HardDrive, PartitionSignature};
use uefi::proto::device_path::{DevicePath, DeviceSubType, DeviceType};
use uefi::proto::loaded_image::LoadedImage;
use uefi::proto::media::block::BlockIO;
use uefi::proto::media::file::{
    Directory, File, FileAttribute, FileInfo, FileMode, FileSystemVolumeLabel, RegularFile,
};
use uefi::proto::media::fs::SimpleFileSystem;
use uefi::proto::media::partition::PartitionInfo;
use uefi::{CString16, Handle, Status};

/// A directory with more entries than this is cut short: discovery looks
/// at `/loader/entries`, `/EFI` and `/EFI/*`, which hold a few dozen.
const MAX_DIR_ENTRIES: usize = 1024;

/// Why a file could not be read.
#[derive(Debug)]
pub enum FileError {
    /// No FAT volume is the one named, or (for [`VolumeRef::Auto`]) holds the file.
    NoVolume(VolumeRef),
    /// The path cannot be written in UCS-2.
    BadPath,
    NotAFile,
    NotADirectory,
    TooLarge {
        size: u64,
        max: usize,
    },
    OutOfMemory,
    /// The file ended before the size it reported.
    ShortRead,
    Firmware(Status),
}

impl FileError {
    /// The closest EFI status, for the error dialog and the test events.
    pub fn status(&self) -> Status {
        match self {
            Self::NoVolume(_) | Self::NotAFile | Self::NotADirectory => Status::NOT_FOUND,
            Self::BadPath => Status::INVALID_PARAMETER,
            Self::TooLarge { .. } => Status::BAD_BUFFER_SIZE,
            Self::OutOfMemory => Status::OUT_OF_RESOURCES,
            Self::ShortRead => Status::END_OF_FILE,
            Self::Firmware(status) => *status,
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoVolume(VolumeRef::Auto) => f.write_str("not found on any FAT volume"),
            Self::NoVolume(VolumeRef::Esp) => f.write_str("cannot find the volume Catnip was loaded from"),
            Self::NoVolume(other) => write!(f, "no FAT volume has {other}"),
            Self::BadPath => f.write_str("the path is not valid UCS-2"),
            Self::NotAFile => f.write_str("is a directory"),
            Self::NotADirectory => f.write_str("is not a directory"),
            Self::TooLarge { size, max } => {
                write!(f, "is {} MiB, over the {} MiB limit", size.div_ceil(1 << 20), max.div_ceil(1 << 20))
            }
            Self::OutOfMemory => f.write_str("not enough memory to read it"),
            Self::ShortRead => f.write_str("the file ended early"),
            Self::Firmware(Status::NOT_FOUND) => f.write_str("not found"),
            Self::Firmware(status) => write!(f, "{status}"),
        }
    }
}

impl From<uefi::Error> for FileError {
    fn from(error: uefi::Error) -> Self {
        Self::Firmware(error.status())
    }
}

/// The handle of the volume Catnip was loaded from: the ESP.
pub fn esp() -> Option<Handle> {
    let image = boot::open_protocol_exclusive::<LoadedImage>(boot::image_handle()).ok()?;
    image.device()
}

/// Every volume the firmware can read files from, the ESP first.
fn fat_volumes() -> Vec<Handle> {
    let mut handles = boot::find_handles::<SimpleFileSystem>().unwrap_or_default();
    if let Some(esp) = esp()
        && let Some(index) = handles.iter().position(|&h| h == esp)
    {
        handles[..=index].rotate_right(1);
    }
    handles
}

/// Every volume the firmware can read files from, with its role, PARTUUID
/// and label, the ESP first.
pub fn volumes() -> Vec<VolumeInfo<Handle>> {
    let esp = esp();
    let xbootldr = Guid::parse(guid::XBOOTLDR_TYPE);
    fat_volumes()
        .into_iter()
        .map(|handle| {
            let gpt = gpt_entry(handle);
            let role = if Some(handle) == esp {
                Role::Esp
            } else if gpt.is_some_and(|(kind, _)| Some(kind) == xbootldr) {
                Role::Xbootldr
            } else {
                Role::Other
            };
            let partuuid = gpt.map(|(_, unique)| unique).or_else(|| device_path_partuuid(handle));
            VolumeInfo { handle, role, partuuid, label: label(handle) }
        })
        .collect()
}

/// The volume that holds `path`, following `volume`.
pub fn resolve(volume: &VolumeRef, path: &EfiPath) -> Result<Handle, FileError> {
    discover::find_volume(&volumes(), volume, |handle| exists(handle, path))
        .ok_or_else(|| FileError::NoVolume(volume.clone()))
}

/// The PARTUUID of every GPT partition the firmware sees, on any disk and
/// whatever its file system: what `root=PARTUUID=…` may name. Disks that
/// the firmware did not connect (some "fast boot" settings) are missing.
pub fn partuuids() -> Vec<Guid> {
    let handles = boot::find_handles::<BlockIO>().unwrap_or_default();
    let mut out: Vec<Guid> = handles
        .into_iter()
        .filter_map(|handle| gpt_entry(handle).map(|(_, unique)| unique).or_else(|| device_path_partuuid(handle)))
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Opens `P` on `handle` for the caller's scope, without taking it from
/// the drivers that use it. Drop the scope before returning, and so before
/// Catnip starts any other image.
pub fn open_shared<P: ProtocolPointer + ?Sized>(handle: Handle) -> uefi::Result<ScopedProtocol<P>> {
    let params = OpenProtocolParams { handle, agent: boot::image_handle(), controller: None };
    // SAFETY: GetProtocol, like systemd-boot's HandleProtocol, leaves alone
    // any driver that has the protocol open; an exclusive open would make
    // the firmware disconnect it. Catnip uninstalls no protocol, and every
    // caller drops the returned scope before it returns, so before any
    // image Catnip starts could uninstall it.
    unsafe { boot::open_protocol::<P>(params, OpenProtocolAttributes::GetProtocol) }
}

/// A firmware GUID in Catnip's own form. Both print the canonical text.
fn guid(guid: uefi::Guid) -> Option<Guid> {
    Guid::parse(&format!("{guid}"))
}

/// The partition's type and unique GUIDs, if the firmware has PartitionInfo
/// for it and it is a GPT partition.
fn gpt_entry(handle: Handle) -> Option<(Guid, Guid)> {
    let info = open_shared::<PartitionInfo>(handle).ok()?;
    let entry = info.gpt_partition_entry()?;
    Some((guid(entry.partition_type_guid.0)?, guid(entry.unique_partition_guid)?))
}

/// The PARTUUID from the volume's device path, for firmware without
/// PartitionInfo (it predates UEFI 2.7).
fn device_path_partuuid(handle: Handle) -> Option<Guid> {
    let path = open_shared::<DevicePath>(handle).ok()?;
    path.node_iter().find_map(|node| match <&HardDrive>::try_from(node).ok()?.partition_signature() {
        PartitionSignature::Guid(g) => guid(g),
        _ => None,
    })
}

/// The file system's label, trailing padding removed; `None` if empty.
fn label(handle: Handle) -> Option<String> {
    let mut fs = open_shared::<SimpleFileSystem>(handle).ok()?;
    let mut root = fs.open_volume().ok()?;
    let info = root.get_boxed_info::<FileSystemVolumeLabel>().ok()?;
    let label = info.volume_label().to_string();
    Some(label.trim_end().to_string()).filter(|l| !l.is_empty())
}

/// Whether `path` is a regular file on the volume.
pub fn exists(volume: Handle, path: &EfiPath) -> bool {
    with_file(volume, path, |_| Ok(())).is_ok()
}

/// Appends the whole of `path` to `out`, refusing files over `max` bytes
/// before allocating anything. Returns the file's size.
pub fn read_into(volume: Handle, path: &EfiPath, max: usize, out: &mut Vec<u8>) -> Result<usize, FileError> {
    with_file(volume, path, |file| {
        let size = file.get_boxed_info::<FileInfo>()?.file_size();
        let len = usize::try_from(size).ok().filter(|&len| len <= max).ok_or(FileError::TooLarge { size, max })?;
        out.try_reserve_exact(len).map_err(|_| FileError::OutOfMemory)?;
        let start = out.len();
        out.resize(start + len, 0);
        let mut done = 0;
        while done < len {
            match file.read(&mut out[start + done..]) {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) => {
                    out.truncate(start);
                    return Err(e.into());
                }
            }
        }
        if done < len {
            out.truncate(start);
            return Err(FileError::ShortRead);
        }
        Ok(len)
    })
}

/// Up to `len` bytes of `path` from `offset`; fewer at the end of the file.
pub fn read_at(volume: Handle, path: &EfiPath, offset: u64, len: usize) -> Result<Vec<u8>, FileError> {
    with_file(volume, path, |file| {
        let size = file.get_boxed_info::<FileInfo>()?.file_size();
        let len = usize::try_from(size.saturating_sub(offset)).map_or(len, |left| left.min(len));
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| FileError::OutOfMemory)?;
        out.resize(len, 0);
        file.set_position(offset)?;
        let mut done = 0;
        while done < len {
            match file.read(&mut out[done..])? {
                0 => break,
                n => done += n,
            }
        }
        out.truncate(done);
        Ok(out)
    })
}

/// The names in a directory, without `.` and `..`.
pub fn list_dir(volume: Handle, path: &EfiPath) -> Result<Vec<DirEntry>, FileError> {
    let name = CString16::try_from(path.as_str()).map_err(|_| FileError::BadPath)?;
    let mut fs = open_shared::<SimpleFileSystem>(volume)?;
    let mut root = fs.open_volume()?;
    let mut dir: Directory =
        root.open(&name, FileMode::Read, FileAttribute::empty())?.into_directory().ok_or(FileError::NotADirectory)?;
    let mut out = Vec::new();
    while let Some(info) = dir.read_entry_boxed()? {
        let name = info.file_name().to_string();
        if name != "." && name != ".." {
            out.push(DirEntry { name, is_dir: info.is_directory() });
        }
        if out.len() == MAX_DIR_ENTRIES {
            log::warn!("{path} has over {MAX_DIR_ENTRIES} entries; ignoring the rest");
            break;
        }
    }
    Ok(out)
}

/// The volumes as discovery sees them.
pub struct Volumes;

impl Storage for Volumes {
    type Volume = Handle;
    type Error = FileError;

    fn volumes(&self) -> Vec<VolumeInfo<Handle>> {
        volumes()
    }

    fn read(&self, volume: Handle, path: &EfiPath, max: usize) -> Result<Vec<u8>, FileError> {
        let mut out = Vec::new();
        read_into(volume, path, max, &mut out)?;
        Ok(out)
    }

    fn read_at(&self, volume: Handle, path: &EfiPath, offset: u64, len: usize) -> Result<Vec<u8>, FileError> {
        read_at(volume, path, offset, len)
    }

    fn list_dir(&self, volume: Handle, path: &EfiPath) -> Result<Vec<DirEntry>, FileError> {
        list_dir(volume, path)
    }

    fn exists(&self, volume: Handle, path: &EfiPath) -> bool {
        exists(volume, path)
    }
}

/// Reads a small text file whole, replacing invalid UTF-8.
pub fn read_text(volume: Handle, path: &EfiPath, max: usize) -> Result<String, FileError> {
    let mut bytes = Vec::new();
    read_into(volume, path, max, &mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Renames `path` to `new_name` in the same directory: the boot-counting
/// rename, the only file write Catnip ever makes (DESIGN.md, Boot counting).
pub fn rename(volume: Handle, path: &EfiPath, new_name: &str) -> Result<(), FileError> {
    let name = CString16::try_from(path.as_str()).map_err(|_| FileError::BadPath)?;
    let new_name16 = CString16::try_from(new_name).map_err(|_| FileError::BadPath)?;
    let mut fs = open_shared::<SimpleFileSystem>(volume)?;
    let mut root = fs.open_volume()?;
    let mut file = root
        .open(&name, FileMode::ReadWrite, FileAttribute::empty())?
        .into_regular_file()
        .ok_or(FileError::NotAFile)?;
    let info = file.get_boxed_info::<FileInfo>()?;
    // FileInfo's header, the UCS-2 name and its NUL, and room to align.
    let mut storage = alloc::vec![0u8; 96 + 2 * (new_name16.num_chars() + 1) + 8];
    let offset = storage.as_ptr().align_offset(8);
    let new_info = FileInfo::new(
        &mut storage[offset..],
        info.file_size(),
        info.physical_size(),
        *info.create_time(),
        *info.last_access_time(),
        *info.modification_time(),
        info.attribute(),
        &new_name16,
    )
    .map_err(|_| FileError::BadPath)?;
    file.set_info(new_info)?;
    file.flush()?;
    Ok(())
}

/// Opens `path` read-only and runs `f` on it while the volume is open.
fn with_file<T>(
    volume: Handle,
    path: &EfiPath,
    f: impl FnOnce(&mut RegularFile) -> Result<T, FileError>,
) -> Result<T, FileError> {
    let name = CString16::try_from(path.as_str()).map_err(|_| FileError::BadPath)?;
    let mut fs = open_shared::<SimpleFileSystem>(volume)?;
    let mut root = fs.open_volume()?;
    let mut file =
        root.open(&name, FileMode::Read, FileAttribute::empty())?.into_regular_file().ok_or(FileError::NotAFile)?;
    f(&mut file)
}

/// The full device path of `path` on the volume: the volume's own device
/// path followed by a file-path node. `LoadImage` needs it to give the new
/// image a `DeviceHandle` and `FilePath`, which Windows Boot Manager and the
/// kernel's EFI stub both use.
pub fn file_device_path(volume: Handle, path: &EfiPath) -> Result<Box<DevicePath>, FileError> {
    let name = CString16::try_from(path.as_str()).map_err(|_| FileError::BadPath)?;
    // The path is copied before the scope ends.
    let volume_path = open_shared::<DevicePath>(volume)?;
    let mut buf = Vec::new();
    let mut builder = DevicePathBuilder::with_vec(&mut buf);
    for node in volume_path.node_iter() {
        builder = builder.push(&node).map_err(|_| FileError::BadPath)?;
    }
    let full = builder
        .push(&build::media::FilePath { path_name: &name })
        .and_then(|builder| builder.finalize())
        .map_err(|_| FileError::BadPath)?;
    Ok(full.to_boxed())
}

/// The file-path part of a device path as text, such as
/// `\EFI\catnip\catnipx64.efi`, or `None` if it has no file-path node.
pub fn file_path_text(path: &DevicePath) -> Option<String> {
    let mut text = String::new();
    for node in path.node_iter() {
        if node.full_type() != (DeviceType::MEDIA, DeviceSubType::MEDIA_FILE_PATH) {
            continue;
        }
        // The node holds a NUL-terminated UCS-2 string, not necessarily aligned.
        let units = node.data().as_chunks::<2>().0.iter().map(|&pair| u16::from_le_bytes(pair));
        let part: String = char::decode_utf16(units.take_while(|&unit| unit != 0))
            .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
            .collect();
        // Firmware may split a path over several nodes.
        if !text.is_empty() && !text.ends_with('\\') && !part.starts_with('\\') {
            text.push('\\');
        }
        text.push_str(&part);
    }
    (!text.is_empty()).then_some(text)
}
