//! EFI variables through efivarfs (`/sys/firmware/efi/efivars`): the
//! Boot Loader Interface's, Catnip's own, and the firmware's boot entries.
//!
//! A file there is named `Name-guid` and holds four bytes of attributes,
//! then the value. The kernel marks most of them immutable so that `rm`
//! cannot brick a machine by accident; writing or deleting one clears
//! that flag first, with `chattr -i`.
//!
//! `CATNIP_EFIVARS=DIR` points everything at another directory, which the
//! tests use.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use catnip_core::bli;

/// The UEFI specification's own variables: `Boot####`, `BootOrder`.
pub const GLOBAL_GUID: &str = "8be4df61-93ca-11d2-aa0d-00e098032b8c";
/// `EFI_VARIABLE_NON_VOLATILE | BOOTSERVICE_ACCESS | RUNTIME_ACCESS`.
pub const NV_BS_RT: u32 = 0x7;
const DEFAULT_DIR: &str = "/sys/firmware/efi/efivars";

#[derive(Debug, Clone)]
pub struct Efivars {
    dir: PathBuf,
}

impl Efivars {
    /// The running system's, or `CATNIP_EFIVARS`.
    pub fn system() -> Self {
        let dir = std::env::var_os("CATNIP_EFIVARS").map_or_else(|| PathBuf::from(DEFAULT_DIR), PathBuf::from);
        Self { dir }
    }

    #[cfg(test)]
    pub fn at(dir: &Path) -> Self {
        Self { dir: dir.to_path_buf() }
    }

    /// Whether the system booted through UEFI and exposes its variables.
    pub fn available(&self) -> bool {
        self.dir.is_dir()
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, name: &str, guid: &str) -> PathBuf {
        self.dir.join(format!("{name}-{guid}"))
    }

    /// A variable's value without its attributes, `None` if unset.
    pub fn get(&self, name: &str, guid: &str) -> Result<Option<Vec<u8>>, String> {
        let path = self.path(name, guid);
        match fs::read(&path) {
            Ok(data) if data.len() >= 4 => Ok(Some(data[4..].to_vec())),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    /// A Boot Loader Interface string, empty counted as unset; unreadable
    /// ones count as unset too.
    pub fn loader_str(&self, name: &str) -> Option<String> {
        self.get(name, bli::LOADER_GUID).ok().flatten().and_then(|d| bli::decode_str(&d)).filter(|s| !s.is_empty())
    }

    /// Writes a non-volatile variable, unless it already holds `data`.
    /// Returns whether it was written.
    pub fn set(&self, name: &str, guid: &str, data: &[u8]) -> Result<bool, String> {
        if self.get(name, guid)?.as_deref() == Some(data) {
            return Ok(false);
        }
        let path = self.path(name, guid);
        let mut bytes = NV_BS_RT.to_le_bytes().to_vec();
        bytes.extend_from_slice(data);
        // efivarfs takes a variable in one write.
        let write = || fs::write(&path, &bytes);
        match write() {
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && path.exists() => {
                make_mutable(&path)?;
                write()
            }
            other => other,
        }
        .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        Ok(true)
    }

    /// Deletes a variable. Returns whether it was set.
    pub fn delete(&self, name: &str, guid: &str) -> Result<bool, String> {
        let path = self.path(name, guid);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                make_mutable(&path)?;
                fs::remove_file(&path).map_err(|e| format!("cannot delete {}: {e}", path.display()))?;
                Ok(true)
            }
            Err(e) => Err(format!("cannot delete {}: {e}", path.display())),
        }
    }

    /// The names of the variables under `guid`.
    pub fn names(&self, guid: &str) -> Vec<String> {
        let suffix = format!("-{guid}");
        let mut names: Vec<String> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(&suffix).map(String::from))
            .collect();
        names.sort();
        names
    }
}

/// Clears efivarfs' immutable flag. Without root this fails, and says so.
fn make_mutable(path: &Path) -> Result<(), String> {
    let status = Command::new("chattr")
        .arg("-i")
        .arg(path)
        .status()
        .map_err(|e| format!("cannot run chattr to make {} writable: {e}", path.display()))?;
    if status.success() { Ok(()) } else { Err(format!("chattr -i {} failed ({status}); run as root", path.display())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_set_delete() {
        let dir = std::env::temp_dir().join(format!("catnipctl-efivars-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let vars = Efivars::at(&dir);
        assert_eq!(vars.get("LoaderEntryDefault", bli::LOADER_GUID), Ok(None));
        assert_eq!(vars.set("LoaderEntryDefault", bli::LOADER_GUID, &bli::encode_str("arch")), Ok(true));
        assert_eq!(vars.set("LoaderEntryDefault", bli::LOADER_GUID, &bli::encode_str("arch")), Ok(false));
        let raw = fs::read(dir.join(format!("LoaderEntryDefault-{}", bli::LOADER_GUID))).unwrap();
        assert_eq!(&raw[..4], &[7, 0, 0, 0]);
        assert_eq!(vars.loader_str("LoaderEntryDefault").as_deref(), Some("arch"));
        assert_eq!(vars.names(bli::LOADER_GUID), ["LoaderEntryDefault"]);
        assert_eq!(vars.delete("LoaderEntryDefault", bli::LOADER_GUID), Ok(true));
        assert_eq!(vars.delete("LoaderEntryDefault", bli::LOADER_GUID), Ok(false));
        fs::remove_dir_all(&dir).unwrap();
    }
}
