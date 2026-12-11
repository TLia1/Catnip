//! The systemd Boot Loader Interface (DESIGN.md, Persistence and the Boot
//! Loader Interface): the EFI variables through which `bootctl`,
//! `systemctl reboot --boot-loader-entry=`, `systemd-analyze` and
//! `systemd-bless-boot` talk to a boot loader, and Catnip's own.
//!
//! Everything here is the pure half: names, encodings, and the decisions
//! the variables feed (which entry is the default, how long the menu
//! waits). `catnip-efi` reads and writes them through the firmware, and
//! `catnipctl` through efivarfs, with the same code.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::bls;
use crate::config::{self, DefaultEntry, MenuMode, Timeout};
use crate::discover::{self, Chosen};
use crate::entry::{EfiPath, Entry, Origin, Tries};

/// The vendor GUID of the Boot Loader Interface variables.
pub const LOADER_GUID: &str = "4a67b082-0a4c-41cf-b6c7-440b29bb8c4f";
/// Catnip's own vendor GUID, for `CatnipOverrides` and `CatnipVersion`.
/// Chosen once with `uuidgen -r`; it must never change.
pub const CATNIP_GUID: &str = "fc5bb4a2-d358-4229-b701-c4f8d1c51ee2";

/// Variables Catnip sets for the OS on every boot (volatile).
pub const LOADER_INFO: &str = "LoaderInfo";
pub const LOADER_FIRMWARE_INFO: &str = "LoaderFirmwareInfo";
pub const LOADER_FIRMWARE_TYPE: &str = "LoaderFirmwareType";
pub const LOADER_DEVICE_PART_UUID: &str = "LoaderDevicePartUUID";
pub const LOADER_IMAGE_IDENTIFIER: &str = "LoaderImageIdentifier";
pub const LOADER_TIME_INIT_USEC: &str = "LoaderTimeInitUSec";
pub const LOADER_TIME_MENU_USEC: &str = "LoaderTimeMenuUSec";
pub const LOADER_TIME_EXEC_USEC: &str = "LoaderTimeExecUSec";
pub const LOADER_ENTRIES: &str = "LoaderEntries";
pub const LOADER_ENTRY_SELECTED: &str = "LoaderEntrySelected";
pub const LOADER_FEATURES: &str = "LoaderFeatures";
/// The path of the entry file a boot-counting rename just produced, for
/// `systemd-bless-boot`.
pub const LOADER_BOOT_COUNT_PATH: &str = "LoaderBootCountPath";
/// The TPM 2.0's active PCR banks, as a hexadecimal bitmask of
/// `EFI_TCG2_BOOT_HASH_ALG_*`; `0` without one.
pub const LOADER_TPM2_ACTIVE_PCR_BANKS: &str = "LoaderTpm2ActivePcrBanks";

/// Variables the OS sets and Catnip reads (non-volatile).
pub const LOADER_ENTRY_DEFAULT: &str = "LoaderEntryDefault";
/// Read, then deleted: it is good for one boot.
pub const LOADER_ENTRY_ONESHOT: &str = "LoaderEntryOneShot";
pub const LOADER_CONFIG_TIMEOUT: &str = "LoaderConfigTimeout";
/// Read, then deleted, like the one-shot entry.
pub const LOADER_CONFIG_TIMEOUT_ONESHOT: &str = "LoaderConfigTimeoutOneShot";
/// Written by Catnip when `boot.default = "@saved"`; non-volatile.
pub const LOADER_ENTRY_LAST_BOOTED: &str = "LoaderEntryLastBooted";

/// Catnip's own variables, under [`CATNIP_GUID`].
pub const CATNIP_VERSION: &str = "CatnipVersion";

/// `LoaderFeatures` bits. Only those Catnip really implements are set.
pub mod feature {
    pub const CONFIG_TIMEOUT: u64 = 1 << 0;
    pub const CONFIG_TIMEOUT_ONE_SHOT: u64 = 1 << 1;
    pub const ENTRY_DEFAULT: u64 = 1 << 2;
    pub const ENTRY_ONESHOT: u64 = 1 << 3;
    pub const BOOT_COUNTING: u64 = 1 << 4;
    pub const XBOOTLDR: u64 = 1 << 5;
    pub const SORT_KEY: u64 = 1 << 8;
    pub const SAVED_ENTRY: u64 = 1 << 9;
    pub const SHIM_RETAIN_PROTOCOL: u64 = 1 << 12;
    pub const MENU_DISABLE: u64 = 1 << 13;
    pub const TPM2_ACTIVE_PCR_BANKS: u64 = 1 << 18;

    /// Every feature Catnip has, with boot counting only when
    /// `boot.counting` turns it on.
    #[must_use]
    pub const fn supported(counting: bool) -> u64 {
        let all = CONFIG_TIMEOUT
            | CONFIG_TIMEOUT_ONE_SHOT
            | ENTRY_DEFAULT
            | ENTRY_ONESHOT
            | XBOOTLDR
            | SORT_KEY
            | SAVED_ENTRY;
        let all = all | SHIM_RETAIN_PROTOCOL | MENU_DISABLE | TPM2_ACTIVE_PCR_BANKS;
        if counting { all | BOOT_COUNTING } else { all }
    }

    /// The names of the bits set in `bits`, for `catnipctl status`.
    #[must_use]
    pub fn names(bits: u64) -> alloc::vec::Vec<&'static str> {
        const NAMES: &[(u64, &str)] = &[
            (CONFIG_TIMEOUT, "timeout"),
            (CONFIG_TIMEOUT_ONE_SHOT, "one-shot timeout"),
            (ENTRY_DEFAULT, "default entry"),
            (ENTRY_ONESHOT, "one-shot entry"),
            (BOOT_COUNTING, "boot counting"),
            (XBOOTLDR, "XBOOTLDR"),
            (1 << 6, "random seed"),
            (1 << 7, "drivers"),
            (SORT_KEY, "sort-key"),
            (SAVED_ENTRY, "@saved"),
            (1 << 10, "devicetree"),
            (1 << 11, "Secure Boot key enrollment"),
            (SHIM_RETAIN_PROTOCOL, "ShimRetainProtocol"),
            (MENU_DISABLE, "menu-disabled"),
            (1 << 14, "multi-profile UKIs"),
            (TPM2_ACTIVE_PCR_BANKS, "TPM2 PCR banks"),
        ];
        NAMES.iter().filter(|(bit, _)| bits & bit != 0).map(|(_, name)| *name).collect()
    }
}

/// A string as the interface stores it: UTF-16LE with a NUL at the end.
#[must_use]
pub fn encode_str(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(2 * text.len() + 2);
    for unit in text.encode_utf16().chain([0]) {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// A UTF-16LE string, up to its first NUL or its end. `None` if the data
/// is not whole UTF-16 code units.
#[must_use]
pub fn decode_str(data: &[u8]) -> Option<String> {
    decode_list(data)?.into_iter().next().or_else(|| Some(String::new()))
}

/// A list of strings, each NUL-terminated, as `LoaderEntries` holds them.
#[must_use]
pub fn encode_list<'a>(items: impl IntoIterator<Item = &'a str>) -> Vec<u8> {
    let mut out = Vec::new();
    for item in items {
        out.extend(encode_str(item));
    }
    out
}

/// The strings of a NUL-separated UTF-16LE list; a last one without its
/// NUL counts too. `None` if the data is not whole UTF-16 code units.
#[must_use]
pub fn decode_list(data: &[u8]) -> Option<Vec<String>> {
    if !data.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = data.as_chunks::<2>().0.iter().map(|&pair| u16::from_le_bytes(pair)).collect();
    let mut out = Vec::new();
    let mut rest = &units[..];
    while !rest.is_empty() {
        let end = rest.iter().position(|&u| u == 0).unwrap_or(rest.len());
        out.push(char::decode_utf16(rest[..end].iter().copied()).map(|c| c.unwrap_or('\u{fffd}')).collect());
        rest = rest.get(end + 1..).unwrap_or_default();
    }
    Some(out)
}

/// `LoaderFeatures` and the other 64-bit values: little-endian.
#[must_use]
pub fn decode_u64(data: &[u8]) -> Option<u64> {
    Some(u64::from_le_bytes(data.try_into().ok()?))
}

/// `LoaderFirmwareInfo`: the vendor and its revision, as systemd-boot
/// writes it (`EDK II 1.00`).
#[must_use]
pub fn firmware_info(vendor: &str, revision: u32) -> String {
    format!("{vendor} {}.{:02}", revision >> 16, revision & 0xffff)
}

/// `LoaderFirmwareType`: `UEFI 2.70`.
#[must_use]
pub fn firmware_type(major: u16, minor: u16) -> String {
    format!("UEFI {major}.{minor:02}")
}

/// What `LoaderConfigTimeout` and its one-shot twin may say: seconds as
/// a decimal string, or a word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutVar {
    Secs(u32),
    /// `menu-force`: show the menu and wait.
    MenuForce,
    /// `menu-hidden`: boot the default unless a key is pressed in time.
    MenuHidden,
    /// `menu-disabled`: boot the default, no key opens the menu.
    MenuDisabled,
}

/// `bootctl set-timeout` writes `menu-force` and `menu-hidden` as the
/// numbers systemd-boot uses for them, so those mean the same.
const MENU_FORCE_NUMBER: u64 = u32::MAX as u64;

impl TimeoutVar {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        match text {
            "menu-force" => Some(Self::MenuForce),
            "menu-hidden" => Some(Self::MenuHidden),
            "menu-disabled" => Some(Self::MenuDisabled),
            _ => match text.parse::<u64>().ok()? {
                0 => Some(Self::MenuHidden),
                n if n >= MENU_FORCE_NUMBER => Some(Self::MenuForce),
                n => Some(Self::Secs(n as u32)),
            },
        }
    }
}

/// How the menu shows on this boot: `boot.timeout`, `boot.menu` and
/// `boot.hidden_grace_ms`, after the interface's timeout variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Timing {
    pub menu: MenuMode,
    pub timeout: Timeout,
    pub grace_ms: u32,
    /// Which variable decided it, for the log.
    pub from: Option<&'static str>,
}

/// `LoaderConfigTimeoutOneShot` first (`systemctl reboot
/// --boot-loader-menu=`, which always shows the menu; 0 waits for a key),
/// then `LoaderConfigTimeout` (`bootctl set-timeout`), then `catnip.toml`.
#[must_use]
pub fn timing(boot: &config::Boot, timeout: Option<TimeoutVar>, oneshot: Option<TimeoutVar>) -> Timing {
    let from_config = Timing { menu: boot.menu, timeout: boot.timeout, grace_ms: boot.hidden_grace_ms, from: None };
    let apply = |var: TimeoutVar, from: &'static str| {
        let (menu, timeout, grace_ms) = match var {
            TimeoutVar::Secs(secs) => (MenuMode::Visible, Timeout::Secs(secs), boot.hidden_grace_ms),
            TimeoutVar::MenuForce => (MenuMode::Visible, Timeout::Forever, boot.hidden_grace_ms),
            TimeoutVar::MenuHidden => (MenuMode::Hidden, Timeout::Secs(0), boot.hidden_grace_ms),
            TimeoutVar::MenuDisabled => (MenuMode::Hidden, Timeout::Secs(0), 0),
        };
        Timing { menu, timeout, grace_ms, from: Some(from) }
    };
    match (oneshot, timeout) {
        (Some(TimeoutVar::MenuHidden), _) => apply(TimeoutVar::MenuForce, LOADER_CONFIG_TIMEOUT_ONESHOT),
        (Some(var), _) => apply(var, LOADER_CONFIG_TIMEOUT_ONESHOT),
        (None, Some(var)) => apply(var, LOADER_CONFIG_TIMEOUT),
        (None, None) => from_config,
    }
}

/// Whether `wanted`, an id from a variable, names `entry`. Ids are
/// compared exactly, but the forms other tools write are accepted too:
/// a BLS entry's file name (`arch.conf`, with or without a boot counter)
/// and a UKI's without `.efi`.
#[must_use]
pub fn matches(entry: &Entry, wanted: &str) -> bool {
    let id = entry.id.as_str();
    if wanted == id {
        return true;
    }
    match entry.origin {
        Origin::Bls(_) => bls::strip_suffix_ignore_case(wanted, ".conf")
            .map(|stem| bls::split_counter(stem).0)
            .is_some_and(|stem| stem == id),
        Origin::Uki => {
            let stem = bls::strip_suffix_ignore_case(wanted, ".efi").unwrap_or(wanted);
            id.strip_suffix(".efi").is_some_and(|own| own == bls::split_counter(stem).0)
        }
        _ => false,
    }
}

/// The first entry `wanted` names.
#[must_use]
pub fn find(entries: &[Entry], wanted: &str) -> Option<usize> {
    entries.iter().position(|e| matches(e, wanted))
}

/// The variables that choose the default entry, as read at startup.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EntryVars {
    pub oneshot: Option<String>,
    pub default: Option<String>,
    pub last_booted: Option<String>,
}

/// Where the default came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    OneShot,
    /// `LoaderEntryDefault`.
    EfiDefault,
    /// `boot.default`, `@saved` included, or the first entry.
    Config,
}

/// The default entry (DESIGN.md, Default entry resolution): first match
/// wins among `LoaderEntryOneShot`, `LoaderEntryDefault`, then
/// `boot.default` with `@saved` meaning `LoaderEntryLastBooted`, then the
/// first entry that is not out of tries. A variable naming no entry is
/// passed over with a warning.
#[must_use]
pub fn choose_default(entries: &[Entry], default: &DefaultEntry, vars: &EntryVars) -> (Chosen, Source) {
    let mut warnings = Vec::new();
    for (wanted, name, source) in [
        (&vars.oneshot, LOADER_ENTRY_ONESHOT, Source::OneShot),
        (&vars.default, LOADER_ENTRY_DEFAULT, Source::EfiDefault),
    ] {
        let Some(wanted) = wanted.as_deref().filter(|w| !w.is_empty()) else { continue };
        match find(entries, wanted) {
            Some(index) if !entries[index].is_tool() || source == Source::OneShot => {
                let warning = (!warnings.is_empty()).then(|| warnings.join("; "));
                return (Chosen { index: Some(index), warning }, source);
            }
            _ => warnings.push(format!("{name} names \"{wanted}\", which is not an entry")),
        }
    }
    let saved = vars.last_booted.as_deref().and_then(|id| find(entries, id)).map(|i| entries[i].id.as_str());
    let mut chosen = discover::choose_default(entries, default, saved);
    if let Some(warning) = chosen.warning.take() {
        warnings.push(warning);
    }
    if !warnings.is_empty() {
        chosen.warning = Some(warnings.join("; "));
    }
    (chosen, Source::Config)
}

/// The id to write for `entry` in `LoaderEntryLastBooted`: none for the
/// built-in tools and for snapshots, which are one-off rescues and must
/// not become the default by being booted once.
#[must_use]
pub fn saved_id(entry: &Entry) -> Option<&str> {
    (!entry.is_tool() && entry.origin != Origin::Snapshot).then_some(entry.id.as_str())
}

/// The file a boot-counted entry boots from, and its name after this
/// try: `arch+3-0.conf` becomes `arch+2-1.conf`. `None` if the entry has
/// no counter, or none left (it boots, uncounted, as systemd-boot does).
#[must_use]
pub fn counted_rename(entry: &Entry) -> Option<(EfiPath, String)> {
    let tries = entry.tries?;
    let path = match (&entry.origin, &entry.kind) {
        (Origin::Bls(path), _) => path.clone(),
        (Origin::Uki, crate::entry::EntryKind::Uki { path, .. }) => path.clone(),
        _ => return None,
    };
    let name = next_counter_name(path.file_name(), tries)?;
    Some((path, name))
}

/// `arch+3-0.conf` with `tries` = 3 left, 0 done → `arch+2-1.conf`.
#[must_use]
pub fn next_counter_name(file_name: &str, tries: Tries) -> Option<String> {
    if tries.left == 0 {
        return None;
    }
    let dot = file_name.rfind('.')?;
    let (stem, suffix) = file_name.split_at(dot);
    let (name, found) = bls::split_counter(stem);
    found?;
    Some(format!("{name}+{}-{}{suffix}", tries.left - 1, tries.done.saturating_add(1)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Boot;
    use crate::entry::{EntryKind, VolumeRef};
    use alloc::vec;

    fn bls(id: &str, file: &str) -> Entry {
        let kind = EntryKind::Linux {
            volume: VolumeRef::Esp,
            kernel: EfiPath::from_bls("/k"),
            initrds: vec![],
            cmdline: String::new(),
            legacy_initrd: false,
        };
        let mut e = Entry::new(id, id, kind, Origin::Bls(EfiPath::from_bls(&format!("/loader/entries/{file}"))));
        e.tries = bls::split_counter(file.trim_end_matches(".conf")).1;
        e
    }

    fn uki(id: &str) -> Entry {
        let kind = EntryKind::Uki {
            volume: VolumeRef::Esp,
            path: EfiPath::from_bls(&format!("/EFI/Linux/{id}")),
            cmdline: None,
            embedded_cmdline: None,
        };
        Entry::new(id, id, kind, Origin::Uki)
    }

    fn tool() -> Entry {
        Entry::new("reboot", "Reboot", EntryKind::Reboot, Origin::Builtin)
    }

    #[test]
    fn strings_round_trip() {
        assert_eq!(encode_str("ab"), [b'a', 0, b'b', 0, 0, 0]);
        assert_eq!(decode_str(&encode_str("Catnip 0.1.0")).as_deref(), Some("Catnip 0.1.0"));
        assert_eq!(decode_str(b"a\0").as_deref(), Some("a"));
        assert_eq!(decode_str(b"a").as_deref(), None);
        assert_eq!(decode_str(&[]).as_deref(), Some(""));
        let list = encode_list(["arch", "auto-windows"]);
        assert_eq!(decode_list(&list).unwrap(), ["arch", "auto-windows"]);
        assert_eq!(decode_u64(&5u64.to_le_bytes()), Some(5));
    }

    #[test]
    fn firmware_strings() {
        assert_eq!(firmware_info("EDK II", 0x10000), "EDK II 1.00");
        assert_eq!(firmware_type(2, 70), "UEFI 2.70");
    }

    #[test]
    fn timeouts() {
        assert_eq!(TimeoutVar::parse("5"), Some(TimeoutVar::Secs(5)));
        assert_eq!(TimeoutVar::parse("0"), Some(TimeoutVar::MenuHidden));
        assert_eq!(TimeoutVar::parse("4294967295"), Some(TimeoutVar::MenuForce));
        assert_eq!(TimeoutVar::parse("menu-disabled"), Some(TimeoutVar::MenuDisabled));
        assert_eq!(TimeoutVar::parse("soon"), None);

        let boot = Boot { menu: MenuMode::Hidden, ..Boot::default() };
        let t = timing(&boot, None, None);
        assert_eq!((t.menu, t.timeout, t.from), (MenuMode::Hidden, Timeout::Secs(5), None));
        let t = timing(&boot, Some(TimeoutVar::Secs(3)), None);
        assert_eq!((t.menu, t.timeout), (MenuMode::Visible, Timeout::Secs(3)));
        // The one-shot wins, and its 0 means "wait for me".
        let t = timing(&boot, Some(TimeoutVar::Secs(3)), Some(TimeoutVar::MenuHidden));
        assert_eq!(
            (t.menu, t.timeout, t.from),
            (MenuMode::Visible, Timeout::Forever, Some(LOADER_CONFIG_TIMEOUT_ONESHOT))
        );
        let t = timing(&Boot::default(), Some(TimeoutVar::MenuDisabled), None);
        assert_eq!((t.menu, t.grace_ms), (MenuMode::Hidden, 0));
    }

    #[test]
    fn ids_other_tools_write() {
        let entry = bls("arch", "arch+2-1.conf");
        assert!(matches(&entry, "arch"));
        assert!(matches(&entry, "arch.conf"));
        assert!(matches(&entry, "arch+3-0.conf"));
        assert!(!matches(&entry, "arch-lts.conf"));
        let entry = uki("arch-6.12.efi");
        assert!(matches(&entry, "arch-6.12.efi"));
        assert!(matches(&entry, "arch-6.12"));
        assert!(!matches(&tool(), "reboot.conf"));
    }

    #[test]
    fn default_order() {
        let entries = vec![bls("a", "a.conf"), bls("b", "b.conf"), bls("c", "c.conf"), tool()];
        let pick = |vars: EntryVars, default: DefaultEntry| {
            let (chosen, source) = choose_default(&entries, &default, &vars);
            (chosen.index, source, chosen.warning.is_some())
        };
        let vars = |oneshot: Option<&str>, default: Option<&str>, last: Option<&str>| EntryVars {
            oneshot: oneshot.map(Into::into),
            default: default.map(Into::into),
            last_booted: last.map(Into::into),
        };
        let first = DefaultEntry::First;
        assert_eq!(pick(vars(Some("c.conf"), Some("b"), None), first.clone()), (Some(2), Source::OneShot, false));
        assert_eq!(pick(vars(None, Some("b"), None), first.clone()), (Some(1), Source::EfiDefault, false));
        assert_eq!(pick(vars(Some("gone"), Some("b"), None), first.clone()), (Some(1), Source::EfiDefault, true));
        assert_eq!(pick(vars(None, None, Some("c")), DefaultEntry::Saved), (Some(2), Source::Config, false));
        assert_eq!(pick(vars(None, None, Some("c")), first.clone()), (Some(0), Source::Config, false));
        // A tool is never the standing default, but may be booted once.
        assert_eq!(pick(vars(None, Some("reboot"), None), first.clone()), (Some(0), Source::Config, true));
        assert_eq!(pick(vars(Some("reboot"), None, None), first), (Some(3), Source::OneShot, false));
    }

    #[test]
    fn boot_counting_names() {
        let t = |left, done| Tries { left, done };
        assert_eq!(next_counter_name("arch+3-0.conf", t(3, 0)).as_deref(), Some("arch+2-1.conf"));
        assert_eq!(next_counter_name("arch+1.conf", t(1, 0)).as_deref(), Some("arch+0-1.conf"));
        assert_eq!(next_counter_name("linux+2-1.efi", t(2, 1)).as_deref(), Some("linux+1-2.efi"));
        assert_eq!(next_counter_name("arch+0-3.conf", t(0, 3)), None);
        assert_eq!(next_counter_name("arch.conf", t(3, 0)), None);
        let entry = bls("arch", "arch+3-0.conf");
        let (path, name) = counted_rename(&entry).unwrap();
        assert_eq!((path.as_str(), name.as_str()), ("\\loader\\entries\\arch+3-0.conf", "arch+2-1.conf"));
        assert_eq!(counted_rename(&bls("x", "x.conf")), None);
    }

    #[test]
    fn features() {
        assert_eq!(feature::supported(false) & feature::BOOT_COUNTING, 0);
        assert_ne!(feature::supported(true) & feature::BOOT_COUNTING, 0);
        assert!(feature::names(feature::supported(true)).contains(&"@saved"));
        assert!(feature::names(feature::supported(false)).contains(&"TPM2 PCR banks"));
        assert_eq!(feature::supported(false) & (1 << 18), 1 << 18, "bit 18 of the Boot Loader Interface");
    }
}
