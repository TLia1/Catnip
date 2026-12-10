//! The entry model: every bootable thing becomes one [`Entry`] with a stable
//! id, whatever its source (DESIGN.md, Boot entries and discovery). The menu,
//! the boot paths, the theme and the editor only ever see this.
//!
//! An entry's snapshots ride along with it ([`Entry::snapshots`]); the
//! snapshot list builds an entry for the one it boots.

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt;

use crate::guid::Guid;
use crate::key::Key;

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

    /// `self` with `name` appended as one more component.
    #[must_use]
    pub fn join(&self, name: &str) -> Self {
        Self::from_bls(&alloc::format!("{}\\{name}", self.0))
    }

    /// Whether both name the same file on a FAT volume, where names ignore
    /// case.
    #[must_use]
    pub fn same_file(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.0.chars().zip(other.0.chars()).all(|(a, b)| fold(a) == fold(b))
    }
}

/// FAT compares long names case-insensitively; lower-casing each character
/// on its own is close enough for the file names boot entries use.
fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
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
    /// The GPT partition with this unique GUID (`PARTUUID=…`).
    PartUuid(Guid),
    /// The FAT volume with this label (`LABEL=…`), compared ignoring case.
    Label(String),
}

impl VolumeRef {
    /// `esp`, `auto`, `PARTUUID=<guid>` or `LABEL=<label>`, as `volume` is
    /// written in `catnip.toml`. The prefixes ignore case.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text.eq_ignore_ascii_case("esp") {
            return Some(Self::Esp);
        }
        if text.eq_ignore_ascii_case("auto") {
            return Some(Self::Auto);
        }
        let (prefix, value) = text.split_once('=')?;
        if prefix.eq_ignore_ascii_case("PARTUUID") {
            Guid::parse(value).map(Self::PartUuid)
        } else if prefix.eq_ignore_ascii_case("LABEL") && !value.is_empty() {
            Some(Self::Label(value.into()))
        } else {
            None
        }
    }

    /// Whether files on `self` and `other` may be the same files: equal,
    /// or either one is `Auto`.
    #[must_use]
    pub fn may_be(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Auto, _) | (_, Self::Auto) => true,
            (Self::Label(a), Self::Label(b)) => a.eq_ignore_ascii_case(b),
            (a, b) => a == b,
        }
    }
}

impl fmt::Display for VolumeRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Esp => f.write_str("esp"),
            Self::Auto => f.write_str("auto"),
            Self::PartUuid(guid) => write!(f, "PARTUUID={guid}"),
            Self::Label(label) => write!(f, "LABEL={label}"),
        }
    }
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
        /// Also pass each initrd as an `initrd=` argument, for kernels older
        /// than 5.8 that do not ask for LoadFile2. Works only for initrds on
        /// the kernel's own volume.
        legacy_initrd: bool,
    },
    /// A Unified Kernel Image: kernel, initrd and command line in one
    /// signed PE file, booted like any EFI application.
    Uki {
        volume: VolumeRef,
        path: EfiPath,
        /// A command line to pass instead of the embedded one. The UKI's stub
        /// ignores it under Secure Boot.
        cmdline: Option<String>,
        /// The image's own `.cmdline`, for the details line.
        embedded_cmdline: Option<String>,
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

/// Where an entry came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// An `[[entry]]` in `catnip.toml`.
    Config,
    /// A Boot Loader Specification entry file, at this path.
    Bls(EfiPath),
    /// A Unified Kernel Image in `/EFI/Linux`.
    Uki,
    /// Found by looking for known loaders (Windows, `/EFI/*/*.efi`).
    Auto,
    /// Firmware setup, reboot, shutdown.
    Builtin,
    /// A filesystem snapshot from `snapshots.toml`, booted from its parent
    /// entry's snapshot list.
    Snapshot,
}

/// Automatic Boot Assessment counters, from `+3-0` in a file name: tries
/// left and failed boots so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tries {
    pub left: u32,
    pub done: u32,
}

/// One bootable thing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub id: EntryId,
    pub title: String,
    /// Shown after the title: a kernel version such as `6.12.4-arch1-1`.
    pub subtitle: Option<String>,
    pub kind: EntryKind,
    pub origin: Origin,
    /// Set for a sub-entry (`parent` in `catnip.toml`), which the menu lists
    /// right after its parent, indented.
    pub parent: Option<EntryId>,
    /// A key that boots this entry straight from the menu.
    pub hotkey: Option<Key>,
    pub tries: Option<Tries>,
    /// The icon to show, by name: `icon` in `catnip.toml`, or what
    /// discovery knows (the EFI shell, the tools). Themes look it up first.
    pub icon: Option<String>,
    /// The operating system's `ID` (from os-release, or a BLS `sort-key`),
    /// then its `ID_LIKE` values: icon names to try after [`Self::icon`]
    /// (DESIGN.md, Icons).
    pub os_ids: Vec<String>,
    /// Snapshots of this entry's system, newest first: the snapshot list
    /// (`s` or Tab) shows them (DESIGN.md, Snapshot support).
    pub snapshots: Vec<crate::snapshot::Snapshot>,
    /// Set when a command line saved from the editor (`CatnipOverrides`)
    /// replaced the entry's own: the line it replaced. The menu shows an
    /// `edited` note, and the editor can bring the original back.
    pub original_cmdline: Option<String>,
}

impl Entry {
    #[must_use]
    pub fn new(id: impl Into<String>, title: impl Into<String>, kind: EntryKind, origin: Origin) -> Self {
        Self {
            id: EntryId::new(id),
            title: title.into(),
            subtitle: None,
            kind,
            origin,
            parent: None,
            hotkey: None,
            tries: None,
            icon: None,
            os_ids: Vec::new(),
            snapshots: Vec::new(),
            original_cmdline: None,
        }
    }

    /// The command line this entry boots with, for the kinds that take one.
    #[must_use]
    pub fn cmdline(&self) -> Option<&str> {
        match &self.kind {
            EntryKind::Linux { cmdline, .. } => Some(cmdline),
            EntryKind::Uki { cmdline, embedded_cmdline, .. } => {
                Some(cmdline.as_deref().or(embedded_cmdline.as_deref()).unwrap_or_default())
            }
            _ => None,
        }
    }

    /// Replaces the command line of a Linux entry or a UKI; other kinds
    /// have none, and are left alone. Returns whether it was set.
    pub fn set_cmdline(&mut self, line: &str) -> bool {
        match &mut self.kind {
            EntryKind::Linux { cmdline, .. } => *cmdline = line.into(),
            EntryKind::Uki { cmdline, .. } => *cmdline = Some(line.into()),
            _ => return false,
        }
        true
    }

    /// The first OS id, if any: `{selected.os}` in theme templates.
    #[must_use]
    pub fn os_id(&self) -> Option<&str> {
        self.os_ids.first().map(String::as_str)
    }

    /// Built-in actions rather than operating systems. Themes show them as a
    /// separate `tools` row, and they are never the default entry.
    #[must_use]
    pub fn is_tool(&self) -> bool {
        matches!(self.kind, EntryKind::FirmwareSetup | EntryKind::Reboot | EntryKind::Shutdown)
    }

    /// Out of boot tries (`+0-N`): it failed every time it was tried, so it
    /// sorts last and is never picked as the default on its own.
    #[must_use]
    pub fn is_bad(&self) -> bool {
        self.tries.is_some_and(|tries| tries.left == 0)
    }

    /// The file this entry boots and its volume, if it boots a file.
    #[must_use]
    pub fn target(&self) -> Option<(&VolumeRef, &EfiPath)> {
        match &self.kind {
            EntryKind::Linux { volume, kernel, .. } => Some((volume, kernel)),
            EntryKind::Uki { volume, path, .. } | EntryKind::Efi { volume, path, .. } => Some((volume, path)),
            _ => None,
        }
    }

    /// Whether both boot the same thing: the same EFI application, or the
    /// same kernel with the same initrds. The command lines may differ.
    #[must_use]
    pub fn same_target(&self, other: &Self) -> bool {
        let same =
            |(v1, p1): (&VolumeRef, &EfiPath), (v2, p2): (&VolumeRef, &EfiPath)| v1.may_be(v2) && p1.same_file(p2);
        match (&self.kind, &other.kind) {
            (EntryKind::Linux { initrds: a, .. }, EntryKind::Linux { initrds: b, .. }) => {
                a.len() == b.len()
                    && a.iter().zip(b).all(|(a, b)| a.same_file(b))
                    && self.target().zip(other.target()).is_some_and(|(x, y)| same(x, y))
            }
            (EntryKind::Linux { .. }, _) | (_, EntryKind::Linux { .. }) => false,
            _ => self.target().zip(other.target()).is_some_and(|(x, y)| same(x, y)),
        }
    }
}

/// Whether `text` can be an OS id or icon name: what os-release allows for
/// `ID`, lower-case letters, digits, `_`, `-` and `.`, and not too long.
/// Anything else is not used as a file name.
#[must_use]
pub fn is_os_id(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && !text.starts_with('.')
        && text.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_ids() {
        for good in ["arch", "opensuse-tumbleweed", "rhel", "ubuntu_core", "fedora.41"] {
            assert!(is_os_id(good), "{good}");
        }
        for bad in ["", "Arch", "../x", "a/b", ".hidden", "with space", &"x".repeat(65)] {
            assert!(!is_os_id(bad), "{bad}");
        }
    }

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
        let entry = |kind| Entry::new("x", "X", kind, Origin::Builtin);
        assert!(entry(EntryKind::Reboot).is_tool());
        assert!(entry(EntryKind::Shutdown).is_tool());
        assert!(entry(EntryKind::FirmwareSetup).is_tool());
        let efi = EntryKind::Efi { volume: VolumeRef::Auto, path: EfiPath::from_bls("/a.efi"), args: None };
        assert!(!entry(efi).is_tool());
    }

    #[test]
    fn join_and_compare_paths() {
        let dir = EfiPath::from_bls("/EFI/Linux");
        assert_eq!(dir.join("arch.efi").as_str(), r"\EFI\Linux\arch.efi");
        assert!(EfiPath::from_bls("/EFI/BOOT/BOOTX64.EFI").same_file(&EfiPath::from_bls("/efi/boot/bootx64.efi")));
        assert!(!EfiPath::from_bls("/a.efi").same_file(&EfiPath::from_bls("/b.efi")));
    }

    #[test]
    fn volume_refs() {
        assert_eq!(VolumeRef::parse("esp"), Some(VolumeRef::Esp));
        assert_eq!(VolumeRef::parse("AUTO"), Some(VolumeRef::Auto));
        let guid = "ca7c0de0-0000-4000-8000-000000000e5b";
        let part = VolumeRef::parse(&alloc::format!("partuuid={guid}")).unwrap();
        assert_eq!(alloc::string::ToString::to_string(&part), alloc::format!("PARTUUID={guid}"));
        assert_eq!(VolumeRef::parse("LABEL=Windows"), Some(VolumeRef::Label("Windows".into())));
        for bad in ["", "boot", "PARTUUID=nope", "LABEL=", "UUID=1234"] {
            assert_eq!(VolumeRef::parse(bad), None, "{bad:?}");
        }
        assert!(VolumeRef::Auto.may_be(&part));
        assert!(!VolumeRef::Esp.may_be(&part));
        assert!(VolumeRef::Label("ESP".into()).may_be(&VolumeRef::Label("esp".into())));
    }

    #[test]
    fn same_target() {
        let linux = |kernel: &str, initrds: &[&str], cmdline: &str| {
            let kind = EntryKind::Linux {
                volume: VolumeRef::Esp,
                kernel: EfiPath::from_bls(kernel),
                initrds: initrds.iter().map(|p| EfiPath::from_bls(p)).collect(),
                cmdline: cmdline.into(),
                legacy_initrd: false,
            };
            Entry::new("x", "X", kind, Origin::Config)
        };
        let a = linux("/vmlinuz-linux", &["/initramfs-linux.img"], "root=x");
        assert!(a.same_target(&linux("/VMLINUZ-LINUX", &["/initramfs-linux.img"], "quiet")));
        assert!(!a.same_target(&linux("/vmlinuz-linux", &["/initramfs-linux-fallback.img"], "root=x")));
        let efi = |volume, path: &str| {
            Entry::new("w", "W", EntryKind::Efi { volume, path: EfiPath::from_bls(path), args: None }, Origin::Auto)
        };
        let windows = "/EFI/Microsoft/Boot/bootmgfw.efi";
        assert!(efi(VolumeRef::Auto, windows).same_target(&efi(VolumeRef::Esp, windows)));
        assert!(!efi(VolumeRef::Esp, windows).same_target(&a));
        assert!(!a.same_target(&efi(VolumeRef::Esp, "/vmlinuz-linux")));
    }
}
