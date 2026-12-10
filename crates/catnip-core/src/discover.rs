//! Finding everything there is to boot (DESIGN.md, Boot entries and
//! discovery): manual entries from `catnip.toml`, BLS entries, Unified
//! Kernel Images, Windows, other EFI loaders, and the built-in tools; then
//! merging, hiding and ordering them, attaching the snapshots from
//! `snapshots.toml` to their entries, and choosing the default.
//!
//! All file access goes through [`Storage`], the file half of the design's
//! `Platform` trait, so the bootloader, `catnipctl check` and the tests here
//! all run the same discovery.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cmp::Ordering;
use core::fmt;

use log::info;

use crate::bls::{self, Candidate, Skip, SortKey};
use crate::config::{Config, DefaultEntry};
use crate::diag::Problem;
use crate::entry::{EfiPath, Entry, EntryKind, Origin, VolumeRef};
use crate::guid::Guid;
use crate::osrel::OsRelease;
use crate::snapshot::{self, Manifest};
use crate::{glob, pe, version};

/// Where Windows Boot Manager lives on its ESP.
pub const WINDOWS: &str = "/EFI/Microsoft/Boot/bootmgfw.efi";
/// Where Unified Kernel Images live.
pub const UKI_DIR: &str = "/EFI/Linux";
/// Section sizes read from a UKI: os-release and the command line are a
/// few hundred bytes, the kernel version a few dozen.
const MAX_OSREL: usize = 64 * 1024;
const MAX_UNAME: usize = 256;
const MAX_CMDLINE: usize = 64 * 1024;

/// What a volume is to Catnip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The volume Catnip was loaded from.
    Esp,
    /// An Extended Boot Loader partition: BLS entries and UKIs live here too.
    Xbootldr,
    Other,
}

/// A FAT volume the firmware can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolumeInfo<V> {
    pub handle: V,
    pub role: Role,
    /// The GPT partition's unique GUID.
    pub partuuid: Option<Guid>,
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
}

/// Read access to the volumes. Paths are absolute and use `\`.
pub trait Storage {
    type Volume: Copy + PartialEq + fmt::Debug;
    type Error: fmt::Display;

    /// Every readable volume, the ESP first.
    fn volumes(&self) -> Vec<VolumeInfo<Self::Volume>>;
    /// A whole file, refused before reading if over `max` bytes.
    fn read(&self, volume: Self::Volume, path: &EfiPath, max: usize) -> Result<Vec<u8>, Self::Error>;
    /// Up to `len` bytes from `offset`; fewer at the end of the file.
    fn read_at(&self, volume: Self::Volume, path: &EfiPath, offset: u64, len: usize) -> Result<Vec<u8>, Self::Error>;
    fn list_dir(&self, volume: Self::Volume, path: &EfiPath) -> Result<Vec<DirEntry>, Self::Error>;
    /// Whether `path` is a regular file.
    fn exists(&self, volume: Self::Volume, path: &EfiPath) -> bool;
}

/// The volume `volume` names, given a way to test for the file on each:
/// [`VolumeRef::Auto`] is the first one holding it.
pub fn find_volume<V: Copy>(volumes: &[VolumeInfo<V>], volume: &VolumeRef, has_file: impl Fn(V) -> bool) -> Option<V> {
    let found = match volume {
        VolumeRef::Esp => volumes.iter().find(|v| v.role == Role::Esp),
        VolumeRef::Auto => return volumes.iter().map(|v| v.handle).find(|&h| has_file(h)),
        VolumeRef::PartUuid(guid) => volumes.iter().find(|v| v.partuuid == Some(*guid)),
        VolumeRef::Label(label) => {
            volumes.iter().find(|v| v.label.as_deref().is_some_and(|l| l.trim_end().eq_ignore_ascii_case(label)))
        }
    };
    found.map(|v| v.handle)
}

/// What discovery needs besides the files.
#[derive(Debug, Clone, Copy)]
pub struct Context<'a> {
    pub config: &'a Config,
    /// The firmware can reboot into its setup screen.
    pub firmware_setup: bool,
    /// Catnip's own file on the ESP, never listed as a loader.
    pub own_path: Option<&'a EfiPath>,
}

/// The entries in menu order, and the problems met finding them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub entries: Vec<Entry>,
    pub problems: Vec<Problem>,
}

pub fn discover<S: Storage>(storage: &S, cx: &Context<'_>) -> Found {
    let volumes = storage.volumes();
    let mut problems = Vec::new();
    let discovery = &cx.config.discovery;
    let boot_volumes: Vec<&VolumeInfo<S::Volume>> =
        [Role::Esp, Role::Xbootldr].iter().filter_map(|role| volumes.iter().find(|v| v.role == *role)).collect();

    let manual = manual_entries(storage, &volumes, cx.config, &mut problems);
    let mut sorted = Vec::new();
    if discovery.bls {
        for volume in &boot_volumes {
            bls_entries(storage, volume, &mut sorted, &mut problems);
        }
    }
    if discovery.uki {
        for volume in &boot_volumes {
            uki_entries(storage, volume, &mut sorted, &mut problems);
        }
    }
    sorted.sort_by(compare);
    let mut auto = Vec::new();
    if discovery.windows {
        windows_entries(storage, &volumes, &mut auto);
    }
    if discovery.efi_apps {
        efi_app_entries(storage, &volumes, cx.own_path, &mut auto);
    }
    let mut tools = Vec::new();
    if cx.firmware_setup && discovery.firmware_setup {
        tools.push(tool("fw-setup", "Firmware setup", EntryKind::FirmwareSetup));
    }
    tools.push(tool("reboot", "Reboot", EntryKind::Reboot));
    tools.push(tool("shutdown", "Shut down", EntryKind::Shutdown));

    let mut entries = merge(manual, sorted.into_iter().map(|c| c.entry).chain(auto), tools, &discovery.hide);
    let esp = volumes.iter().find(|v| v.role == Role::Esp).map(|v| v.handle);
    if discovery.snapshots
        && let Some(esp) = esp
        && let Some(manifest) = manifest(storage, esp, &mut problems)
    {
        let explicit: Vec<(String, String)> =
            cx.config.entries.iter().filter_map(|m| Some((m.entry.id.to_string(), m.snapshots.clone()?))).collect();
        for (id, group) in &explicit {
            if !manifest.groups.iter().any(|g| g.id == *group)
                && let Some(m) = cx.config.entries.iter().find(|m| m.entry.id.as_str() == id)
            {
                let message = format!("entry \"{id}\": {} has no snapshot group \"{group}\"", snapshot::PATH);
                problems.push(Problem::warning(crate::config::FILE, Some(m.pos), message));
            }
        }
        let default = choose_default(&entries, &cx.config.boot.default, None).index;
        let store_missing = |path: &EfiPath| !storage.exists(esp, path);
        snapshot::attach(&mut entries, &manifest, &explicit, default, store_missing, &mut problems);
        for entry in entries.iter().filter(|e| !e.snapshots.is_empty()) {
            info!("{}: {} snapshots", entry.id, entry.snapshots.len());
        }
    }
    Found { entries, problems }
}

/// `snapshots.toml`, or its backup when it is broken or missing. `None`
/// when there is neither (no `catnipctl snapshots sync` yet), or when
/// neither can be used, which is a problem.
fn manifest<S: Storage>(storage: &S, esp: S::Volume, problems: &mut Vec<Problem>) -> Option<Manifest> {
    let mut failed = false;
    for path in [snapshot::PATH, snapshot::BACKUP] {
        let efi_path = EfiPath::from_bls(path);
        if !storage.exists(esp, &efi_path) {
            continue;
        }
        let text = match storage.read(esp, &efi_path, snapshot::MAX_SIZE) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                problems.push(Problem::error(path, None, format!("cannot be read: {e}")));
                failed = true;
                continue;
            }
        };
        match snapshot::parse(&text, path) {
            Ok(parsed) => {
                problems.extend(parsed.problems);
                if path == snapshot::BACKUP {
                    let why = if failed { "cannot be used" } else { "is missing" };
                    problems.push(Problem::warning(
                        path,
                        None,
                        format!("in use, since {} {why}; run `catnipctl snapshots sync`", snapshot::PATH),
                    ));
                }
                return Some(parsed.manifest);
            }
            Err(problem) => {
                problems.push(problem);
                failed = true;
            }
        }
    }
    None
}

/// A built-in action, its icon named after its id.
fn tool(id: &str, title: &str, kind: EntryKind) -> Entry {
    let mut entry = Entry::new(id, title, kind, Origin::Builtin);
    entry.icon = Some(id.into());
    entry
}

/// The `[[entry]]` tables, with each `PARTUUID` of the ESP itself turned
/// into `esp`, and a warning for each file that is not there.
fn manual_entries<S: Storage>(
    storage: &S,
    volumes: &[VolumeInfo<S::Volume>],
    config: &Config,
    problems: &mut Vec<Problem>,
) -> Vec<Entry> {
    let esp_uuid = volumes.iter().find(|v| v.role == Role::Esp).and_then(|v| v.partuuid);
    let mut out = Vec::new();
    for manual in &config.entries {
        let mut entry = manual.entry.clone();
        if let EntryKind::Linux { volume, .. } | EntryKind::Uki { volume, .. } | EntryKind::Efi { volume, .. } =
            &mut entry.kind
            && let VolumeRef::PartUuid(guid) = volume
            && Some(*guid) == esp_uuid
        {
            *volume = VolumeRef::Esp;
        }
        if let Some((volume, path)) = entry.target() {
            let mut files = alloc::vec![path];
            if let EntryKind::Linux { initrds, .. } = &entry.kind {
                files.extend(initrds);
            }
            let found = find_volume(volumes, volume, |h| storage.exists(h, path));
            let missing = match (found, volume) {
                (Some(h), _) => files
                    .into_iter()
                    .filter(|p| !storage.exists(h, p))
                    .map(|p| format!("{p} is not on {}", volume_name(volume)))
                    .collect(),
                (None, VolumeRef::Auto) => alloc::vec![format!("{path} is on no volume")],
                (None, _) => alloc::vec![format!("there is no volume {volume}")],
            };
            for why in missing {
                let message = format!("entry \"{}\": {why}", entry.id);
                problems.push(Problem::warning(crate::config::FILE, Some(manual.pos), message));
            }
        }
        out.push(entry);
    }
    out
}

fn volume_name(volume: &VolumeRef) -> String {
    match volume {
        VolumeRef::Esp => "the ESP".into(),
        VolumeRef::Auto => "the volume holding the rest".into(),
        other => other.to_string(),
    }
}

/// How entries found on `volume` refer to it.
fn volume_ref<V>(volume: &VolumeInfo<V>) -> VolumeRef {
    match (volume.role, volume.partuuid) {
        (Role::Esp, _) => VolumeRef::Esp,
        (_, Some(guid)) => VolumeRef::PartUuid(guid),
        (_, None) => VolumeRef::Auto,
    }
}

/// How a file is named in problems: `/loader/entries/a.conf`, prefixed
/// with the volume when it is not the ESP.
fn shown<V>(volume: &VolumeInfo<V>, path: &EfiPath) -> String {
    let path = path.as_str().replace('\\', "/");
    match volume.role {
        Role::Esp => path,
        Role::Xbootldr => format!("XBOOTLDR:{path}"),
        Role::Other => format!("{}:{path}", volume_ref(volume)),
    }
}

/// Files in `dir` whose names end in `suffix`, sorted, hidden files skipped.
fn files_in<S: Storage>(storage: &S, volume: S::Volume, dir: &EfiPath, suffix: &str) -> Vec<String> {
    let Ok(list) = storage.list_dir(volume, dir) else { return Vec::new() };
    let mut names: Vec<String> = list
        .into_iter()
        .filter(|e| !e.is_dir && !e.name.starts_with('.') && bls::strip_suffix_ignore_case(&e.name, suffix).is_some())
        .map(|e| e.name)
        .collect();
    names.sort();
    names
}

fn bls_entries<S: Storage>(
    storage: &S,
    volume: &VolumeInfo<S::Volume>,
    out: &mut Vec<Candidate>,
    problems: &mut Vec<Problem>,
) {
    let dir = EfiPath::from_bls(bls::DIR);
    for name in files_in(storage, volume.handle, &dir, ".conf") {
        let path = dir.join(&name);
        let file = shown(volume, &path);
        let text = match storage.read(volume.handle, &path, bls::MAX_SIZE) {
            Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
            Err(e) => {
                problems.push(Problem::warning(&file, None, format!("cannot be read: {e}")));
                continue;
            }
        };
        let (entry, found) = bls::parse(&text, &file);
        problems.extend(found);
        match bls::to_candidate(&name, entry, volume_ref(volume), &dir) {
            Ok(candidate) => out.push(candidate),
            Err(Skip::Architecture(arch)) => info!("{file}: for {arch}; skipped"),
            Err(Skip::NothingToBoot) => {
                problems.push(Problem::warning(&file, None, "has no `linux` or `efi` line; skipped"))
            }
        }
    }
}

fn uki_entries<S: Storage>(
    storage: &S,
    volume: &VolumeInfo<S::Volume>,
    out: &mut Vec<Candidate>,
    problems: &mut Vec<Problem>,
) {
    let dir = EfiPath::from_bls(UKI_DIR);
    for name in files_in(storage, volume.handle, &dir, ".efi") {
        let path = dir.join(&name);
        match uki(storage, volume, &path, &name) {
            Ok(Some(candidate)) => out.push(candidate),
            Ok(None) => {}
            Err(why) => problems.push(Problem::warning(&shown(volume, &path), None, format!("{why}; skipped"))),
        }
    }
}

/// Labels a UKI from its `.osrel`, `.uname` and `.cmdline` sections.
/// `Ok(None)` for one built for another architecture.
fn uki<S: Storage>(
    storage: &S,
    volume: &VolumeInfo<S::Volume>,
    path: &EfiPath,
    name: &str,
) -> Result<Option<Candidate>, String> {
    let header =
        storage.read_at(volume.handle, path, 0, pe::HEADER_SIZE).map_err(|e| format!("cannot be read: {e}"))?;
    let image = pe::parse(&header).map_err(|e| e.to_string())?;
    if image.machine != pe::native_machine() {
        info!("{}: for machine {:#06x}; skipped", shown(volume, path), image.machine);
        return Ok(None);
    }
    if image.section(".linux").is_none() {
        return Err("has no .linux section, so it is not a Unified Kernel Image".into());
    }
    let section = |name: &str, max: usize| -> Option<String> {
        let section = image.section(name)?;
        let len = usize::try_from(section.size).ok()?.min(max);
        let bytes = storage.read_at(volume.handle, path, u64::from(section.offset), len).ok()?;
        let text = String::from_utf8_lossy(&bytes);
        Some(text.trim_end_matches('\0').trim().to_string()).filter(|s| !s.is_empty())
    };
    let osrel = section(".osrel", MAX_OSREL).map(|text| OsRelease::parse(&text)).unwrap_or_default();
    let uname = section(".uname", MAX_UNAME);
    let embedded_cmdline = section(".cmdline", MAX_CMDLINE);

    let stem = bls::strip_suffix_ignore_case(name, ".efi").unwrap_or(name);
    let (stem, tries) = bls::split_counter(stem);
    let version =
        uname.clone().or_else(|| osrel.get("IMAGE_VERSION").or_else(|| osrel.get("VERSION_ID")).map(String::from));
    let title = osrel.title().unwrap_or(stem).to_string();
    let kind = EntryKind::Uki { volume: volume_ref(volume), path: path.clone(), cmdline: None, embedded_cmdline };
    let mut entry = Entry::new(format!("{stem}.efi"), title, kind, Origin::Uki);
    entry.subtitle = version.clone();
    entry.tries = tries;
    entry.os_ids = osrel.os_ids();
    let sort_key = osrel.get("IMAGE_ID").or_else(|| osrel.get("ID")).map(String::from);
    Ok(Some(Candidate { entry, sort: SortKey { sort_key, machine_id: None, version } }))
}

/// BLS entries and UKIs: those with a sort key first, by sort key, machine
/// id, then version (newest first); then the others by version (or id),
/// newest first; ties by title. Stable, so equal entries keep file order.
fn compare(a: &Candidate, b: &Candidate) -> Ordering {
    let newest_first = || {
        let va = a.sort.version.as_deref().unwrap_or(a.entry.id.as_str());
        let vb = b.sort.version.as_deref().unwrap_or(b.entry.id.as_str());
        version::compare(vb, va)
    };
    match (&a.sort.sort_key, &b.sort.sort_key) {
        (Some(ka), Some(kb)) => {
            ka.cmp(kb).then_with(|| a.sort.machine_id.cmp(&b.sort.machine_id)).then_with(newest_first)
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => newest_first(),
    }
    .then_with(|| a.entry.title.cmp(&b.entry.title))
}

fn windows_entries<S: Storage>(storage: &S, volumes: &[VolumeInfo<S::Volume>], out: &mut Vec<Entry>) {
    let path = EfiPath::from_bls(WINDOWS);
    for (count, volume) in volumes.iter().filter(|v| storage.exists(v.handle, &path)).enumerate() {
        let id =
            if count == 0 { "auto-windows".to_string() } else { format!("auto-windows-{}", suffix(volume, count)) };
        let kind = EntryKind::Efi { volume: volume_ref(volume), path: path.clone(), args: None };
        let mut entry = Entry::new(id, "Windows Boot Manager", kind, Origin::Auto);
        entry.os_ids = alloc::vec!["windows".into()];
        out.push(entry);
    }
}

/// Tells apart a second copy of the same loader on another volume.
fn suffix<V>(volume: &VolumeInfo<V>, count: usize) -> String {
    match volume.partuuid {
        Some(guid) => String::from_utf8_lossy(&guid.short()).into_owned(),
        None => format!("{}", count + 1),
    }
}

/// Directories under `/EFI` that hold no stand-alone loader worth listing.
const SKIP_DIRS: &[&str] = &["boot", "catnip", "linux", "microsoft"];
/// Shim's helpers: the MOK manager and the fallback that recreates boot entries.
const SKIP_FILES: &[&str] = &["mmx64.efi", "mmia32.efi", "mmaa64.efi", "fbx64.efi", "fbia32.efi", "fbaa64.efi"];
/// Pretty names for the directories distributions and tools install into.
const VENDORS: &[(&str, &str)] = &[
    ("arch", "Arch Linux"),
    ("centos", "CentOS"),
    ("debian", "Debian"),
    ("fedora", "Fedora"),
    ("gentoo", "Gentoo"),
    ("grub", "GRUB"),
    ("limine", "Limine"),
    ("manjaro", "Manjaro"),
    ("memtest86", "MemTest86"),
    ("nixos", "NixOS"),
    ("opensuse", "openSUSE"),
    ("pop", "Pop!_OS"),
    ("redhat", "Red Hat"),
    ("refind", "rEFInd"),
    ("systemd", "systemd-boot"),
    ("ubuntu", "Ubuntu"),
];

/// `/EFI/<dir>/<file>.efi` on every volume: other distributions' loaders,
/// other boot managers, tools such as memtest or the EFI shell.
fn efi_app_entries<S: Storage>(
    storage: &S,
    volumes: &[VolumeInfo<S::Volume>],
    own: Option<&EfiPath>,
    out: &mut Vec<Entry>,
) {
    let root = EfiPath::from_bls("/EFI");
    for volume in volumes {
        let Ok(mut dirs) = storage.list_dir(volume.handle, &root) else { continue };
        dirs.sort_by(|a, b| a.name.cmp(&b.name));
        for dir in dirs.iter().filter(|d| d.is_dir && !d.name.starts_with('.')) {
            if SKIP_DIRS.iter().any(|skip| skip.eq_ignore_ascii_case(&dir.name)) {
                continue;
            }
            let dir_path = root.join(&dir.name);
            let mut files = files_in(storage, volume.handle, &dir_path, ".efi");
            files.retain(|f| {
                !SKIP_FILES.iter().any(|skip| skip.eq_ignore_ascii_case(f))
                    && !f.to_ascii_lowercase().starts_with("fallback")
            });
            // Shim chainloads GRUB: list only the shim.
            if files.iter().any(|f| f.to_ascii_lowercase().starts_with("shim")) {
                files.retain(|f| !f.to_ascii_lowercase().starts_with("grub"));
            }
            if let Some(own) = own.filter(|_| volume.role == Role::Esp) {
                files.retain(|f| !dir_path.join(f).same_file(own));
            }
            let vendor = VENDORS.iter().find(|(d, _)| d.eq_ignore_ascii_case(&dir.name)).map(|(_, name)| *name);
            for file in &files {
                let title = match vendor {
                    Some(vendor) if files.len() == 1 => vendor.to_string(),
                    _ => format!("{} ({file})", vendor.unwrap_or(&dir.name)),
                };
                let stem = bls::strip_suffix_ignore_case(file, ".efi").unwrap_or(file);
                let base = format!("auto-efi-{}", slug(&format!("{}-{stem}", dir.name)));
                let id = if out.iter().any(|e: &Entry| e.id.as_str() == base) {
                    format!("{base}-{}", suffix(volume, 1))
                } else {
                    base
                };
                let kind = EntryKind::Efi { volume: volume_ref(volume), path: dir_path.join(file), args: None };
                let mut entry = Entry::new(id, title, kind, Origin::Auto);
                // A distribution's loader: its directory is its os-release ID.
                let dir_id = slug(&dir.name);
                if vendor.is_some() && crate::entry::is_os_id(&dir_id) {
                    entry.os_ids.push(dir_id);
                }
                if stem.to_ascii_lowercase().starts_with("shell") {
                    entry.icon = Some("shell".into());
                }
                out.push(entry);
            }
        }
    }
}

/// `Ubuntu-shimx64` → `ubuntu-shimx64`: lower-case letters, digits, `_`,
/// and single dashes.
fn slug(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars().map(|c| c.to_ascii_lowercase()) {
        if c.is_ascii_alphanumeric() || c == '_' {
            out.push(c);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    out.trim_end_matches('-').to_string()
}

/// Manual entries first; then the discovered ones, skipping any whose id is
/// taken or that boots the same thing as a manual entry; entries out of
/// boot tries after all others; then the tools. Hidden entries (and the
/// sub-entries of hidden ones) go last of all: they are removed.
fn merge(
    manual: Vec<Entry>,
    discovered: impl Iterator<Item = Entry>,
    tools: Vec<Entry>,
    hide: &[String],
) -> Vec<Entry> {
    let mut entries = manual;
    let manual_count = entries.len();
    let mut bad = Vec::new();
    for entry in discovered {
        if let Some(taken) = entries.iter().chain(&bad).find(|e| e.id == entry.id) {
            info!("{} ({}) skipped: its id is taken by {:?}", entry.id, entry.title, taken.origin);
            continue;
        }
        if let Some(manual) = entries[..manual_count].iter().find(|m| m.same_target(&entry)) {
            info!("{} skipped: entry {} boots the same file", entry.id, manual.id);
            continue;
        }
        if entry.is_bad() { bad.push(entry) } else { entries.push(entry) }
    }
    entries.extend(bad);
    entries.extend(tools);
    let hidden = |e: &Entry| hide.iter().any(|glob| glob::matches(glob, e.id.as_str()));
    let hidden_ids: Vec<String> = entries.iter().filter(|e| hidden(e)).map(|e| e.id.to_string()).collect();
    entries.retain(|e| {
        let gone =
            hidden_ids.iter().any(|id| id == e.id.as_str() || e.parent.as_ref().is_some_and(|p| p.as_str() == id));
        if gone {
            info!("{} hidden by discovery.hide", e.id);
        }
        !gone
    });
    entries
}

/// The default entry and, if `boot.default` named nothing usable, why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub index: Option<usize>,
    pub warning: Option<String>,
}

/// Picks the default (DESIGN.md, Default entry resolution): `boot.default`,
/// where `@saved` is `saved` (the last booted entry, M7), falling back to
/// the first entry that is neither a tool nor out of boot tries.
#[must_use]
pub fn choose_default(entries: &[Entry], default: &DefaultEntry, saved: Option<&str>) -> Chosen {
    let first = || {
        entries.iter().position(|e| !e.is_tool() && !e.is_bad()).or_else(|| entries.iter().position(|e| !e.is_tool()))
    };
    let found = |index| Chosen { index: Some(index), warning: None };
    match default {
        DefaultEntry::First => Chosen { index: first(), warning: None },
        DefaultEntry::Saved => match saved.and_then(|id| entries.iter().position(|e| e.id.as_str() == id)) {
            Some(index) => found(index),
            None => Chosen { index: first(), warning: None },
        },
        DefaultEntry::Pattern(pattern) => {
            let matching: Vec<usize> = entries
                .iter()
                .enumerate()
                .filter(|(_, e)| glob::matches(pattern, e.id.as_str()))
                .map(|(i, _)| i)
                .collect();
            if let Some(&index) = matching.iter().find(|&&i| !entries[i].is_bad()) {
                return found(index);
            }
            let why =
                if matching.is_empty() { "no entry matches" } else { "every entry matching it is out of boot tries:" };
            Chosen {
                index: first(),
                warning: Some(format!("boot.default: {why} \"{pattern}\"; using the first entry")),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::config;
    use crate::entry::Tries;
    use alloc::vec;

    type Files = Vec<(String, Vec<u8>)>;

    /// Volumes held in memory: each a list of files by path.
    #[derive(Default)]
    pub(crate) struct MemStorage {
        pub volumes: Vec<(VolumeInfo<usize>, Files)>,
    }

    impl MemStorage {
        pub(crate) fn volume(mut self, role: Role, partuuid: Option<&str>, files: &[(&str, &[u8])]) -> Self {
            let handle = self.volumes.len();
            let info = VolumeInfo { handle, role, partuuid: partuuid.and_then(Guid::parse), label: None };
            let files =
                files.iter().map(|(p, d)| (EfiPath::from_bls(p).as_str().to_ascii_lowercase(), d.to_vec())).collect();
            self.volumes.push((info, files));
            self
        }

        fn file(&self, volume: usize, path: &EfiPath) -> Option<&Vec<u8>> {
            let path = path.as_str().to_ascii_lowercase();
            self.volumes[volume].1.iter().find(|(p, _)| *p == path).map(|(_, d)| d)
        }
    }

    impl Storage for MemStorage {
        type Volume = usize;
        type Error = &'static str;

        fn volumes(&self) -> Vec<VolumeInfo<usize>> {
            self.volumes.iter().map(|(v, _)| v.clone()).collect()
        }

        fn read(&self, volume: usize, path: &EfiPath, max: usize) -> Result<Vec<u8>, &'static str> {
            let data = self.file(volume, path).ok_or("not found")?;
            if data.len() > max { Err("too large") } else { Ok(data.clone()) }
        }

        fn read_at(&self, volume: usize, path: &EfiPath, offset: u64, len: usize) -> Result<Vec<u8>, &'static str> {
            let data = self.file(volume, path).ok_or("not found")?;
            let start = (offset as usize).min(data.len());
            Ok(data[start..(start + len).min(data.len())].to_vec())
        }

        fn list_dir(&self, volume: usize, path: &EfiPath) -> Result<Vec<DirEntry>, &'static str> {
            let prefix = format!("{}\\", path.as_str().to_ascii_lowercase());
            let mut out: Vec<DirEntry> = Vec::new();
            for (file, _) in &self.volumes[volume].1 {
                let Some(rest) = file.strip_prefix(&prefix) else { continue };
                let (name, is_dir) = match rest.split_once('\\') {
                    Some((dir, _)) => (dir, true),
                    None => (rest, false),
                };
                if !out.iter().any(|e| e.name == name) {
                    out.push(DirEntry { name: name.into(), is_dir });
                }
            }
            if out.is_empty() { Err("not found") } else { Ok(out) }
        }

        fn exists(&self, volume: usize, path: &EfiPath) -> bool {
            self.file(volume, path).is_some()
        }
    }

    const ESP_UUID: &str = "ca7c0de0-0000-4000-8000-000000000e5b";
    const XBL_UUID: &str = "ca7c0de0-0000-4000-8000-00000000b001";
    const OTHER_UUID: &str = "0badd15c-0000-4000-8000-000000000002";

    fn ids(found: &Found) -> Vec<&str> {
        found.entries.iter().map(|e| e.id.as_str()).collect()
    }

    fn run(storage: &MemStorage, config_text: &str) -> Found {
        let loaded = config::load(config_text);
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let own = EfiPath::from_bls("/EFI/BOOT/BOOTX64.EFI");
        discover(storage, &Context { config: &loaded.config, firmware_setup: true, own_path: Some(&own) })
    }

    fn uki_file(osrel: &str, uname: &str) -> Vec<u8> {
        pe::tests::image(
            pe::native_machine(),
            &[(".osrel", osrel.as_bytes()), (".uname", uname.as_bytes()), (".cmdline", b"quiet\0"), (".linux", b"MZ")],
        )
    }

    #[test]
    fn finds_everything_in_order() {
        let uki = uki_file("NAME=Fedora\nID=fedora\nVERSION_ID=41\n", "6.11.0-1.fc41.x86_64\n");
        let storage = MemStorage::default()
            .volume(
                Role::Esp,
                Some(ESP_UUID),
                &[
                    ("/vmlinuz-linux", b"k"),
                    ("/initramfs-linux.img", b"i"),
                    ("/loader/entries/arch-6.12.9.conf", b"title Arch Linux\nversion 6.12.9\nlinux /vmlinuz-6.12.9\n"),
                    (
                        "/loader/entries/arch-6.12.10.conf",
                        b"title Arch Linux\nversion 6.12.10\nlinux /vmlinuz-6.12.10\n",
                    ),
                    ("/loader/entries/broken+0-3.conf", b"title Broken\nlinux /vmlinuz-x\n"),
                    ("/loader/entries/notes.txt", b"not an entry"),
                    ("/loader/entries/empty.conf", b"title Nothing\n"),
                    ("/EFI/Linux/fedora.efi", &uki),
                    ("/EFI/Linux/readme.efi", b"not a PE file"),
                    ("/EFI/Microsoft/Boot/bootmgfw.efi", b"w"),
                    ("/EFI/ubuntu/shimx64.efi", b"s"),
                    ("/EFI/ubuntu/grubx64.efi", b"g"),
                    ("/EFI/ubuntu/mmx64.efi", b"m"),
                    ("/EFI/tools/shellx64.efi", b"sh"),
                    ("/EFI/BOOT/BOOTX64.EFI", b"catnip"),
                    ("/EFI/catnip/catnipx64.efi", b"catnip"),
                ],
            )
            .volume(Role::Xbootldr, Some(XBL_UUID), &[("/loader/entries/xbl.conf", b"sort-key zzz\nlinux /k\n")])
            .volume(
                Role::Other,
                Some(OTHER_UUID),
                &[("/EFI/Microsoft/Boot/bootmgfw.efi", b"w2"), ("/EFI/ubuntu/shimx64.efi", b"s")],
            );
        let config = r#"
[discovery]
hide = ["auto-efi-*shell*"]
[[entry]]
id = "arch"
kernel = "/vmlinuz-linux"
initrd = "/initramfs-linux.img"
options = "root=x"
"#;
        let found = run(&storage, config);
        assert_eq!(
            ids(&found),
            [
                "arch",
                "fedora.efi",
                "xbl",
                "arch-6.12.10",
                "arch-6.12.9",
                "auto-windows",
                "auto-windows-0badd15c",
                "auto-efi-ubuntu-shimx64",
                "auto-efi-ubuntu-shimx64-0badd15c",
                "broken",
                "fw-setup",
                "reboot",
                "shutdown",
            ]
        );
        let problems: Vec<String> = found.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            problems,
            [
                "/loader/entries/empty.conf: has no `linux` or `efi` line; skipped",
                "/EFI/Linux/readme.efi: not a PE image; skipped"
            ]
        );
        let get = |id: &str| found.entries.iter().find(|e| e.id.as_str() == id).unwrap();
        let fedora = get("fedora.efi");
        assert_eq!(fedora.title, "Fedora");
        assert_eq!(fedora.subtitle.as_deref(), Some("6.11.0-1.fc41.x86_64"));
        let EntryKind::Uki { embedded_cmdline, volume, .. } = &fedora.kind else { panic!() };
        assert_eq!(embedded_cmdline.as_deref(), Some("quiet"));
        assert_eq!(volume, &VolumeRef::Esp);
        let EntryKind::Linux { volume, .. } = &get("xbl").kind else { panic!() };
        assert_eq!(volume, &VolumeRef::PartUuid(Guid::parse(XBL_UUID).unwrap()));
        assert_eq!(get("auto-efi-ubuntu-shimx64").title, "Ubuntu");
        assert_eq!(get("broken").tries, Some(Tries { left: 0, done: 3 }));
        // What icons are looked up by.
        assert_eq!(fedora.os_ids, ["fedora"]);
        assert_eq!(get("xbl").os_ids, ["zzz"]);
        assert!(get("arch-6.12.9").os_ids.is_empty());
        assert_eq!(get("auto-windows").os_ids, ["windows"]);
        assert_eq!(get("auto-efi-ubuntu-shimx64").os_ids, ["ubuntu"]);
        assert_eq!(get("reboot").icon.as_deref(), Some("reboot"));
        assert_eq!(get("fw-setup").icon.as_deref(), Some("fw-setup"));
        let shown = run(&storage, "");
        let shell = shown.entries.iter().find(|e| e.id.as_str() == "auto-efi-tools-shellx64").unwrap();
        assert_eq!(shell.icon.as_deref(), Some("shell"));
        assert!(shell.os_ids.is_empty(), "`tools` is no operating system");
    }

    #[test]
    fn manual_entries_win_and_missing_files_are_reported() {
        let storage = MemStorage::default().volume(
            Role::Esp,
            Some(ESP_UUID),
            &[
                ("/loader/entries/arch.conf", b"linux /vmlinuz-linux\ninitrd /initramfs-linux.img\n"),
                ("/loader/entries/fallback.conf", b"linux /vmlinuz-linux\ninitrd /initramfs-linux-fallback.img\n"),
                ("/loader/entries/mine.conf", b"linux /other\n"),
                ("/vmlinuz-linux", b"k"),
                ("/initramfs-linux.img", b"i"),
                ("/EFI/Microsoft/Boot/bootmgfw.efi", b"w"),
            ],
        );
        let config = format!(
            r#"
[discovery]
firmware_setup = false
[[entry]]
id = "mine"
kernel = "/VMLINUZ-LINUX"
initrd = ["/initramfs-linux.img"]
volume = "PARTUUID={ESP_UUID}"
[[entry]]
id = "win"
efi = "/EFI/Microsoft/Boot/bootmgfw.efi"
volume = "auto"
[[entry]]
id = "gone"
kernel = "/nope"
initrd = "/nope.img"
"#
        );
        let found = run(&storage, &config);
        assert_eq!(ids(&found), ["mine", "win", "gone", "fallback", "reboot", "shutdown"]);
        assert_eq!(found.entries[0].target().unwrap().0, &VolumeRef::Esp);
        let problems: Vec<String> = found.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            problems,
            [
                "catnip.toml:13:1: entry \"gone\": \\nope is not on the ESP",
                "catnip.toml:13:1: entry \"gone\": \\nope.img is not on the ESP",
            ]
        );
    }

    #[test]
    fn snapshots_attach_from_the_manifest_or_its_backup() {
        let manifest = br#"version = 1
[[group]]
id = "root"
[[snapshot]]
group = "root"
number = 7
title = "before the update"
date = "2026-12-08T21:14:00Z"
kernel = "/EFI/catnip/store/k-vmlinuz"
initrd = "/EFI/catnip/store/i-initramfs.img"
options = "root=x rootflags=subvol=/@snapshots/7/snapshot"
[[snapshot]]
group = "root"
number = 6
kernel = "/EFI/catnip/store/gone-vmlinuz"
"#;
        let config = "[[entry]]\nid = \"arch\"\nkernel = \"/vmlinuz-linux\"\n";
        let base: Vec<(&str, &[u8])> = vec![
            ("/vmlinuz-linux", b"k"),
            ("/EFI/catnip/store/k-vmlinuz", b"k"),
            ("/EFI/catnip/store/i-initramfs.img", b"i"),
        ];
        let with = |extra: &[(&'static str, &'static [u8])]| {
            let mut files = base.clone();
            files.extend_from_slice(extra);
            MemStorage::default().volume(Role::Esp, Some(ESP_UUID), &files)
        };

        let found = run(&with(&[("/EFI/catnip/snapshots.toml", manifest)]), config);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        let arch = &found.entries[0];
        let numbers: Vec<u64> = arch.snapshots.iter().map(|s| s.number).collect();
        assert_eq!(numbers, [7, 6]);
        assert!(arch.snapshots[0].bootable());
        assert!(arch.snapshots[1].unavailable.as_deref().is_some_and(|w| w.contains("gone-vmlinuz is missing")));

        // Broken: the backup steps in, with a warning.
        let found = run(
            &with(&[("/EFI/catnip/snapshots.toml", b"version = "), ("/EFI/catnip/snapshots.toml.bak", manifest)]),
            config,
        );
        let problems: Vec<String> = found.problems.iter().map(ToString::to_string).collect();
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[0].starts_with("/EFI/catnip/snapshots.toml:1:"), "{problems:?}");
        assert!(problems[1].contains("snapshots.toml.bak: in use, since /EFI/catnip/snapshots.toml cannot be used"));
        assert_eq!(found.entries[0].snapshots.len(), 2);

        // `discovery.snapshots = false`, or no manifest at all: nothing, quietly.
        let found = run(
            &with(&[("/EFI/catnip/snapshots.toml", manifest)]),
            &format!("[discovery]\nsnapshots = false\n{config}"),
        );
        assert!(found.entries[0].snapshots.is_empty());
        let found = run(&with(&[]), &format!("{config}snapshots = \"root\"\n"));
        assert!(found.problems.is_empty() && found.entries[0].snapshots.is_empty());

        // A group named in catnip.toml that the manifest lacks.
        let found = run(&with(&[("/EFI/catnip/snapshots.toml", manifest)]), &format!("{config}snapshots = \"home\"\n"));
        let problems: Vec<String> = found.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            problems,
            ["catnip.toml:1:1: entry \"arch\": /EFI/catnip/snapshots.toml has no snapshot group \"home\""]
        );
    }

    #[test]
    fn hiding_takes_sub_entries_along() {
        let storage = MemStorage::default().volume(Role::Esp, None, &[("/k", b"k")]);
        let config = "[discovery]\nhide = [\"base\", \"reb*\"]\n[[entry]]\nid = \"base\"\nkernel = \"/k\"\n[[entry]]\nid = \"sub\"\nparent = \"base\"\n[[entry]]\nid = \"keep\"\nkernel = \"/k\"\noptions = \"x\"";
        assert_eq!(ids(&run(&storage, config)), ["keep", "fw-setup", "shutdown"]);
    }

    #[test]
    fn duplicate_ids_across_volumes_keep_the_first() {
        let entry: &[u8] = b"linux /k\n";
        let storage = MemStorage::default().volume(Role::Esp, None, &[("/loader/entries/arch.conf", entry)]).volume(
            Role::Xbootldr,
            None,
            &[("/loader/entries/arch.conf", entry)],
        );
        let found = run(&storage, "[discovery]\nfirmware_setup = false\nefi_apps = false");
        assert_eq!(ids(&found), ["arch", "reboot", "shutdown"]);
        let EntryKind::Linux { volume, .. } = &found.entries[0].kind else { panic!() };
        assert_eq!(volume, &VolumeRef::Esp);
    }

    #[test]
    fn discovery_switches() {
        let storage = MemStorage::default().volume(
            Role::Esp,
            None,
            &[
                ("/loader/entries/a.conf", b"linux /k\n"),
                ("/EFI/Microsoft/Boot/bootmgfw.efi", b"w"),
                ("/EFI/x/y.efi", b"y"),
            ],
        );
        let all = run(&storage, "");
        assert_eq!(ids(&all), ["a", "auto-windows", "auto-efi-x-y", "fw-setup", "reboot", "shutdown"]);
        let none = run(&storage, "[discovery]\nbls = false\nwindows = false\nefi_apps = false\nfirmware_setup = false");
        assert_eq!(ids(&none), ["reboot", "shutdown"]);
    }

    #[test]
    fn version_sort() {
        let storage = MemStorage::default().volume(
            Role::Esp,
            None,
            &[
                ("/loader/entries/a.conf", b"version 6.9\nlinux /k\n"),
                ("/loader/entries/b.conf", b"version 6.13~rc1\nlinux /k\n"),
                ("/loader/entries/c.conf", b"version 6.12\nlinux /k\n"),
                ("/loader/entries/d.conf", b"sort-key arch\nversion 1\nlinux /k\n"),
                ("/loader/entries/e.conf", b"sort-key arch\nversion 2\nlinux /k\n"),
                ("/loader/entries/f.conf", b"sort-key aaa\nlinux /k\n"),
                ("/loader/entries/g-1.10.conf", b"linux /k\n"),
                ("/loader/entries/g-1.9.conf", b"linux /k\n"),
            ],
        );
        let found = run(&storage, "[discovery]\nfirmware_setup = false");
        assert_eq!(ids(&found)[..8], ["f", "e", "d", "b", "c", "a", "g-1.10", "g-1.9"]);
    }

    #[test]
    fn uki_for_another_machine_is_skipped_and_counters_are_stripped() {
        let other = pe::tests::image(
            if pe::native_machine() == pe::MACHINE_X64 { pe::MACHINE_AA64 } else { pe::MACHINE_X64 },
            &[(".linux", b"x")],
        );
        let no_linux = pe::tests::image(pe::native_machine(), &[(".osrel", b"ID=x")]);
        let plain = pe::tests::image(pe::native_machine(), &[(".linux", b"x")]);
        let storage = MemStorage::default().volume(
            Role::Esp,
            None,
            &[
                ("/EFI/Linux/other.efi", &other),
                ("/EFI/Linux/stub.efi", &no_linux),
                ("/EFI/Linux/plain+1-2.EFI", &plain),
            ],
        );
        let found = run(&storage, "[discovery]\nfirmware_setup = false");
        assert_eq!(ids(&found), ["plain.efi", "reboot", "shutdown"]);
        assert_eq!(found.entries[0].title, "plain");
        assert_eq!(found.entries[0].tries, Some(Tries { left: 1, done: 2 }));
        assert_eq!(found.problems.len(), 1);
        assert!(found.problems[0].message.contains("no .linux section"));
    }

    fn entry(id: &str, bad: bool, tool: bool) -> Entry {
        let kind = if tool {
            EntryKind::Reboot
        } else {
            EntryKind::Efi { volume: VolumeRef::Esp, path: EfiPath::from_bls("/x"), args: None }
        };
        let mut e = Entry::new(id, id, kind, Origin::Config);
        if bad {
            e.tries = Some(Tries { left: 0, done: 3 });
        }
        e
    }

    #[test]
    fn default_resolution() {
        let entries = [
            entry("bad", true, false),
            entry("arch-lts", false, false),
            entry("arch", false, false),
            entry("reboot", false, true),
        ];
        let pick = |default: DefaultEntry, saved: Option<&str>| choose_default(&entries, &default, saved);
        assert_eq!(pick(DefaultEntry::First, None).index, Some(1));
        assert_eq!(pick(DefaultEntry::Saved, Some("arch")).index, Some(2));
        assert_eq!(pick(DefaultEntry::Saved, Some("gone")).index, Some(1));
        assert_eq!(pick(DefaultEntry::Saved, None), Chosen { index: Some(1), warning: None });
        assert_eq!(pick(DefaultEntry::Pattern("arch".into()), None).index, Some(2));
        assert_eq!(pick(DefaultEntry::Pattern("arch*".into()), None).index, Some(1));
        assert_eq!(pick(DefaultEntry::Pattern("reboot".into()), None).index, Some(3));
        let missing = pick(DefaultEntry::Pattern("windows".into()), None);
        assert_eq!(missing.index, Some(1));
        assert_eq!(
            missing.warning.as_deref(),
            Some("boot.default: no entry matches \"windows\"; using the first entry")
        );
        let bad = pick(DefaultEntry::Pattern("bad".into()), None);
        assert_eq!(bad.index, Some(1));
        assert!(bad.warning.unwrap().contains("out of boot tries"));
        // Only bad entries: better one of them than nothing.
        assert_eq!(choose_default(&[entry("bad", true, false)], &DefaultEntry::First, None).index, Some(0));
        assert_eq!(choose_default(&[entry("reboot", false, true)], &DefaultEntry::First, None).index, None);
    }

    #[test]
    fn finding_volumes() {
        let mut volumes = vec![
            VolumeInfo {
                handle: 0,
                role: Role::Esp,
                partuuid: Guid::parse(ESP_UUID),
                label: Some("ESP        ".into()),
            },
            VolumeInfo { handle: 1, role: Role::Other, partuuid: Guid::parse(OTHER_UUID), label: Some("DATA".into()) },
        ];
        let guid = Guid::parse(OTHER_UUID).unwrap();
        assert_eq!(find_volume(&volumes, &VolumeRef::Esp, |_| false), Some(0));
        assert_eq!(find_volume(&volumes, &VolumeRef::PartUuid(guid), |_| false), Some(1));
        assert_eq!(find_volume(&volumes, &VolumeRef::Label("esp".into()), |_| false), Some(0));
        assert_eq!(find_volume(&volumes, &VolumeRef::Label("data".into()), |_| false), Some(1));
        assert_eq!(find_volume(&volumes, &VolumeRef::Auto, |h| h == 1), Some(1));
        assert_eq!(find_volume(&volumes, &VolumeRef::Auto, |_| false), None);
        volumes.remove(0);
        assert_eq!(find_volume(&volumes, &VolumeRef::Esp, |_| true), None);
    }

    #[test]
    fn slugs() {
        assert_eq!(slug("Ubuntu-shimx64"), "ubuntu-shimx64");
        assert_eq!(slug("memtest86+-memtest"), "memtest86-memtest");
        assert_eq!(slug("refind-refind_x64"), "refind-refind_x64");
        assert_eq!(slug("--a..b--"), "a-b");
    }
}
