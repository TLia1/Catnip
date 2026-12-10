//! Boot Loader Specification Type #1 entries: `/loader/entries/*.conf`, as
//! written by `kernel-install` and distribution hooks (DESIGN.md, Sources).
//!
//! One `key value` pair per line; `#` starts a comment. Catnip reads
//! `title`, `version`, `machine-id`, `sort-key`, `linux`, `initrd`
//! (repeatable), `options` (repeatable, joined with spaces), `efi`,
//! `devicetree` and `architecture`, and ignores other keys, as the
//! specification requires.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::diag::{Pos, Problem};
use crate::entry::{EfiPath, Entry, EntryKind, Origin, Tries, VolumeRef};

/// Where entries live, on the ESP and on an XBOOTLDR partition.
pub const DIR: &str = "/loader/entries";
/// Entry files are a few hundred bytes.
pub const MAX_SIZE: usize = 64 * 1024;

/// An entry file's keys.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BlsEntry {
    pub title: Option<String>,
    pub version: Option<String>,
    pub machine_id: Option<String>,
    pub sort_key: Option<String>,
    pub linux: Option<String>,
    pub initrd: Vec<String>,
    pub options: Vec<String>,
    pub efi: Option<String>,
    pub devicetree: Option<String>,
    pub architecture: Option<String>,
}

/// Reads an entry file. `file` names it in problems.
#[must_use]
pub fn parse(text: &str, file: &str) -> (BlsEntry, Vec<Problem>) {
    let mut entry = BlsEntry::default();
    let mut problems = Vec::new();
    for (index, line) in text.strip_prefix('\u{feff}').unwrap_or(text).lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (key, value) = line.split_once([' ', '\t']).map_or((line, ""), |(k, v)| (k, v.trim()));
        let line_no = u32::try_from(index + 1).unwrap_or(u32::MAX);
        if value.is_empty() {
            problems.push(Problem::warning(file, Some(Pos::new(line_no, 1)), alloc::format!("`{key}` has no value")));
            continue;
        }
        let value = value.to_string();
        match key {
            "title" => entry.title = Some(value),
            "version" => entry.version = Some(value),
            "machine-id" => entry.machine_id = Some(value),
            "sort-key" => entry.sort_key = Some(value),
            "linux" => entry.linux = Some(value),
            "initrd" => entry.initrd.push(value),
            "options" => entry.options.push(value),
            "efi" => entry.efi = Some(value),
            "devicetree" => entry.devicetree = Some(value),
            "architecture" => entry.architecture = Some(value),
            _ => {}
        }
    }
    (entry, problems)
}

/// Splits the Automatic Boot Assessment counter off a file stem:
/// `arch+3-0` → (`arch`, 3 left, 0 done); `arch+2` → 2 left, 0 done.
#[must_use]
pub fn split_counter(stem: &str) -> (&str, Option<Tries>) {
    let number =
        |s: &str| if !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()) { s.parse::<u32>().ok() } else { None };
    let parse = || -> Option<(&str, Tries)> {
        let (name, counter) = stem.rsplit_once('+')?;
        if name.is_empty() {
            return None;
        }
        let tries = match counter.split_once('-') {
            Some((left, done)) => Tries { left: number(left)?, done: number(done)? },
            None => Tries { left: number(counter)?, done: 0 },
        };
        Some((name, tries))
    };
    match parse() {
        Some((name, tries)) => (name, Some(tries)),
        None => (stem, None),
    }
}

/// The BLS name of the architecture Catnip runs on.
#[must_use]
pub const fn native_architecture() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "aa64"
    } else if cfg!(target_arch = "x86") {
        "ia32"
    } else {
        "x64"
    }
}

/// Sort data for BLS entries and UKIs (DESIGN.md, Merging and order).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SortKey {
    pub sort_key: Option<String>,
    pub machine_id: Option<String>,
    pub version: Option<String>,
}

/// An entry waiting to be sorted with the others of its kind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub entry: Entry,
    pub sort: SortKey,
}

/// Why an entry file gave no entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Skip {
    /// For another architecture: not a problem, just not ours.
    Architecture(String),
    /// Neither `linux` nor `efi`.
    NothingToBoot,
}

/// Turns a parsed file into an entry. `file_name` is the file's own name
/// (`arch+3-0.conf`), `dir` the directory it was found in.
pub fn to_candidate(file_name: &str, bls: BlsEntry, volume: VolumeRef, dir: &EfiPath) -> Result<Candidate, Skip> {
    if let Some(arch) = &bls.architecture
        && !arch.eq_ignore_ascii_case(native_architecture())
    {
        return Err(Skip::Architecture(arch.clone()));
    }
    let stem = strip_suffix_ignore_case(file_name, ".conf").unwrap_or(file_name);
    let (id, tries) = split_counter(stem);
    let options = bls.options.join(" ");
    let kind = if let Some(linux) = &bls.linux {
        EntryKind::Linux {
            volume,
            kernel: EfiPath::from_bls(linux),
            initrds: bls.initrd.iter().map(|p| EfiPath::from_bls(p)).collect(),
            cmdline: options,
            legacy_initrd: false,
        }
    } else if let Some(efi) = &bls.efi {
        EntryKind::Efi { volume, path: EfiPath::from_bls(efi), args: (!options.is_empty()).then_some(options) }
    } else {
        return Err(Skip::NothingToBoot);
    };
    let title = bls.title.clone().unwrap_or_else(|| id.to_string());
    let mut entry = Entry::new(id, title, kind, Origin::Bls(dir.join(file_name)));
    entry.subtitle = bls.version.clone();
    entry.tries = tries;
    // `kernel-install` writes the os-release `IMAGE_ID` or `ID` as the sort key.
    entry.os_ids = bls.sort_key.iter().filter(|key| crate::entry::is_os_id(key)).cloned().collect();
    Ok(Candidate { entry, sort: SortKey { sort_key: bls.sort_key, machine_id: bls.machine_id, version: bls.version } })
}

/// `name` without `suffix`, compared ignoring ASCII case (`ARCH.CONF`).
#[must_use]
pub fn strip_suffix_ignore_case<'a>(name: &'a str, suffix: &str) -> Option<&'a str> {
    let split = name.len().checked_sub(suffix.len())?;
    (name.is_char_boundary(split) && name[split..].eq_ignore_ascii_case(suffix) && split > 0).then(|| &name[..split])
}

#[cfg(test)]
mod tests {
    use super::*;

    const ARCH: &str = "\
# Boot Loader Specification type#1 entry
title      Arch Linux
version    6.12.4-arch1-1
machine-id 6a9857a393724b7a981ebb5b8495b9ea
sort-key   arch
linux      /6a9857a393724b7a981ebb5b8495b9ea/6.12.4-arch1-1/linux
initrd     /6a9857a393724b7a981ebb5b8495b9ea/6.12.4-arch1-1/intel-ucode.img
initrd     /6a9857a393724b7a981ebb5b8495b9ea/6.12.4-arch1-1/initrd
options    root=PARTUUID=0a2b3c4d rw
options\tquiet splash
x-unknown  ignored
";

    #[test]
    fn parses_a_kernel_install_entry() {
        let (bls, problems) = parse(ARCH, "/loader/entries/a.conf");
        assert!(problems.is_empty());
        assert_eq!(bls.title.as_deref(), Some("Arch Linux"));
        assert_eq!(bls.initrd.len(), 2);
        assert_eq!(bls.options, ["root=PARTUUID=0a2b3c4d rw", "quiet splash"]);
        let dir = EfiPath::from_bls(DIR);
        let c = to_candidate("6a98-6.12.4-arch1-1+3-1.conf", bls, VolumeRef::Esp, &dir).unwrap();
        assert_eq!(c.entry.id.as_str(), "6a98-6.12.4-arch1-1");
        assert_eq!(c.entry.tries, Some(Tries { left: 3, done: 1 }));
        assert_eq!(c.entry.subtitle.as_deref(), Some("6.12.4-arch1-1"));
        assert_eq!(c.entry.origin, Origin::Bls(EfiPath::from_bls("/loader/entries/6a98-6.12.4-arch1-1+3-1.conf")));
        assert_eq!(c.sort.sort_key.as_deref(), Some("arch"));
        let EntryKind::Linux { kernel, initrds, cmdline, .. } = &c.entry.kind else { panic!() };
        assert_eq!(kernel.as_str(), r"\6a9857a393724b7a981ebb5b8495b9ea\6.12.4-arch1-1\linux");
        assert_eq!(initrds[0].file_name(), "intel-ucode.img");
        assert_eq!(cmdline, "root=PARTUUID=0a2b3c4d rw quiet splash");
    }

    #[test]
    fn efi_entries_and_fallback_titles() {
        let (bls, _) = parse("efi /EFI/Linux/arch.efi\noptions quiet", "x");
        let c = to_candidate("ARCH.CONF", bls, VolumeRef::Esp, &EfiPath::from_bls(DIR)).unwrap();
        assert_eq!(c.entry.id.as_str(), "ARCH");
        assert_eq!(c.entry.title, "ARCH");
        let EntryKind::Efi { args, .. } = &c.entry.kind else { panic!() };
        assert_eq!(args.as_deref(), Some("quiet"));
    }

    #[test]
    fn skips_other_architectures_and_empty_entries() {
        let dir = EfiPath::from_bls(DIR);
        let (bls, _) = parse("linux /vmlinuz\narchitecture riscv64", "x");
        assert_eq!(to_candidate("a.conf", bls, VolumeRef::Esp, &dir), Err(Skip::Architecture("riscv64".into())));
        let (bls, _) =
            parse(&alloc::format!("linux /vmlinuz\narchitecture {}", native_architecture().to_uppercase()), "x");
        assert!(to_candidate("a.conf", bls, VolumeRef::Esp, &dir).is_ok());
        let (bls, problems) = parse("title Nothing\nversion\n", "/loader/entries/n.conf");
        assert_eq!(to_candidate("n.conf", bls, VolumeRef::Esp, &dir), Err(Skip::NothingToBoot));
        assert_eq!(problems[0].to_string(), "/loader/entries/n.conf:2:1: `version` has no value");
    }

    #[test]
    fn boot_counters() {
        assert_eq!(split_counter("arch+3-0"), ("arch", Some(Tries { left: 3, done: 0 })));
        assert_eq!(split_counter("arch+0-3"), ("arch", Some(Tries { left: 0, done: 3 })));
        assert_eq!(split_counter("arch+2"), ("arch", Some(Tries { left: 2, done: 0 })));
        assert_eq!(split_counter("a+b+1-2"), ("a+b", Some(Tries { left: 1, done: 2 })));
        for plain in ["arch", "arch+", "arch+x-1", "arch+1-", "+1-0", "c++"] {
            assert_eq!(split_counter(plain), (plain, None), "{plain}");
        }
    }

    #[test]
    fn suffixes() {
        assert_eq!(strip_suffix_ignore_case("arch.conf", ".conf"), Some("arch"));
        assert_eq!(strip_suffix_ignore_case("ARCH.Conf", ".conf"), Some("ARCH"));
        assert_eq!(strip_suffix_ignore_case(".conf", ".conf"), None);
        assert_eq!(strip_suffix_ignore_case("arch.txt", ".conf"), None);
        assert_eq!(strip_suffix_ignore_case("é.conf", ".conf"), Some("é"));
        assert_eq!(strip_suffix_ignore_case("xé", ".conf"), None);
    }
}
