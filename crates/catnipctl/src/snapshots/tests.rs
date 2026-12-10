//! `snapshots` on a throwaway ESP and snapper tree: the kernel of the
//! snapshot taken before an update is the one captured before it, the
//! store holds one copy of each file, and what nothing needs goes.

use std::fs;
use std::path::{Path, PathBuf};

use catnip_core::discover::{Role, VolumeInfo};
use catnip_core::snapshot::{self, Kind};

use super::*;
use crate::settings::{Group, Provider};

/// A bzImage as far as its version goes; `pad` makes kernels differ in size.
fn kernel(version: &str, pad: usize) -> Vec<u8> {
    let mut k = vec![0u8; 0x4000 + pad];
    k[0x202..0x206].copy_from_slice(b"HdrS");
    k[0x20E..0x210].copy_from_slice(&0x3000u16.to_le_bytes());
    let text = format!("{version} (linux@archlinux) #1 SMP\0");
    k[0x3200..0x3200 + text.len()].copy_from_slice(text.as_bytes());
    k
}

struct World {
    root: PathBuf,
}

impl World {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!("catnipctl-snap-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("esp/EFI/catnip")).unwrap();
        fs::write(
            root.join("esp/EFI/catnip/catnip.toml"),
            "[[entry]]\nid = \"arch\"\ntitle = \"Arch Linux\"\nkernel = \"/vmlinuz-linux\"\n\
             initrd = [\"/intel-ucode.img\", \"/initramfs-linux.img\"]\n\
             options = \"root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw rootflags=subvol=@,compress=zstd quiet\"\n",
        )
        .unwrap();
        fs::write(root.join("esp/intel-ucode.img"), "microcode").unwrap();
        let w = Self { root };
        w.install("6.12.4-arch1-1", 0);
        w
    }

    /// What pacman and mkinitcpio leave in /boot for a kernel version.
    fn install(&self, version: &str, pad: usize) {
        fs::write(self.root.join("esp/vmlinuz-linux"), kernel(version, pad)).unwrap();
        fs::write(self.root.join("esp/initramfs-linux.img"), format!("initramfs for {version}")).unwrap();
    }

    /// A snapper snapshot of a system with `version` installed.
    fn snapshot(&self, number: u64, kind: &str, pre: Option<u64>, date: &str, title: &str, version: &str) {
        let dir = self.root.join(format!("snapshots/{number}"));
        let modules = dir.join("snapshot/usr/lib/modules").join(version);
        fs::create_dir_all(&modules).unwrap();
        fs::write(modules.join("vmlinuz"), kernel(version, 0)).unwrap();
        fs::write(modules.join("pkgbase"), "linux\n").unwrap();
        let pre = pre.map(|p| format!("<pre_num>{p}</pre_num>")).unwrap_or_default();
        let xml = format!(
            "<?xml version=\"1.0\"?>\n<snapshot>\n<type>{kind}</type>\n<num>{number}</num>\n<date>{date}</date>\n\
             {pre}<description>{title}</description>\n</snapshot>\n"
        );
        fs::write(dir.join("info.xml"), xml).unwrap();
    }

    fn host(&self) -> Host {
        let info = VolumeInfo { handle: 0, role: Role::Esp, partuuid: None, label: None };
        Host::on(vec![volumes::HostVolume { info, root: self.root.join("esp") }]).unwrap()
    }

    fn settings(&self, max_mb: u64) -> Settings {
        Settings {
            store_max: max_mb << 20,
            groups: vec![Group {
                id: "root".into(),
                provider: Provider::Snapper,
                path: self.root.join("snapshots"),
                attach: "@default".into(),
                subvolume: None,
            }],
            file: None,
        }
    }

    /// `/.snapshots` is the `@snapshots` subvolume.
    fn mounts(&self) -> Vec<system::Mount> {
        fs::create_dir_all(self.root.join("snapshots")).unwrap();
        vec![system::Mount {
            root: "/@snapshots".into(),
            point: fs::canonicalize(self.root.join("snapshots")).unwrap(),
            fstype: "btrfs".into(),
            source: "/dev/nvme0n1p2".into(),
        }]
    }

    fn sync(&self, max_mb: u64) -> Log {
        let mut log = Log { quiet: true, ..Log::default() };
        sync_on(&self.host(), &self.settings(max_mb), &self.mounts(), &mut log).unwrap();
        log
    }

    fn manifest(&self) -> Manifest {
        let text = fs::read_to_string(self.root.join("esp/EFI/catnip/snapshots.toml")).unwrap();
        let parsed = snapshot::parse(&text, "snapshots.toml").unwrap();
        assert!(parsed.problems.is_empty(), "{:?}", parsed.problems);
        parsed.manifest
    }

    fn store(&self) -> Store {
        Store { dir: self.root.join("esp/EFI/catnip/store") }
    }

    fn read(&self, efi_path: &EfiPath) -> String {
        let real = self.root.join("esp").join(snapshot::slashes(efi_path).trim_start_matches('/'));
        String::from_utf8_lossy(&fs::read(real).unwrap()).into_owned()
    }
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn a_snapshot_before_an_update_boots_the_kernel_it_had() {
    let w = World::new("update");
    // Snapper's pre snapshot: the hook captures the installed kernel first.
    let mut log = Log { quiet: true, ..Log::default() };
    capture_all(&w.host(), &w.settings(1024), &mut log).unwrap();
    w.snapshot(141, "single", None, "2026-12-08 08:00:00", "timeline", "6.12.4-arch1-1");
    w.snapshot(142, "pre", None, "2026-12-08 20:14:02", "pacman -Syu", "6.12.4-arch1-1");
    // The update, then the post snapshot and the pacman hook's sync.
    w.install("6.12.10-arch1-1", 100);
    w.snapshot(143, "post", Some(142), "2026-12-08 20:16:40", "pacman -Syu", "6.12.10-arch1-1");
    w.snapshot(131, "single", None, "2026-11-24 08:00:00", "timeline", "6.11.9-arch1-1");
    let log = w.sync(1024);
    assert_eq!(log.warnings, 0, "{:#?}", log.lines);

    let m = w.manifest();
    assert_eq!(m.groups.len(), 1);
    assert_eq!((m.groups[0].id.as_str(), m.groups[0].attach.as_str()), ("root", "@default"));
    assert_eq!(m.snapshots.iter().map(|s| s.number).collect::<Vec<_>>(), [143, 142, 141, 131]);
    let s = |n: u64| m.snapshots.iter().find(|s| s.number == n).unwrap();

    let post = s(143);
    assert_eq!((post.kind, post.pre), (Kind::Post, Some(142)));
    assert_eq!(post.kernel_version.as_deref(), Some("6.12.10-arch1-1"));
    assert!(post.date.starts_with("2026-12-08"), "{}", post.date);
    assert_eq!(
        post.options,
        "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw \
         rootflags=subvol=/@snapshots/143/snapshot,compress=zstd quiet catnip.overlay=1"
    );
    assert_eq!(w.read(&post.initrds[1]), "initramfs for 6.12.10-arch1-1");

    // The pre snapshot boots what was installed before the update.
    let pre = s(142);
    assert!(pre.bootable(), "{:?}", pre.unavailable);
    assert_eq!(pre.kernel_version.as_deref(), Some("6.12.4-arch1-1"));
    assert_eq!(w.read(&pre.initrds[1]), "initramfs for 6.12.4-arch1-1");
    assert!(w.read(pre.kernel.as_ref().unwrap()).contains("6.12.4-arch1-1"));
    assert_eq!(pre.initrds[0], post.initrds[0], "one copy of the microcode");
    assert_eq!(s(141).kernel, pre.kernel);
    assert!(pre.readonly && pre.options.ends_with(snapshot::OVERLAY_PARAM));

    // Taken before Catnip was set up: listed, with the reason.
    let old = s(131);
    assert_eq!(old.unavailable.as_deref(), Some("no initramfs was captured for 6.11.9-arch1-1"));
    assert_eq!((old.kernel.as_ref(), old.initrds.len()), (None, 0));

    // Two kernels, two initramfs images, one microcode.
    assert_eq!(w.store().usage().0, 5);
    assert_eq!(w.store().captures().len(), 2);

    // Nothing changed: the manifest stays, and no backup is made.
    let again = w.sync(1024);
    assert!(again.lines.iter().any(|l| l.ends_with("snapshots.toml: unchanged")), "{:#?}", again.lines);
    assert!(!w.root.join("esp/EFI/catnip/snapshots.toml.bak").exists());

    // Snapper deletes the old snapshots: their kernel goes from the store.
    for n in [131, 141, 142] {
        fs::remove_dir_all(w.root.join(format!("snapshots/{n}"))).unwrap();
    }
    w.sync(1024);
    assert_eq!(w.manifest().snapshots.len(), 1);
    assert!(w.root.join("esp/EFI/catnip/snapshots.toml.bak").exists());
    let bak = fs::read_to_string(w.root.join("esp/EFI/catnip/snapshots.toml.bak")).unwrap();
    assert!(bak.contains("number = 142"));
    assert_eq!(w.store().usage().0, 3);
    assert_eq!(w.store().captures().len(), 1);
}

#[test]
fn the_budget_leaves_the_oldest_out() {
    let w = World::new("budget");
    // Kernels of 1.5 MiB: a budget of 4 MiB holds two.
    let big = 3 << 19;
    for (n, version) in [(10, "6.10.1-arch1-1"), (11, "6.11.1-arch1-1"), (12, "6.12.1-arch1-1")] {
        w.install(version, big);
        let mut log = Log { quiet: true, ..Log::default() };
        capture_all(&w.host(), &w.settings(1024), &mut log).unwrap();
        w.snapshot(n, "single", None, &format!("2026-12-{n} 08:00:00"), "", version);
    }
    let log = w.sync(4);
    assert_eq!(log.warnings, 1, "{:#?}", log.lines);
    assert!(log.lines.iter().any(|l| l.contains("1 older snapshot(s) left out")), "{:#?}", log.lines);
    let m = w.manifest();
    assert_eq!(m.snapshots.iter().map(|s| s.number).collect::<Vec<_>>(), [12, 11]);
    assert_eq!(w.store().captures().len(), 2);
}

#[test]
fn list_and_gc() {
    let w = World::new("list");
    let host = w.host();
    let mut log = Log { quiet: true, ..Log::default() };
    assert!(list(&host, &mut log).unwrap_err().contains("run `catnipctl snapshots sync`"));
    w.snapshot(5, "single", None, "2026-12-01 08:00:00", "first", "6.12.4-arch1-1");
    w.sync(1024);
    // A file left by a copy that was cut short, and one nothing names.
    let stray = format!("{}-vmlinuz-old", "0".repeat(64));
    fs::write(w.store().dir.join(&stray), "old").unwrap();
    let mut log = Log { quiet: true, ..Log::default() };
    list(&w.host(), &mut log).unwrap();
    let text = log.lines.join("\n");
    assert!(text.contains("Group \"root\" (snapper), attached to @default → \"arch\""), "{text}");
    assert!(text.contains("  No.  Date              Kind    Kernel          Description"), "{text}");
    assert!(text.contains("  5    2026-12-01"), "{text}");
    assert!(text.contains("6.12.4-arch1-1  first"), "{text}");
    gc(&w.host(), &mut log).unwrap();
    assert!(!w.store().has(&stray));
    assert_eq!(w.store().usage().0, 3);
}

#[test]
fn arguments() {
    let args = |list: &[&str]| list.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
    let o = Options::parse(&args(&["sync", "--esp=/efi", "--quiet"])).unwrap();
    assert_eq!(o.command, Command::Sync);
    assert_eq!(o.common, Common { esp: Some("/efi".into()), quiet: true, ..Common::default() });
    assert!(Options::parse(&args(&["prune"])).unwrap_err().contains("unknown subcommand"));
    assert!(Options::parse(&args(&[])).is_err());
    assert!(Options::parse(&args(&["gc", "--settings"])).unwrap_err().contains("needs a value"));
}

#[test]
fn the_esp_is_case_blind() {
    let w = World::new("case");
    fs::rename(w.root.join("esp/EFI/catnip"), w.root.join("esp/EFI/Catnip")).unwrap();
    let host = w.host();
    assert_eq!(host.on_esp(snapshot::PATH), w.root.join("esp/EFI/Catnip/snapshots.toml"));
    assert_eq!(host.store().unwrap().dir, w.root.join("esp/EFI/Catnip/store"));
    assert!(Path::new(&w.root.join("esp/EFI/Catnip/store")).is_dir());
}
