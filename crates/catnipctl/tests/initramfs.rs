//! The initramfs hooks of `initramfs/` (DESIGN.md, Booting a read-only
//! snapshot), run by `sh` with `mount`, `stat` and the initramfs' own
//! functions replaced by stubs that log what they are asked: what each
//! hook mounts where, and what it does to the snapshot's fstab.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

const FSTAB: &str =
    "# /dev/nvme0n1p2\nUUID=f00d / btrfs rw,subvol=/@ 0 0\nUUID=f00d /home btrfs rw,subvol=/@home 0 0\n";

/// Stubs common to both: every mount is logged; one of type `$FAIL` fails.
const STUBS: &str = r#"
log() { printf '%s\n' "$*" >>"$work/log"; }
mount() { log "mount $*"; [ "$2" != "$FAIL" ]; }
"#;

struct Run {
    work: PathBuf,
}

impl Run {
    fn new(name: &str) -> Self {
        let work = std::env::temp_dir().join(format!("catnip-initramfs-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&work);
        fs::create_dir_all(work.join("run")).unwrap();
        fs::create_dir_all(work.join("sysroot/etc")).unwrap();
        fs::write(work.join("sysroot/etc/fstab"), FSTAB).unwrap();
        Self { work }
    }

    /// Runs `script` after the stubs, with `env` set; returns the log, the
    /// paths of this run written as `W`.
    fn sh(&self, env: &[(&str, &str)], script: &str) -> String {
        let out = Command::new("sh")
            .arg("-c")
            .arg(format!("set -u\nwork='{}'\ncatnip_run=\"$work/run\"\n{STUBS}\n{script}", self.work.display()))
            .envs(env.iter().copied())
            .output()
            .expect("sh runs");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let log = fs::read_to_string(self.work.join("log")).unwrap_or_default();
        log.replace(&self.work.display().to_string(), "W")
    }

    fn fstab(&self) -> String {
        fs::read_to_string(self.work.join("sysroot/etc/fstab")).unwrap()
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.work);
    }
}

/// mkinitcpio's init, as far as the hook sees it.
fn mkinitcpio(run: &Run, env: &[(&str, &str)]) -> String {
    let hook = repo("initramfs/mkinitcpio/hooks/catnip-overlay");
    run.sh(
        env,
        &format!(
            r#"
getarg() {{ [ "$1" = catnip.overlay ] && printf '%s' "${{OVERLAY:-}}"; }}
msg() {{ log "msg $*"; }}
err() {{ log "err $*"; }}
# The lower layer is a mount of its own unless $UNMOUNTED.
stat() {{ if [ "$3" = "$catnip_run/lower" ] && [ -z "${{UNMOUNTED:-}}" ]; then echo 2; else echo 1; fi; }}
default_mount_handler() {{ log "handler rwopt=${{rwopt:-}} $1"; }}
mount_handler=default_mount_handler
rwopt=rw
FAIL=${{FAIL:-}}
. '{}'
run_hook
"$mount_handler" "$work/sysroot" || log "handler failed"
"#,
            hook.display()
        ),
    )
}

#[test]
fn mkinitcpio_overlays_a_snapshot() {
    let run = Run::new("mkinitcpio");
    let log = mkinitcpio(&run, &[("OVERLAY", "1")]);
    assert_eq!(
        log,
        "handler rwopt=ro W/run/lower\n\
         mount -t tmpfs -o mode=0755 catnip-rw W/run/rw\n\
         mount -t overlay -o lowerdir=W/run/lower,upperdir=W/run/rw/upper,workdir=W/run/rw/work catnip-overlay W/sysroot\n\
         msg :: catnip-overlay: / is a snapshot; changes to it are kept in memory until reboot\n"
    );
    assert_eq!(
        run.fstab(),
        "# /dev/nvme0n1p2\n# catnip-overlay: UUID=f00d / btrfs rw,subvol=/@ 0 0\nUUID=f00d /home btrfs rw,subvol=/@home 0 0\n"
    );
    assert!(run.work.join("run/rw/upper").is_dir() && !run.work.join("run/fstab").exists());
}

#[test]
fn mkinitcpio_leaves_other_boots_alone() {
    let run = Run::new("mkinitcpio-off");
    assert_eq!(mkinitcpio(&run, &[]), "handler rwopt=rw W/sysroot\n");
    assert_eq!(run.fstab(), FSTAB);
}

#[test]
fn mkinitcpio_falls_back_to_a_read_only_root() {
    let run = Run::new("mkinitcpio-fail");
    let log = mkinitcpio(&run, &[("OVERLAY", "1"), ("FAIL", "overlay")]);
    assert!(log.contains("err catnip-overlay: cannot set up the overlay"), "{log}");
    assert!(log.ends_with("mount --move W/run/lower W/sysroot\n"), "{log}");
    assert_eq!(run.fstab(), FSTAB);

    // The root did not mount at all: init's own error stands.
    let run = Run::new("mkinitcpio-none");
    let log = mkinitcpio(&run, &[("OVERLAY", "1"), ("UNMOUNTED", "1")]);
    assert_eq!(log, "handler rwopt=ro W/run/lower\nhandler failed\n");
}

/// dracut's pre-pivot stage, the root mounted on $NEWROOT.
fn dracut(run: &Run, env: &[(&str, &str)]) -> String {
    let hook = repo("initramfs/dracut/90catnip-overlay/catnip-overlay.sh");
    run.sh(
        env,
        &format!(
            r#"
getargbool() {{ [ "$2" = catnip.overlay ] && [ "${{OVERLAY:-}}" = 1 ]; }}
info() {{ log "info $*"; }}
warn() {{ log "warn $*"; }}
NEWROOT="$work/sysroot"
FAIL=${{FAIL:-}}
. '{}'
"#,
            hook.display()
        ),
    )
}

#[test]
fn dracut_overlays_a_snapshot() {
    let run = Run::new("dracut");
    let log = dracut(&run, &[("OVERLAY", "1")]);
    assert_eq!(
        log,
        "mount --move W/sysroot W/run/lower\n\
         mount -o remount,bind,ro W/run/lower\n\
         mount -t tmpfs -o mode=0755 catnip-rw W/run/rw\n\
         mount -t overlay -o lowerdir=W/run/lower,upperdir=W/run/rw/upper,workdir=W/run/rw/work catnip-overlay W/sysroot\n\
         info catnip-overlay: / is a snapshot; changes to it are kept in memory until reboot\n"
    );
    assert!(run.fstab().contains("# catnip-overlay: UUID=f00d / btrfs"));

    let run = Run::new("dracut-off");
    assert_eq!(dracut(&run, &[]), "");
    let run = Run::new("dracut-fail");
    let log = dracut(&run, &[("OVERLAY", "1"), ("FAIL", "overlay")]);
    assert!(log.ends_with("mount --move W/run/lower W/sysroot\n"), "{log}");
}

#[test]
fn the_hooks_parse() {
    for script in [
        "initramfs/mkinitcpio/hooks/catnip-overlay",
        "initramfs/mkinitcpio/install/catnip-overlay",
        "initramfs/mkinitcpio/install/sd-catnip-overlay",
        "initramfs/dracut/90catnip-overlay/module-setup.sh",
        "initramfs/dracut/90catnip-overlay/catnip-overlay.sh",
        "packaging/snapper/50-catnip",
    ] {
        let path = repo(script);
        let shell = if fs::read_to_string(&path).unwrap().starts_with("#!/bin/bash") { "bash" } else { "sh" };
        let out = Command::new(shell).arg("-n").arg(&path).output().unwrap();
        assert!(out.status.success(), "{script}: {}", String::from_utf8_lossy(&out.stderr));
    }
}
