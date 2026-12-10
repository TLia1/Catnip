//! Volumes and files: the ESP Catnip was loaded from, the other FAT volumes
//! the firmware sees, bounded reads, and device paths for `LoadImage`.
//!
//! Every `SimpleFileSystem` is opened only for the duration of one call, so
//! nothing of Catnip's holds a volume open when an image it starts wants it.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use catnip_core::entry::{EfiPath, VolumeRef};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams};
use uefi::proto::device_path::build::{self, DevicePathBuilder};
use uefi::proto::device_path::{DevicePath, DeviceSubType, DeviceType};
use uefi::proto::loaded_image::LoadedImage;
use uefi::proto::media::file::{File, FileAttribute, FileInfo, FileMode, RegularFile};
use uefi::proto::media::fs::SimpleFileSystem;
use uefi::{CString16, Handle, Status};

/// Why a file could not be read.
#[derive(Debug)]
pub enum FileError {
    /// No FAT volume holds the file (for [`VolumeRef::Auto`]).
    NoVolume,
    /// The path cannot be written in UCS-2.
    BadPath,
    NotAFile,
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
            Self::NoVolume => Status::NOT_FOUND,
            Self::BadPath => Status::INVALID_PARAMETER,
            Self::NotAFile => Status::NOT_FOUND,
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
            Self::NoVolume => f.write_str("not found on any FAT volume"),
            Self::BadPath => f.write_str("the path is not valid UCS-2"),
            Self::NotAFile => f.write_str("is a directory"),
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

/// The volume that holds `path`, following `volume`.
pub fn resolve(volume: &VolumeRef, path: &EfiPath) -> Result<Handle, FileError> {
    match volume {
        VolumeRef::Esp => esp().ok_or(FileError::Firmware(Status::NOT_FOUND)),
        VolumeRef::Auto => fat_volumes().into_iter().find(|&handle| exists(handle, path)).ok_or(FileError::NoVolume),
    }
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

/// Reads a small text file whole, replacing invalid UTF-8.
pub fn read_text(volume: Handle, path: &EfiPath, max: usize) -> Result<String, FileError> {
    let mut bytes = Vec::new();
    read_into(volume, path, max, &mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Opens `path` read-only and runs `f` on it while the volume is open.
fn with_file<T>(
    volume: Handle,
    path: &EfiPath,
    f: impl FnOnce(&mut RegularFile) -> Result<T, FileError>,
) -> Result<T, FileError> {
    let name = CString16::try_from(path.as_str()).map_err(|_| FileError::BadPath)?;
    let params = OpenProtocolParams { handle: volume, agent: boot::image_handle(), controller: None };
    // SAFETY: GetProtocol, like systemd-boot's HandleProtocol, leaves alone
    // any driver that has the file system open; an exclusive open would make
    // the firmware disconnect it. Catnip uninstalls no file system, and the
    // protocol is dropped before this function returns.
    let mut fs = unsafe { boot::open_protocol::<SimpleFileSystem>(params, OpenProtocolAttributes::GetProtocol) }?;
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
    let params = OpenProtocolParams { handle: volume, agent: boot::image_handle(), controller: None };
    // SAFETY: GetProtocol, unlike an exclusive open, never disconnects the
    // drivers that use this handle's device path. Catnip installs no driver
    // that could uninstall it, and the path is copied before the scope ends.
    let volume_path = unsafe { boot::open_protocol::<DevicePath>(params, OpenProtocolAttributes::GetProtocol) }?;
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
