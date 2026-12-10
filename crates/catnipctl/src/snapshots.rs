//! `catnipctl snapshots`: keeps `/EFI/catnip/snapshots.toml` and the kernel
//! store in step with the snapshots on disk (DESIGN.md, Snapshot support).
//!
//! - `sync` captures each parent entry's current kernel and initramfs,
//!   lists every group's snapshots, finds the kernel each was installed
//!   with, writes the manifest (the old one kept as `.bak`), and removes
//!   store files nothing needs any more.
//! - `capture` only does the first part: hooks run it before snapper takes
//!   a snapshot and before a kernel update, while the files in `/boot` still
//!   match the system the snapshot will hold.
//! - `list` prints the manifest; `gc` only collects the store.

pub mod provider;
pub mod store;
pub mod system;

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use catnip_core::config::{self, Config};
use catnip_core::discover::{self, Context, Role};
use catnip_core::entry::{EfiPath, Entry, EntryKind, VolumeRef};
use catnip_core::snapshot::{self, Manifest, Snapshot};

use crate::settings::{self, Settings};
use crate::volumes::{self, HostStorage};
use provider::When;
use store::{Capture, Store};

pub const USAGE: &str = "\
usage: catnipctl snapshots sync|capture|list|gc [--esp DIR] [--xbootldr DIR]
                                               [--settings FILE] [--quiet]

  sync     capture the current kernels, list the snapshots, write
           /EFI/catnip/snapshots.toml and the kernel store, remove what
           nothing needs any more
  capture  copy each parent entry's current kernel and initramfs into the
           store (run before a snapshot is taken or a kernel is updated)
  list     print the snapshots in the manifest, as the menu will show them
  gc       remove store files that neither the manifest nor a current
           kernel needs

  --esp DIR        the ESP's mount point (default: found among /efi, /boot,
                   /boot/efi)
  --xbootldr DIR   the Extended Boot Loader partition's mount point
  --settings FILE  catnipctl's settings (default: /etc/catnip/catnipctl.toml)
  --quiet          print only warnings and errors, for hooks
";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Command {
    Sync,
    Capture,
    List,
    Gc,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub command: Command,
    pub common: Common,
}

/// The options every snapshot command takes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Common {
    pub esp: Option<PathBuf>,
    pub xbootldr: Option<PathBuf>,
    pub settings: Option<PathBuf>,
    pub quiet: bool,
}

impl Common {
    /// Takes `arg` (and its value from `rest`) if it is a common option.
    pub fn take(&mut self, arg: &str, rest: &mut std::slice::Iter<'_, String>) -> Result<bool, String> {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg, None),
        };
        let slot = match name {
            "--esp" => &mut self.esp,
            "--xbootldr" => &mut self.xbootldr,
            "--settings" => &mut self.settings,
            "--quiet" | "-q" => {
                self.quiet = true;
                return Ok(true);
            }
            _ => return Ok(false),
        };
        let value = inline.or_else(|| rest.next().cloned()).ok_or_else(|| format!("{name} needs a value"))?;
        *slot = Some(value.into());
        Ok(true)
    }

    pub fn settings(&self) -> Result<Settings, String> {
        settings::load(self.settings.as_deref().unwrap_or(Path::new(settings::PATH)))
    }
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut args = args.iter();
        let command = match args.next().map(String::as_str) {
            Some("sync") => Command::Sync,
            Some("capture") => Command::Capture,
            Some("list") => Command::List,
            Some("gc") => Command::Gc,
            Some(other) => return Err(format!("unknown subcommand `{other}`")),
            None => return Err("which one: sync, capture, list or gc?".into()),
        };
        let mut common = Common::default();
        while let Some(arg) = args.next() {
            if !common.take(arg, &mut args)? {
                return Err(format!("unknown argument `{arg}`"));
            }
        }
        Ok(Self { command, common })
    }
}

/// What a command has to say: progress (left out with `--quiet`) and
/// warnings.
#[derive(Debug, Default)]
pub struct Log {
    pub quiet: bool,
    pub lines: Vec<String>,
    pub warnings: usize,
}

impl Log {
    pub fn info(&mut self, line: String) {
        if !self.quiet {
            println!("{line}");
        }
        self.lines.push(line);
    }

    pub fn warn(&mut self, line: String) {
        eprintln!("catnipctl: warning: {line}");
        self.warnings += 1;
        self.lines.push(format!("warning: {line}"));
    }
}

pub fn run(options: &Options) -> Result<(), String> {
    let mut log = Log { quiet: options.common.quiet, ..Log::default() };
    let host = Host::load(&options.common)?;
    match options.command {
        Command::Sync => sync(&host, &options.common.settings()?, &mut log),
        Command::Capture => capture_all(&host, &options.common.settings()?, &mut log).map(|_| ()),
        Command::List => list(&host, &mut log),
        Command::Gc => gc(&host, &mut log),
    }
}

// --- The ESP and the menu, as Catnip sees them ---------------------------------

/// The volumes, and the entries Catnip will show.
pub struct Host {
    pub storage: HostStorage,
    /// The ESP's handle in `storage`.
    pub esp: usize,
    pub config: Config,
    pub entries: Vec<Entry>,
    pub default: Option<usize>,
}

impl Host {
    pub fn load(common: &Common) -> Result<Self, String> {
        for (name, dir) in [("--esp", &common.esp), ("--xbootldr", &common.xbootldr)] {
            if let Some(dir) = dir
                && !dir.is_dir()
            {
                return Err(format!("{name} {}: not a directory", dir.display()));
            }
        }
        Self::on(volumes::find(common.esp.as_deref(), common.xbootldr.as_deref()))
    }

    /// The menu built from `volumes`, as at boot.
    pub fn on(volumes: Vec<volumes::HostVolume>) -> Result<Self, String> {
        let storage = HostStorage { volumes };
        let esp = storage
            .volumes
            .iter()
            .find(|v| v.info.role == Role::Esp)
            .map(|v| v.info.handle)
            .ok_or("no ESP found: pass --esp DIR")?;
        let root = &storage.volumes[esp].root;
        if let Err(e) = fs::read_dir(root) {
            let hint = if e.kind() == io::ErrorKind::PermissionDenied { " (run as root)" } else { "" };
            return Err(format!("cannot read {}: {e}{hint}", root.display()));
        }
        let text = storage
            .resolve(esp, &EfiPath::from_bls(config::PATH))
            .and_then(|p| fs::read(p).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default();
        let config = config::load(&text).config;
        let context = Context { config: &config, firmware_setup: true, own_path: None };
        let found = discover::discover(&storage, &context);
        let default = discover::choose_default(&found.entries, &config.boot.default, None).index;
        Ok(Self { storage, esp, entries: found.entries, default, config })
    }

    pub fn esp_root(&self) -> &Path {
        &self.storage.volumes[self.esp].root
    }

    /// The real path of `path` on the ESP, following the case of what
    /// exists (FAT ignores it); what does not exist is spelled as given.
    pub fn on_esp(&self, path: &str) -> PathBuf {
        let mut current = self.esp_root().to_path_buf();
        for part in path.split(['/', '\\']).filter(|p| !p.is_empty()) {
            let exact = current.join(part);
            current = if exact.symlink_metadata().is_ok() {
                exact
            } else {
                fs::read_dir(&current)
                    .ok()
                    .and_then(|dir| {
                        dir.flatten()
                            .find(|e| e.file_name().to_str().is_some_and(|n| n.eq_ignore_ascii_case(part)))
                            .map(|e| e.path())
                    })
                    .unwrap_or(exact)
            };
        }
        current
    }

    /// The real path of a file an entry names.
    pub fn file(&self, volume: &VolumeRef, path: &EfiPath) -> Option<PathBuf> {
        let infos: Vec<_> = self.storage.volumes.iter().map(|v| v.info.clone()).collect();
        let handle =
            discover::find_volume(&infos, volume, |h| self.storage.resolve(h, path).is_some_and(|p| p.is_file()))?;
        self.storage.resolve(handle, path).filter(|p| p.is_file())
    }

    /// The store, its folder made if missing.
    pub fn store(&self) -> Result<Store, String> {
        let dir = self.on_esp(snapshot::STORE);
        fs::create_dir_all(&dir).map_err(|e| esp_error(&dir, &e))?;
        Ok(Store { dir })
    }

    /// The entry `group` attaches to: one that names it with `snapshots =`
    /// in `catnip.toml`, else its `attach`.
    pub fn parent(&self, group: &str, attach: &str) -> Option<usize> {
        self.config
            .entries
            .iter()
            .filter(|m| m.snapshots.as_deref() == Some(group))
            .find_map(|m| self.entries.iter().position(|e| e.id == m.entry.id))
            .or_else(|| snapshot::parent(&self.entries, attach, self.default))
    }
}

/// An error writing to the ESP, with what to do about the usual ones.
fn esp_error(path: &Path, e: &io::Error) -> String {
    let hint = match e.kind() {
        io::ErrorKind::PermissionDenied => " (run as root)",
        io::ErrorKind::StorageFull => {
            "; the ESP is full: lower store_max_mb in /etc/catnip/catnipctl.toml, or delete old snapshots"
        }
        _ => "",
    };
    format!("{}: {e}{hint}", path.display())
}

// --- Capture -------------------------------------------------------------------------

/// Captures the current kernel of every group's parent entry. Returns the
/// captures made now, by (entry, kernel version).
pub fn capture_all(host: &Host, settings: &Settings, log: &mut Log) -> Result<BTreeSet<(String, String)>, String> {
    let store = host.store()?;
    let mut captures = store.captures();
    let before = captures.clone();
    let mut current = BTreeSet::new();
    let mut done: BTreeSet<usize> = BTreeSet::new();
    for group in &settings.groups {
        let Some(index) = host.parent(&group.id, &group.attach) else { continue };
        if done.insert(index)
            && let Some(version) = capture(host, &store, &host.entries[index], &mut captures, log)?
        {
            current.insert((host.entries[index].id.to_string(), version));
        }
    }
    if captures != before {
        let path = store.dir.join(store::CAPTURED);
        store.write_captures(&captures).map_err(|e| esp_error(&path, &e))?;
    }
    Ok(current)
}

/// Copies `entry`'s kernel and initramfs images into the store, recording
/// them under its kernel version. `Ok(None)`: it boots no kernel that can
/// be captured (a warning says why).
fn capture(
    host: &Host,
    store: &Store,
    entry: &Entry,
    captures: &mut Vec<Capture>,
    log: &mut Log,
) -> Result<Option<String>, String> {
    let EntryKind::Linux { volume, kernel, initrds, .. } = &entry.kind else {
        log.warn(format!("entry \"{}\" boots no separate kernel and initramfs; its snapshots cannot boot", entry.id));
        return Ok(None);
    };
    let Some(kernel_path) = host.file(volume, kernel) else {
        log.warn(format!("entry \"{}\": {kernel} is missing; nothing captured", entry.id));
        return Ok(None);
    };
    let Some(version) = system::bzimage_version(&kernel_path) else {
        log.warn(format!(
            "{}: not a Linux kernel with a version in its header; nothing captured",
            kernel_path.display()
        ));
        return Ok(None);
    };
    let put = |path: &Path| store.put(path).map_err(|e| esp_error(&store.dir, &e));
    let kernel_name = put(&kernel_path)?;
    let mut initrd_names = Vec::new();
    let mut images = Vec::new();
    for initrd in initrds {
        let Some(path) = host.file(volume, initrd) else {
            log.warn(format!("entry \"{}\": {initrd} is missing; nothing captured", entry.id));
            return Ok(None);
        };
        initrd_names.push(put(&path)?);
        images.push(path);
    }
    let capture = Capture {
        entry: entry.id.to_string(),
        kernel_version: version.clone(),
        date: provider::now(),
        kernel: kernel_name,
        initrds: initrd_names,
    };
    let same = |c: &Capture| c.entry == capture.entry && c.kernel_version == version;
    match captures.iter_mut().find(|c| same(c)) {
        Some(old) if old.kernel == capture.kernel && old.initrds == capture.initrds => return Ok(Some(version)),
        Some(old) => *old = capture,
        None => captures.push(capture),
    }
    log.info(format!("Captured {version} of \"{}\": {kernel} and {} initramfs image(s)", entry.id, initrds.len()));
    for image in images.iter().filter(|p| !p.to_string_lossy().contains("ucode")) {
        if system::has_overlay_hook(image) == Some(false) {
            log.warn(format!(
                "{} has no catnip-overlay hook: a read-only snapshot booted with it gets a read-only root. \
                 Add catnip-overlay to HOOKS in /etc/mkinitcpio.conf (or install the dracut module) and rebuild it",
                image.display()
            ));
        }
    }
    Ok(Some(version))
}

// --- Sync ------------------------------------------------------------------------------

pub fn sync(host: &Host, settings: &Settings, log: &mut Log) -> Result<(), String> {
    sync_on(host, settings, &system::mountinfo(), log)
}

/// [`sync`], with snapshots' subvolumes found in `mounts`.
fn sync_on(host: &Host, settings: &Settings, mounts: &[system::Mount], log: &mut Log) -> Result<(), String> {
    let current = capture_all(host, settings, log)?;
    let store = host.store()?;
    let captures = store.captures();
    let mut manifest = Manifest {
        version: snapshot::VERSION,
        generated: Some(provider::now()),
        groups: Vec::new(),
        snapshots: Vec::new(),
    };
    let mut epochs: Vec<(usize, i64)> = Vec::new();
    if settings.groups.is_empty() {
        log.info(format!(
            "No snapshot groups: no {} and no /.snapshots. The manifest lists no snapshots.",
            settings::PATH
        ));
    }
    for group in &settings.groups {
        manifest.groups.push(snapshot::Group {
            id: group.id.clone(),
            attach: group.attach.clone(),
            provider: Some(group.provider.name().into()),
        });
        let Some(index) = host.parent(&group.id, &group.attach) else {
            log.warn(format!(
                "group \"{}\": no Linux entry matches \"{}\"; its snapshots are left out",
                group.id, group.attach
            ));
            continue;
        };
        let parent = &host.entries[index];
        let (found, skipped) = match provider::list(group) {
            Ok(listed) => listed,
            Err(e) => {
                log.warn(format!("group \"{}\": {e}", group.id));
                continue;
            }
        };
        for why in skipped {
            log.warn(format!("group \"{}\": skipped {why}", group.id));
        }
        let view = Parent::of(parent);
        for f in found {
            let subvol = match &group.subvolume {
                Some(template) => Some(template.replace("{name}", &f.name)),
                None => system::subvolume(&f.root, mounts),
            };
            let s = snapshot_of(&group.id, &f, subvol, &view, &captures, &store);
            match f.when {
                When::Epoch(e) => epochs.push((manifest.snapshots.len(), e)),
                When::Local(_) | When::Unknown => {}
            }
            manifest.snapshots.push(s);
        }
        let n = manifest.snapshots.iter().filter(|s| s.group == group.id).count();
        let bootable = manifest.snapshots.iter().filter(|s| s.group == group.id && s.unavailable.is_none()).count();
        log.info(format!(
            "Group \"{}\" ({}, {}): {n} snapshots, {bootable} bootable, under \"{}\"",
            group.id,
            group.provider.name(),
            group.path.display(),
            parent.id
        ));
    }
    let local = provider::localize(&epochs.iter().map(|&(_, e)| e).collect::<Vec<_>>());
    for ((i, _), date) in epochs.iter().zip(local) {
        manifest.snapshots[*i].date = date;
    }
    manifest.snapshots.sort_by(Snapshot::newest_first);

    budget(&mut manifest, &store, settings.store_max, &captures, &current, log);
    write_manifest(host, &manifest, log)?;
    collect(&store, &manifest, &current, log)
}

/// What a snapshot takes from its parent entry.
struct Parent<'a> {
    id: String,
    /// `None`: it boots no separate kernel, so snapshots cannot boot.
    cmdline: Option<&'a str>,
    pkgbase: Option<&'a str>,
}

impl<'a> Parent<'a> {
    fn of(entry: &'a Entry) -> Self {
        let (cmdline, pkgbase) = match &entry.kind {
            EntryKind::Linux { cmdline, kernel, .. } => (Some(cmdline.as_str()), system::pkgbase(kernel.file_name())),
            _ => (None, None),
        };
        Self { id: entry.id.to_string(), cmdline, pkgbase }
    }
}

/// The manifest's record of a snapshot found on disk.
fn snapshot_of(
    group: &str,
    f: &provider::Found,
    subvol: Option<String>,
    parent: &Parent<'_>,
    captures: &[Capture],
    store: &Store,
) -> Snapshot {
    let version = system::installed_kernel(&f.root, parent.pkgbase);
    let readonly = system::readonly(&f.root).unwrap_or(true);
    let capture =
        version.as_deref().and_then(|v| captures.iter().find(|c| c.entry == parent.id && c.kernel_version == v));
    let unavailable = match (parent.cmdline, &subvol, &version, capture) {
        (None, ..) => Some(format!("entry \"{}\" boots no separate kernel and initramfs", parent.id)),
        (_, None, ..) => Some("it is not on a mounted btrfs file system".into()),
        (_, _, None, _) => Some("it holds no kernel in /usr/lib/modules".into()),
        (_, _, Some(v), None) => Some(format!("no initramfs was captured for {v}")),
        (.., Some(c)) => c.files().find(|n| !store.has(n)).map(|n| format!("{n} is missing from the store")),
    };
    let ok = unavailable.is_none();
    let path = |name: &String| EfiPath::from_bls(&Store::efi_path(name));
    Snapshot {
        group: group.into(),
        number: f.number,
        title: f.title.clone(),
        date: match &f.when {
            When::Local(date) => date.clone(),
            When::Epoch(_) | When::Unknown => String::new(),
        },
        kind: f.kind,
        pre: f.pre,
        kernel_version: version,
        kernel: capture.filter(|_| ok).map(|c| path(&c.kernel)),
        initrds: capture.filter(|_| ok).map(|c| c.initrds.iter().map(path).collect()).unwrap_or_default(),
        options: match (parent.cmdline, &subvol) {
            (Some(cmdline), Some(subvol)) => snapshot::options(cmdline, subvol, readonly),
            _ => String::new(),
        },
        readonly,
        unavailable,
    }
}

/// The store files a snapshot boots.
fn files(s: &Snapshot) -> Vec<String> {
    s.kernel.iter().chain(&s.initrds).filter_map(|p| Store::name_of(&snapshot::slashes(p)).map(String::from)).collect()
}

/// Leaves out the oldest snapshots whose files would take the store past
/// `max` bytes. The current kernels' captures always stay, and a snapshot
/// whose files are kept already costs nothing.
fn budget(
    manifest: &mut Manifest,
    store: &Store,
    max: u64,
    captures: &[Capture],
    current: &BTreeSet<(String, String)>,
    log: &mut Log,
) {
    let mut kept: BTreeSet<String> = captures
        .iter()
        .filter(|c| current.contains(&(c.entry.clone(), c.kernel_version.clone())))
        .flat_map(|c| c.files().map(String::from).collect::<Vec<_>>())
        .collect();
    let mut used: u64 = kept.iter().map(|n| store.size(n)).sum();
    let mut dropped = 0;
    manifest.snapshots.retain(|s| {
        let new: Vec<String> = files(s).into_iter().filter(|n| !kept.contains(n)).collect();
        let cost: u64 = new.iter().map(|n| store.size(n)).sum();
        if cost > 0 && used + cost > max {
            dropped += 1;
            return false;
        }
        used += cost;
        kept.extend(new);
        true
    });
    if dropped > 0 {
        log.warn(format!(
            "{dropped} older snapshot(s) left out of the menu: their kernels would take the store past {} MiB \
             (store_max_mb in {})",
            max >> 20,
            settings::PATH
        ));
    }
}

/// Writes the manifest unless only its date would change: a temporary
/// file, the current one renamed to `.bak`, the new one renamed in place.
fn write_manifest(host: &Host, manifest: &Manifest, log: &mut Log) -> Result<(), String> {
    let text = snapshot::write(manifest);
    // What the bootloader will read must read back the same.
    let parsed =
        snapshot::parse(&text, "snapshots.toml").map_err(|p| format!("the manifest written is invalid: {p}"))?;
    if let Some(p) = parsed.problems.first() {
        return Err(format!("the manifest written is invalid: {p}"));
    }
    let path = host.on_esp(snapshot::PATH);
    let backup = host.on_esp(snapshot::BACKUP);
    let undated = |t: &str| t.lines().filter(|l| !l.starts_with("generated = ")).collect::<Vec<_>>().join("\n");
    if fs::read_to_string(&path).is_ok_and(|old| undated(&old) == undated(&text)) {
        log.info(format!("{}: unchanged", path.display()));
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| esp_error(dir, &e))?;
    }
    let tmp = path.with_extension("toml.tmp");
    store::write_atomic(&tmp, text.as_bytes()).map_err(|e| esp_error(&tmp, &e))?;
    if path.exists() {
        fs::rename(&path, &backup).map_err(|e| esp_error(&backup, &e))?;
    }
    fs::rename(&tmp, &path).map_err(|e| esp_error(&path, &e))?;
    log.info(format!("Wrote {} ({} snapshots)", path.display(), manifest.snapshots.len()));
    Ok(())
}

/// Forgets the captures nothing needs (neither a snapshot in the manifest
/// nor a current kernel) and deletes the store files nothing names.
fn collect(
    store: &Store,
    manifest: &Manifest,
    current: &BTreeSet<(String, String)>,
    log: &mut Log,
) -> Result<(), String> {
    let mut keep: BTreeSet<String> = manifest.snapshots.iter().flat_map(files).collect();
    let mut captures = store.captures();
    let before = captures.len();
    captures.retain(|c| current.contains(&(c.entry.clone(), c.kernel_version.clone())) || keep.contains(&c.kernel));
    keep.extend(captures.iter().flat_map(|c| c.files().map(String::from).collect::<Vec<_>>()));
    if captures.len() != before {
        let path = store.dir.join(store::CAPTURED);
        store.write_captures(&captures).map_err(|e| esp_error(&path, &e))?;
    }
    let (n, bytes) = store.collect(&keep).map_err(|e| esp_error(&store.dir, &e))?;
    let (left, size) = store.usage();
    if n > 0 {
        log.info(format!("Removed {n} store file(s), {} MiB", bytes >> 20));
    }
    log.info(format!("Store: {left} file(s), {} MiB", size >> 20));
    Ok(())
}

// --- List and gc -------------------------------------------------------------------------

/// The manifest on the ESP, or its backup.
fn read_manifest(host: &Host) -> Result<(PathBuf, Manifest), String> {
    let mut why = Vec::new();
    for path in [snapshot::PATH, snapshot::BACKUP] {
        let real = host.on_esp(path);
        match fs::read_to_string(&real) {
            Ok(text) => match snapshot::parse(&text, &real.display().to_string()) {
                Ok(parsed) => return Ok((real, parsed.manifest)),
                Err(p) => why.push(p.to_string()),
            },
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => why.push(format!("{}: {e}", real.display())),
        }
    }
    match why.is_empty() {
        true => Err(format!("no {} yet: run `catnipctl snapshots sync`", snapshot::PATH)),
        false => Err(why.join("\n")),
    }
}

fn list(host: &Host, log: &mut Log) -> Result<(), String> {
    let (path, manifest) = read_manifest(host)?;
    let generated = manifest.generated.as_deref().map(|g| format!(", written {g}")).unwrap_or_default();
    log.info(format!("{}{generated}", path.display()));
    for group in &manifest.groups {
        let parent = host
            .parent(&group.id, &group.attach)
            .map_or("no entry".to_string(), |i| format!("\"{}\"", host.entries[i].id));
        let provider = group.provider.as_deref().unwrap_or("?");
        log.info(format!("\nGroup \"{}\" ({provider}), attached to {} → {parent}", group.id, group.attach));
        let rows: Vec<[String; 5]> = manifest
            .snapshots
            .iter()
            .filter(|s| s.group == group.id)
            .map(|s| {
                let kind = match s.pre {
                    Some(pre) => format!("{} of {pre}", s.kind.name()),
                    None => s.kind.name().into(),
                };
                let mut title = s.title.clone();
                if let Some(why) = &s.unavailable {
                    title.push_str(&format!("  [cannot boot: {why}]"));
                }
                [
                    s.number.to_string(),
                    snapshot::format_date(&s.date, snapshot::DATE_FORMAT),
                    kind,
                    s.kernel_version.clone().unwrap_or_default(),
                    title,
                ]
            })
            .collect();
        if rows.is_empty() {
            log.info("  (no snapshots)".into());
            continue;
        }
        let head = ["No.", "Date", "Kind", "Kernel", "Description"].map(String::from);
        let widths: Vec<usize> =
            (0..4).map(|c| rows.iter().chain([&head]).map(|r| r[c].chars().count()).max().unwrap_or(0)).collect();
        for row in std::iter::once(&head).chain(&rows) {
            let cells: Vec<String> = (0..4).map(|c| format!("{:w$}", row[c], w = widths[c])).collect();
            log.info(format!("  {}  {}", cells.join("  "), row[4]).trim_end().to_string());
        }
    }
    if let Ok(store) = host.store() {
        let (n, size) = store.usage();
        log.info(format!("\nStore: {n} file(s), {} MiB", size >> 20));
    }
    Ok(())
}

fn gc(host: &Host, log: &mut Log) -> Result<(), String> {
    let (_, manifest) = read_manifest(host)?;
    let store = host.store()?;
    // The newest capture of each entry is its current kernel.
    let mut newest: Vec<&Capture> = Vec::new();
    let captures = store.captures();
    for c in &captures {
        match newest.iter_mut().find(|n| n.entry == c.entry) {
            Some(n) if n.date < c.date => *n = c,
            Some(_) => {}
            None => newest.push(c),
        }
    }
    let current = newest.iter().map(|c| (c.entry.clone(), c.kernel_version.clone())).collect();
    collect(&store, &manifest, &current, log)
}

#[cfg(test)]
mod tests;
