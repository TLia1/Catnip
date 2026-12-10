//! Serving initrds to the Linux EFI stub (DESIGN.md, Booting an entry, step 4).
//!
//! Catnip installs `EFI_LOAD_FILE2_PROTOCOL` on a new handle whose device path
//! is `VenMedia(LINUX_EFI_INITRD_MEDIA_GUID)/End`. The stub (Linux 5.8 and
//! later) finds that device path, asks once for the size, then for the data.
//! This works whatever volume the initrds came from, and lets the kernel
//! measure the initrd itself.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr;

use log::warn;
use uefi::boot;
use uefi::proto::device_path::build::{self, DevicePathBuilder};
use uefi::{Guid, Handle, Status, guid};
use uefi_raw::Boolean;
use uefi_raw::protocol::device_path::DevicePathProtocol;
use uefi_raw::protocol::media::LoadFile2Protocol;

/// The vendor media GUID the Linux EFI stub looks for.
const LINUX_EFI_INITRD_MEDIA_GUID: Guid = guid!("5568e427-68fc-4f3d-ac74-ca555231cc68");

/// The protocol instance handed to the firmware, followed by its data.
#[repr(C)]
struct Provider {
    /// First, so that the `this` pointer the stub passes back to
    /// [`load_file`] also points at the whole provider.
    protocol: LoadFile2Protocol,
    data: Vec<u8>,
}

/// An installed initrd. Dropping it uninstalls the protocols.
pub struct Initrd {
    handle: Handle,
    provider: *mut Provider,
    device_path: *mut [u8],
}

impl Initrd {
    /// Installs `data` as the initrd for the next kernel started.
    pub fn install(data: Vec<u8>) -> Result<Self, Status> {
        let mut path = Vec::new();
        DevicePathBuilder::with_vec(&mut path)
            .push(&build::media::Vendor { vendor_guid: LINUX_EFI_INITRD_MEDIA_GUID, vendor_defined_data: &[] })
            .and_then(|builder| builder.finalize())
            .map_err(|_| Status::OUT_OF_RESOURCES)?;
        let device_path = Box::into_raw(path.into_boxed_slice());
        let provider = Box::into_raw(Box::new(Provider { protocol: LoadFile2Protocol { load_file }, data }));

        let pairs = [
            (&DevicePathProtocol::GUID, device_path.cast::<c_void>().cast_const()),
            (&LoadFile2Protocol::GUID, provider.cast::<c_void>().cast_const()),
        ];
        // SAFETY: both GUIDs match their interfaces: a complete device path
        // ending in an End node, and a LoadFile2 instance. Both were leaked
        // from boxes above and stay valid until `drop` uninstalls them.
        // InstallMultipleProtocolInterfaces refuses a device path that is
        // already installed, so a second initrd provider cannot sneak in.
        match unsafe { boot::install_multiple_protocol_interfaces(None, &pairs) } {
            Ok(handle) => Ok(Self { handle, provider, device_path }),
            Err(e) => {
                // SAFETY: the install failed, so the firmware holds neither
                // pointer, and each came from `Box::into_raw` above.
                drop(unsafe { Box::from_raw(provider) });
                // SAFETY: as above, for the device path.
                drop(unsafe { Box::from_raw(device_path) });
                Err(e.status())
            }
        }
    }
}

impl Drop for Initrd {
    fn drop(&mut self) {
        let pairs = [
            (&DevicePathProtocol::GUID, self.device_path.cast::<c_void>().cast_const()),
            (&LoadFile2Protocol::GUID, self.provider.cast::<c_void>().cast_const()),
        ];
        // SAFETY: these are the exact interfaces installed on `handle`, and
        // nothing of Catnip's references them.
        match unsafe { boot::uninstall_multiple_protocol_interfaces(self.handle, &pairs) } {
            Ok(()) => {
                // SAFETY: uninstalled, so the firmware no longer holds the
                // pointer, which came from `Box::into_raw`.
                drop(unsafe { Box::from_raw(self.provider) });
                // SAFETY: as above, for the device path.
                drop(unsafe { Box::from_raw(self.device_path) });
            }
            // Someone still has it open: freeing it would leave them a
            // dangling pointer, so leak it instead.
            Err(e) => warn!("could not uninstall the initrd provider ({}); leaking it", e.status()),
        }
    }
}

/// `EFI_LOAD_FILE2_PROTOCOL.LoadFile`: report the size when the buffer is
/// missing or too small, otherwise copy the whole initrd.
unsafe extern "efiapi" fn load_file(
    this: *mut LoadFile2Protocol,
    _file_path: *const DevicePathProtocol,
    boot_policy: Boolean,
    buffer_size: *mut usize,
    buffer: *mut c_void,
) -> Status {
    if this.is_null() || buffer_size.is_null() {
        return Status::INVALID_PARAMETER;
    }
    // LoadFile2 is for non-boot files only.
    if bool::from(boot_policy) {
        return Status::UNSUPPORTED;
    }
    // SAFETY: the firmware passes back the interface pointer we installed,
    // which is the first field of a live, `repr(C)` `Provider`.
    let data = unsafe { &(*this.cast::<Provider>()).data };
    // SAFETY: `buffer_size` is non-null (checked) and, per the protocol,
    // points to the caller's size.
    let available = unsafe { buffer_size.read() };
    if data.is_empty() {
        return Status::NOT_FOUND;
    }
    if buffer.is_null() || available < data.len() {
        // SAFETY: as above; the caller reads the required size from it.
        unsafe { buffer_size.write(data.len()) };
        return Status::BUFFER_TOO_SMALL;
    }
    // SAFETY: the caller's buffer holds at least `data.len()` bytes (checked)
    // and is its own allocation, so it cannot overlap ours.
    unsafe { ptr::copy_nonoverlapping(data.as_ptr(), buffer.cast::<u8>(), data.len()) };
    // SAFETY: as above.
    unsafe { buffer_size.write(data.len()) };
    Status::SUCCESS
}
