//! The firmware's logo, from the ACPI BGRT (DESIGN.md, Handoff): found
//! through the ACPI 2.0 RSDP in the configuration table and the XSDT.
//! The parsing is [`catnip_core::handoff`]'s; this module only reads
//! memory, which boot services map one to one.

use alloc::vec::Vec;

use catnip_core::handoff::{self, Bgrt};
use log::{info, warn};
use uefi::system;
use uefi::table::cfg::ConfigTableEntry;

/// A table larger than this is not one Catnip reads.
const MAX_TABLE: usize = 64 << 10;
/// The logo is a few hundred kB; this is far more.
const MAX_IMAGE: usize = 32 << 20;

/// The BGRT and a copy of its image, if the firmware has both.
pub fn bgrt() -> Option<(Bgrt, Vec<u8>)> {
    let rsdp = system::with_config_table(|entries| {
        entries.iter().find(|entry| entry.guid == ConfigTableEntry::ACPI2_GUID).map(|entry| entry.address as u64)
    })?;
    let xsdt = handoff::xsdt_address(&read(rsdp, 36)?)?;
    let length = handoff::table_length(&read(xsdt, 36)?)?;
    let tables = handoff::xsdt_tables(&read(xsdt, length.min(MAX_TABLE))?);
    for address in tables {
        let Some(header) = read(address, 36) else { continue };
        if &header[..4] != Bgrt::SIGNATURE {
            continue;
        }
        let length = handoff::table_length(&header)?.min(MAX_TABLE);
        let Some(table) = Bgrt::parse(&read(address, length)?) else {
            warn!("the BGRT is too short");
            return None;
        };
        let size = handoff::bmp_file_size(&read(table.address, 6)?);
        let image = match size {
            Some(size) if size <= MAX_IMAGE => read(table.address, size)?,
            Some(size) => {
                warn!("the BGRT's image says it is {size} bytes: not read");
                return None;
            }
            None => {
                warn!("the BGRT's image is not a BMP");
                return None;
            }
        };
        info!(
            "BGRT: {} bytes at {:#x}, at {}, {}, status {}",
            image.len(),
            table.address,
            table.x,
            table.y,
            if table.displayed { "displayed" } else { "not displayed" }
        );
        return Some((table, image));
    }
    info!("no BGRT");
    None
}

/// A copy of `length` bytes of memory at `address`.
fn read(address: u64, length: usize) -> Option<Vec<u8>> {
    let start = usize::try_from(address).ok().filter(|&start| start != 0)?;
    start.checked_add(length)?;
    // SAFETY: under boot services memory is identity-mapped, and these
    // addresses come from the firmware's own ACPI tables, which point at
    // its tables and at the logo it loaded; the bytes are copied at once
    // and never written. A firmware that lies about them is one Catnip
    // cannot defend against.
    let bytes = unsafe { core::slice::from_raw_parts(start as *const u8, length) };
    Some(bytes.to_vec())
}
