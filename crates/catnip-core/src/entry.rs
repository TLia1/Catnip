//! The entry model: every bootable thing becomes one [`Entry`] with a stable
//! id, whatever its source (DESIGN.md, Boot entries and discovery). The menu,
//! the boot paths and, later, the theme and the editor only ever see this.
//!
//! M1 carries what the text menu and the boot paths need. Icons, badges,
//! sort keys, boot counters and children arrive with the milestones that use
//! them.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

/// A stable entry id. `@saved`, one-shot boots and saved command-line
/// overrides all refer to entries by it, so it must not change across reboots.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EntryId(String);

impl EntryId {
    pub fn new(id: impl Into<String>) -> Self {
        Self(id.into())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for EntryId {
    fn from(id: &str) -> Self {
        Self::new(id)
    }
}

impl fmt::Display for EntryId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An absolute path on a UEFI volume, with `\` separators.
///
/// BLS files and `catnip.toml` write paths with `/`; firmware file paths use
/// `\`. [`EfiPath::from_bls`] is the one place that converts between them.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EfiPath(String);

impl EfiPath {
    /// Converts `/vmlinuz-linux` to `\vmlinuz-linux`. Either separator is
    /// accepted, runs of separators collapse, and the result is always
    /// absolute with no trailing separator.
    #[must_use]
    pub fn from_bls(path: &str) -> Self {
        let mut out = String::with_capacity(path.len() + 1);
        for part in path.split(['/', '\\']).filter(|part| !part.is_empty()) {
            out.push('\\');
            out.push_str(part);
        }
        if out.is_empty() {
            out.push('\\');
        }
        Self(out)
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The last component: `vmlinuz-linux` for `\vmlinuz-linux`.
    #[must_use]
    pub fn file_name(&self) -> &str {
        self.0.rsplit('\\').next().unwrap_or_default()
    }
}

impl fmt::Display for EfiPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which volume an entry's files live on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VolumeRef {
    /// The EFI System Partition Catnip itself was loaded from.
    Esp,
    /// The first FAT volume that holds the file, the ESP first. Used for
    /// loaders that may sit on another disk, such as Windows.
    Auto,
}

/// What booting an entry does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EntryKind {
    /// A Linux kernel started through its EFI stub, with a command line and
    /// initrds served over LoadFile2 in this order (microcode first).
    Linux {
        volume: VolumeRef,
        kernel: EfiPath,
        initrds: Vec<EfiPath>,
        cmdline: String,
    },
    /// Any other EFI application, chainloaded, with optional arguments.
    Efi {
        volume: VolumeRef,
        path: EfiPath,
        args: Option<String>,
    },
    /// Reboot into the firmware's setup screen.
    FirmwareSetup,
    Reboot,
    Shutdown,
}

/// One bootable thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: EntryId,
    pub title: String,
    pub kind: EntryKind,
}

impl Entry {
    /// Built-in actions rather than operating systems. Themes show them as a
    /// separate `tools` row, and they are never the default entry.
    #[must_use]
    pub fn is_tool(&self) -> bool {
        matches!(self.kind, EntryKind::FirmwareSetup | EntryKind::Reboot | EntryKind::Shutdown)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_bls_converts_separators() {
        assert_eq!(EfiPath::from_bls("/vmlinuz-linux").as_str(), r"\vmlinuz-linux");
        assert_eq!(EfiPath::from_bls("/EFI/Microsoft/Boot/bootmgfw.efi").as_str(), r"\EFI\Microsoft\Boot\bootmgfw.efi");
    }

    #[test]
    fn from_bls_normalises() {
        assert_eq!(EfiPath::from_bls("vmlinuz").as_str(), r"\vmlinuz");
        assert_eq!(EfiPath::from_bls("//EFI///arch//").as_str(), r"\EFI\arch");
        assert_eq!(EfiPath::from_bls(r"\EFI/mixed\path").as_str(), r"\EFI\mixed\path");
        assert_eq!(EfiPath::from_bls("").as_str(), r"\");
        assert_eq!(EfiPath::from_bls("/").as_str(), r"\");
    }

    #[test]
    fn file_name_is_the_last_component() {
        assert_eq!(EfiPath::from_bls("/EFI/Linux/arch.efi").file_name(), "arch.efi");
        assert_eq!(EfiPath::from_bls("/").file_name(), "");
    }

    #[test]
    fn tools_are_the_built_in_actions() {
        let entry = |kind| Entry { id: "x".into(), title: "X".into(), kind };
        assert!(entry(EntryKind::Reboot).is_tool());
        assert!(entry(EntryKind::Shutdown).is_tool());
        assert!(entry(EntryKind::FirmwareSetup).is_tool());
        let efi = EntryKind::Efi { volume: VolumeRef::Auto, path: EfiPath::from_bls("/a.efi"), args: None };
        assert!(!entry(efi).is_tool());
    }
}
