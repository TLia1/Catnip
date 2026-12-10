//! EFI variables: the Boot Loader Interface's and Catnip's own
//! (DESIGN.md, Persistence and the Boot Loader Interface). The encodings
//! and decisions are in [`catnip_core::bli`]; this module only moves bytes.
//!
//! Write rules: a non-volatile variable is written only when its value
//! changes, never in a loop. Flash wears, and some firmware handles a full
//! variable store badly.

use alloc::vec::Vec;

use catnip_core::bli;
use log::{info, warn};
use uefi::runtime::{self, VariableAttributes, VariableVendor};
use uefi::{CString16, Guid, Status};

/// Which vendor GUID a variable lives under.
#[derive(Debug, Clone, Copy)]
pub enum Ns {
    /// The Boot Loader Interface's.
    Loader,
    /// Catnip's own.
    Catnip,
}

impl Ns {
    fn vendor(self) -> VariableVendor {
        let text = match self {
            Self::Loader => bli::LOADER_GUID,
            Self::Catnip => bli::CATNIP_GUID,
        };
        VariableVendor(Guid::try_parse(text).unwrap_or(Guid::ZERO))
    }
}

fn name16(name: &str) -> Option<CString16> {
    CString16::try_from(name).ok()
}

/// A variable's value, or `None` if it is not set or cannot be read.
pub fn get(ns: Ns, name: &str) -> Option<Vec<u8>> {
    let name16 = name16(name)?;
    match runtime::get_variable_boxed(&name16, &ns.vendor()) {
        Ok((data, _)) => Some(data.into_vec()),
        Err(e) if e.status() == Status::NOT_FOUND => None,
        Err(e) => {
            warn!("cannot read the EFI variable {name}: {}", e.status());
            None
        }
    }
}

/// A string variable, empty ones counted as unset.
pub fn get_str(ns: Ns, name: &str) -> Option<alloc::string::String> {
    get(ns, name).and_then(|data| bli::decode_str(&data)).filter(|s| !s.is_empty())
}

/// Sets a variable that lives until the next reset: the information
/// Catnip passes to the OS.
pub fn set_volatile(ns: Ns, name: &str, data: &[u8]) {
    let attributes = VariableAttributes::BOOTSERVICE_ACCESS | VariableAttributes::RUNTIME_ACCESS;
    write(ns, name, attributes, data);
}

pub fn set_volatile_str(name: &str, text: &str) {
    set_volatile(Ns::Loader, name, &bli::encode_str(text));
}

/// Sets a variable that survives a reset, unless it already holds `data`.
/// Returns whether it was written.
pub fn set_persistent(ns: Ns, name: &str, data: &[u8]) -> bool {
    if get(ns, name).as_deref() == Some(data) {
        return false;
    }
    let attributes =
        VariableAttributes::NON_VOLATILE | VariableAttributes::BOOTSERVICE_ACCESS | VariableAttributes::RUNTIME_ACCESS;
    write(ns, name, attributes, data)
}

/// Deletes a variable if it is set. Returns whether it was there.
pub fn delete(ns: Ns, name: &str) -> bool {
    let Some(name16) = name16(name) else { return false };
    match runtime::delete_variable(&name16, &ns.vendor()) {
        Ok(()) => {
            info!("deleted the EFI variable {name}");
            true
        }
        Err(e) if e.status() == Status::NOT_FOUND => false,
        Err(e) => {
            warn!("cannot delete the EFI variable {name}: {}", e.status());
            false
        }
    }
}

fn write(ns: Ns, name: &str, attributes: VariableAttributes, data: &[u8]) -> bool {
    let Some(name16) = name16(name) else { return false };
    match runtime::set_variable(&name16, &ns.vendor(), attributes, data) {
        Ok(()) => true,
        Err(e) => {
            warn!("cannot write the EFI variable {name}: {}", e.status());
            false
        }
    }
}
