//! `catnipctl rollback NUMBER`: makes a snapshot the system that its
//! parent entry boots, then puts that snapshot's kernel back on the ESP.
//!
//! On Arch's flat layout (`rootflags=subvol=@`, snapshots in `@snapshots`)
//! the entry names its subvolume, so `snapper rollback` (which changes the
//! default subvolume) would not take: instead the top level is mounted,
//! `@` is renamed out of the way and a writable snapshot of the chosen one
//! takes its name. When the entry boots the default subvolume, `snapper
//! rollback` does the work. Either way the kernel and initramfs captured
//! for the snapshot replace the entry's own, since `/usr/lib/modules` now
//! holds that kernel's modules, and the snapshots are synced again.

use std::fs;
use std::io::{self, BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

use catnip_core::cmdline;
use catnip_core::entry::EntryKind;
use catnip_core::snapshot::{self, Manifest, Snapshot};

use crate::snapshots::{self, Common, Host, Log, provider, store, system};

pub const USAGE: &str = "\
usage: catnipctl rollback NUMBER [--group ID] [--dry-run] [--yes]
                                 [--esp DIR] [--xbootldr DIR] [--settings FILE]

Makes snapshot NUMBER the system its entry boots: the subvolume the entry
boots (such as @) is kept under a new name and replaced by a writable
snapshot of NUMBER, or `snapper rollback` is run if the entry boots the
default subvolume. The kernel and initramfs captured for the snapshot are
copied over the entry's own, then the snapshots are synced. Reboot to use it.

  --group ID   the snapshot group (default: the only one, or \"root\")
  --dry-run    say what would be done, and do nothing
  --yes        do not ask first
";

/// Where the top level of the file system is mounted while it changes.
const TOP: &str = "/run/catnip/rollback";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Options {
    pub number: u64,
    pub group: Option<String>,
    pub dry_run: bool,
    pub yes: bool,
    pub common: Common,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut number = None;
        let mut options = Self { number: 0, group: None, dry_run: false, yes: false, common: Common::default() };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--dry-run" | "-n" => options.dry_run = true,
                "--yes" | "-y" => options.yes = true,
                "--group" => options.group = Some(args.next().ok_or("--group needs a value")?.clone()),
                a if a.starts_with("--group=") => options.group = Some(a["--group=".len()..].into()),
                a if !a.starts_with('-') && number.is_none() => {
                    number = Some(a.parse::<u64>().map_err(|_| format!("`{a}` is not a snapshot number"))?);
                }
                a => {
                    if !options.common.take(a, &mut args)? {
                        return Err(format!("unknown argument `{a}`"));
                    }
                }
            }
        }
        options.number = number.ok_or("which snapshot? Give its number (catnipctl snapshots list)")?;
        Ok(options)
    }
}

/// How the root changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Swap {
    /// The entry boots `target` by name: it becomes `kept`, and a writable
    /// snapshot of `source` becomes `target`. Paths from the top level.
    Rename { device: String, target: String, source: String, kept: String },
    /// The entry boots the default subvolume: snapper changes it.
    Snapper { number: u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub snapshot: Snapshot,
    pub entry: String,
    pub swap: Swap,
    /// Store files copied over the entry's kernel and initramfs images.
    pub files: Vec<(PathBuf, PathBuf)>,
}

/// What would be done to roll back to `options.number`.
pub fn plan(host: &Host, manifest: &Manifest, options: &Options, stamp: &str) -> Result<Plan, String> {
    let group = match &options.group {
        Some(g) => g.clone(),
        None if manifest.groups.len() == 1 => manifest.groups[0].id.clone(),
        None => "root".into(),
    };
    let g = manifest.groups.iter().find(|g| g.id == group).ok_or_else(|| format!("no snapshot group \"{group}\""))?;
    let snapshot = manifest
        .snapshots
        .iter()
        .find(|s| s.group == group && s.number == options.number)
        .ok_or_else(|| format!("group \"{group}\" has no snapshot {} (catnipctl snapshots list)", options.number))?
        .clone();
    if let Some(why) = &snapshot.unavailable {
        return Err(format!("snapshot {} cannot boot ({why}), so it cannot be rolled back to", snapshot.number));
    }
    let index = host.parent(&g.id, &g.attach).ok_or_else(|| format!("no entry boots group \"{group}\""))?;
    let entry = &host.entries[index];
    let EntryKind::Linux { volume, kernel, initrds, cmdline, .. } = &entry.kind else {
        return Err(format!("entry \"{}\" boots no separate kernel and initramfs", entry.id));
    };
    let source = snapshot::subvol(&snapshot.options)
        .ok_or_else(|| format!("snapshot {}'s command line names no subvolume", snapshot.number))?;
    let source = source.trim_start_matches('/').to_string();

    let swap = match snapshot::subvol(cmdline) {
        None => Swap::Snapper { number: snapshot.number },
        Some(target) => {
            let target = target.trim_start_matches('/').to_string();
            if source == target || source.starts_with(&format!("{target}/")) {
                return Err(format!(
                    "snapshot {} is inside {target}, the subvolume it would replace. Rolling back by name \
                     needs the snapshots in a subvolume of their own, such as @snapshots",
                    snapshot.number
                ));
            }
            let device = root_device(cmdline)
                .ok_or_else(|| format!("entry \"{}\"'s command line has no root= that names a device", entry.id))?;
            Swap::Rename { device, kept: format!("{target}.pre-rollback-{stamp}"), target, source }
        }
    };

    // The kernel and images, unless the entry has that kernel already.
    let mut files = Vec::new();
    let kernel_path = host.file(volume, kernel).ok_or_else(|| format!("{kernel} is missing"))?;
    if system::bzimage_version(&kernel_path) != snapshot.kernel_version {
        let stored = |p: &catnip_core::entry::EfiPath| host.on_esp(&snapshot::slashes(p));
        let k = snapshot.kernel.as_ref().ok_or("the snapshot has no kernel")?;
        files.push((stored(k), kernel_path));
        for initrd in initrds {
            let target = host.file(volume, initrd).ok_or_else(|| format!("{initrd} is missing"))?;
            let name = initrd.file_name();
            let from = snapshot
                .initrds
                .iter()
                .find(|p| {
                    store::Store::name_of(&snapshot::slashes(p)).is_some_and(|n| n.ends_with(&format!("-{name}")))
                })
                .ok_or_else(|| format!("no {name} was captured with snapshot {}", snapshot.number))?;
            files.push((stored(from), target));
        }
    }
    Ok(Plan { snapshot, entry: entry.id.to_string(), swap, files })
}

/// The device `root=` names: `/dev/…`, or a `UUID=`, `PARTUUID=` or
/// `LABEL=` through udev's links.
fn root_device(cmdline: &str) -> Option<String> {
    let chars: Vec<char> = cmdline.chars().collect();
    let token = cmdline::tokens(&chars).into_iter().rev().find(|t| cmdline::key(&chars[t.clone()]) == "root")?;
    let value = cmdline::value(&chars[token])?;
    let link = |dir: &str, v: &str| Some(format!("/dev/disk/{dir}/{v}"));
    match value.split_once('=') {
        Some(("UUID", v)) => link("by-uuid", &v.to_ascii_lowercase()),
        Some(("PARTUUID", v)) => link("by-partuuid", &v.to_ascii_lowercase()),
        Some(("LABEL", v)) => link("by-label", v),
        Some(("PARTLABEL", v)) => link("by-partlabel", v),
        None if value.starts_with("/dev/") => Some(value),
        _ => None,
    }
}

/// The plan, step by step, for people.
pub fn describe(plan: &Plan) -> Vec<String> {
    let s = &plan.snapshot;
    let mut out = vec![format!(
        "Roll \"{}\" back to snapshot {} ({}, {}):",
        plan.entry,
        s.number,
        snapshot::format_date(&s.date, snapshot::DATE_FORMAT),
        if s.title.is_empty() { "no description" } else { &s.title }
    )];
    match &plan.swap {
        Swap::Rename { device, target, source, kept } => {
            out.push(format!("  mount the top level of {device} on {TOP}"));
            out.push(format!("  rename {target} to {kept} (kept: delete it once all is well)"));
            out.push(format!("  make {target} a writable snapshot of {source}"));
        }
        Swap::Snapper { number } => out.push(format!("  snapper --no-dbus rollback {number}")),
    }
    for (from, to) in &plan.files {
        out.push(format!("  copy {} over {}", from.display(), to.display()));
    }
    out.push("  sync the snapshots".into());
    out
}

pub fn run(options: &Options) -> Result<(), String> {
    let mut log = Log { quiet: options.common.quiet, ..Log::default() };
    let host = Host::load(&options.common)?;
    let settings = options.common.settings()?;
    let manifest = {
        let text = fs::read_to_string(host.on_esp(snapshot::PATH))
            .map_err(|e| format!("{}: {e} (run `catnipctl snapshots sync`)", snapshot::PATH))?;
        snapshot::parse(&text, snapshot::PATH).map_err(|p| p.to_string())?.manifest
    };
    let stamp: String = provider::now().chars().take(19).filter(char::is_ascii_digit).collect();
    let plan = plan(&host, &manifest, options, &stamp)?;
    for line in describe(&plan) {
        println!("{line}");
    }
    if options.dry_run {
        println!("(dry run: nothing done)");
        return Ok(());
    }
    if !options.yes {
        if !io::stdin().is_terminal() {
            return Err("pass --yes to roll back without being asked".into());
        }
        print!("Roll back? [y/N] ");
        io::stdout().flush().map_err(|e| e.to_string())?;
        let mut answer = String::new();
        io::stdin().lock().read_line(&mut answer).map_err(|e| e.to_string())?;
        if !matches!(answer.trim(), "y" | "Y" | "yes") {
            return Err("nothing done".into());
        }
    }
    swap(&plan.swap)?;
    for (from, to) in &plan.files {
        let tmp = to.with_extension("catnip-tmp");
        fs::copy(from, &tmp)
            .and_then(|_| fs::File::open(&tmp)?.sync_all())
            .and_then(|()| fs::rename(&tmp, to))
            .map_err(|e| format!("copying {} over {}: {e}", from.display(), to.display()))?;
    }
    // The entry boots the snapshot's kernel now: capture it and resync.
    snapshots::sync(&Host::load(&options.common)?, &settings, &mut log)?;
    let after = match &plan.swap {
        Swap::Rename { target, kept, .. } => format!(
            "Done. Reboot into \"{}\". The old {target} is kept as {kept}: once all is well, delete it with \
             `btrfs subvolume delete` from the top level.",
            plan.entry
        ),
        Swap::Snapper { .. } => format!("Done. Reboot into \"{}\".", plan.entry),
    };
    println!("{after}");
    Ok(())
}

fn command(program: &str, args: &[&str]) -> Result<(), String> {
    let status = Command::new(program).args(args).status().map_err(|e| {
        format!("{program}: {e}{}", if e.kind() == io::ErrorKind::NotFound { " (is it installed?)" } else { "" })
    })?;
    if status.success() { Ok(()) } else { Err(format!("`{program} {}` failed ({status})", args.join(" "))) }
}

fn swap(swap: &Swap) -> Result<(), String> {
    let Swap::Rename { device, target, source, kept } = swap else {
        let Swap::Snapper { number } = swap else { unreachable!() };
        return command("snapper", &["--no-dbus", "rollback", &number.to_string()]);
    };
    let top = Path::new(TOP);
    fs::create_dir_all(top).map_err(|e| format!("{TOP}: {e}"))?;
    command("mount", &["-t", "btrfs", "-o", "subvolid=5", device, TOP])?;
    let result = (|| {
        let (target_path, source_path, kept_path) = (top.join(target), top.join(source), top.join(kept));
        let fresh = top.join(format!("{target}.catnip-new"));
        for (path, must) in [(&source_path, true), (&target_path, true), (&kept_path, false), (&fresh, false)] {
            if path.exists() != must {
                let what = if must { "is missing" } else { "is in the way" };
                return Err(format!("{} {what}", path.display()));
            }
        }
        let (fresh_s, source_s) = (fresh.to_string_lossy().into_owned(), source_path.to_string_lossy().into_owned());
        command("btrfs", &["subvolume", "snapshot", &source_s, &fresh_s])?;
        if let Err(e) = fs::rename(&target_path, &kept_path) {
            let _ = command("btrfs", &["subvolume", "delete", &fresh_s]);
            return Err(format!("renaming {target}: {e}"));
        }
        if let Err(e) = fs::rename(&fresh, &target_path) {
            let _ = fs::rename(&kept_path, &target_path);
            let _ = command("btrfs", &["subvolume", "delete", &fresh_s]);
            return Err(format!("renaming the new {target}: {e}"));
        }
        Ok(())
    })();
    let unmounted = command("umount", &[TOP]);
    result.and(unmounted)
}

#[cfg(test)]
mod tests {
    use super::*;
    use catnip_core::discover::{Role, VolumeInfo};
    use catnip_core::entry::EfiPath;
    use catnip_core::snapshot::Kind;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn arguments() {
        let o = Options::parse(&args(&["142", "--dry-run", "--esp", "/efi"])).unwrap();
        assert_eq!((o.number, o.dry_run, o.yes, o.common.esp), (142, true, false, Some("/efi".into())));
        assert_eq!(Options::parse(&args(&["--group=home", "7", "-y"])).unwrap().group.as_deref(), Some("home"));
        assert!(Options::parse(&args(&[])).unwrap_err().contains("which snapshot"));
        assert!(Options::parse(&args(&["x"])).unwrap_err().contains("not a snapshot number"));
        assert!(Options::parse(&args(&["1", "--bogus"])).unwrap_err().contains("unknown argument"));
    }

    #[test]
    fn root_devices() {
        assert_eq!(root_device("root=/dev/nvme0n1p2 rw").as_deref(), Some("/dev/nvme0n1p2"));
        assert_eq!(
            root_device("root=PARTUUID=CA7C0DE0-0000-4000-8000-00000000F00D rw").as_deref(),
            Some("/dev/disk/by-partuuid/ca7c0de0-0000-4000-8000-00000000f00d")
        );
        assert_eq!(root_device("root=UUID=abc").as_deref(), Some("/dev/disk/by-uuid/abc"));
        assert_eq!(root_device("root=LABEL=Arch").as_deref(), Some("/dev/disk/by-label/Arch"));
        assert_eq!(root_device("root=tmpfs quiet"), None);
        assert_eq!(root_device("quiet"), None);
    }

    /// An ESP whose entry boots `cmdline` with kernel `installed`, and a
    /// manifest holding snapshot 142 with 6.12.4.
    fn setup(name: &str, cmdline: &str, installed: &str, subvol: &str) -> (PathBuf, Host, Manifest) {
        let root = std::env::temp_dir().join(format!("catnipctl-rollback-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("EFI/catnip/store")).unwrap();
        fs::write(
            root.join("EFI/catnip/catnip.toml"),
            format!(
                "[[entry]]\nid = \"arch\"\ntitle = \"Arch\"\nkernel = \"/vmlinuz-linux\"\n\
                 initrd = [\"/intel-ucode.img\", \"/initramfs-linux.img\"]\noptions = \"{cmdline}\"\n"
            ),
        )
        .unwrap();
        let mut k = vec![0u8; 0x4000];
        k[0x202..0x206].copy_from_slice(b"HdrS");
        k[0x20E..0x210].copy_from_slice(&0x3000u16.to_le_bytes());
        k[0x3200..0x3200 + installed.len()].copy_from_slice(installed.as_bytes());
        fs::write(root.join("vmlinuz-linux"), k).unwrap();
        fs::write(root.join("intel-ucode.img"), "u").unwrap();
        fs::write(root.join("initramfs-linux.img"), "i").unwrap();
        let hash = "a".repeat(64);
        for name in ["vmlinuz-linux", "intel-ucode.img", "initramfs-linux.img"] {
            fs::write(root.join(format!("EFI/catnip/store/{hash}-{name}")), "stored").unwrap();
        }
        let path = |name: &str| EfiPath::from_bls(&format!("/EFI/catnip/store/{hash}-{name}"));
        let manifest = Manifest {
            version: 1,
            generated: None,
            groups: vec![snapshot::Group { id: "root".into(), attach: "@default".into(), provider: None }],
            snapshots: vec![Snapshot {
                group: "root".into(),
                number: 142,
                title: "pacman -Syu".into(),
                date: "2026-12-08T21:14:02+01:00".into(),
                kind: Kind::Pre,
                pre: None,
                kernel_version: Some("6.12.4-arch1-1".into()),
                kernel: Some(path("vmlinuz-linux")),
                initrds: vec![path("intel-ucode.img"), path("initramfs-linux.img")],
                options: snapshot::options(cmdline, subvol, true),
                readonly: true,
                unavailable: None,
            }],
        };
        let info = VolumeInfo { handle: 0, role: Role::Esp, partuuid: None, label: None };
        let host = Host::on(vec![crate::volumes::HostVolume { info, root: root.clone() }]).unwrap();
        (root, host, manifest)
    }

    fn options(number: u64) -> Options {
        Options { number, group: None, dry_run: true, yes: false, common: Common::default() }
    }

    #[test]
    fn plans_a_rename_on_the_flat_layout() {
        let cmdline = "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw rootflags=subvol=@ quiet";
        let (root, host, manifest) = setup("flat", cmdline, "6.12.10-arch1-1", "/@snapshots/142/snapshot");
        let plan = plan(&host, &manifest, &options(142), "20261210091200").unwrap();
        assert_eq!(
            plan.swap,
            Swap::Rename {
                device: "/dev/disk/by-partuuid/ca7c0de0-0000-4000-8000-00000000f00d".into(),
                target: "@".into(),
                source: "@snapshots/142/snapshot".into(),
                kept: "@.pre-rollback-20261210091200".into(),
            }
        );
        let hash = "a".repeat(64);
        assert_eq!(
            plan.files,
            [
                (root.join(format!("EFI/catnip/store/{hash}-vmlinuz-linux")), root.join("vmlinuz-linux")),
                (root.join(format!("EFI/catnip/store/{hash}-intel-ucode.img")), root.join("intel-ucode.img")),
                (root.join(format!("EFI/catnip/store/{hash}-initramfs-linux.img")), root.join("initramfs-linux.img")),
            ]
        );
        let text = describe(&plan).join("\n");
        assert!(text.starts_with("Roll \"arch\" back to snapshot 142 (2026-12-08 21:14, pacman -Syu):"), "{text}");
        assert!(text.contains("rename @ to @.pre-rollback-20261210091200"), "{text}");

        assert!(plan_err(&host, &manifest, 7).contains("has no snapshot 7"));
        fs::remove_dir_all(root).unwrap();
    }

    fn plan_err(host: &Host, manifest: &Manifest, number: u64) -> String {
        plan(host, manifest, &options(number), "0").unwrap_err()
    }

    #[test]
    fn plans_snapper_on_the_default_subvolume_and_keeps_a_matching_kernel() {
        let (root, host, manifest) =
            setup("default", "root=/dev/sda2 rw", "6.12.4-arch1-1", "/.snapshots/142/snapshot");
        let plan = plan(&host, &manifest, &options(142), "0").unwrap();
        assert_eq!(plan.swap, Swap::Snapper { number: 142 });
        assert_eq!(plan.files, []);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn refuses_a_snapshot_inside_the_root_it_replaces() {
        let (root, host, manifest) =
            setup("nested", "root=/dev/sda2 rw rootflags=subvol=/@", "6.12.4-arch1-1", "/@/.snapshots/142/snapshot");
        assert!(plan_err(&host, &manifest, 142).contains("is inside @"));
        let mut broken = manifest.clone();
        broken.snapshots[0].unavailable = Some("no initramfs was captured for 6.12.4-arch1-1".into());
        assert!(plan_err(&host, &broken, 142).contains("cannot boot (no initramfs"));
        fs::remove_dir_all(root).unwrap();
    }
}
