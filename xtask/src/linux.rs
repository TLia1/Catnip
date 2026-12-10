//! Linux test fixtures: a kernel to boot, and two small initrds whose
//! `/init` (`tests/linux-init.rs`) reports what reached the kernel.
//!
//! The initrds mirror Arch's layout: an early archive in `/intel-ucode.img`
//! (where microcode would be) and the main one in `/initramfs-linux.img`.
//! Each carries a marker file, so the test sees both arrived, concatenated
//! in order, through LoadFile2.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::cpio::Cpio;
use crate::image::EspFile;
use crate::root;

/// Contents of the marker files, as `/init` prints them.
pub const EARLY_MARKER: &str = "early initrd from Catnip";
pub const MAIN_MARKER: &str = "main initrd from Catnip";

/// A kernel for the Linux boot test: `$CATNIP_TEST_KERNEL`, or the running
/// kernel's image where distributions put it readable by users.
pub fn find_kernel() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("CATNIP_TEST_KERNEL") {
        return Some(path.into());
    }
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").ok()?;
    let release = release.trim();
    [format!("/usr/lib/modules/{release}/vmlinuz"), format!("/boot/vmlinuz-{release}"), "/boot/vmlinuz-linux".into()]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| File::open(path).is_ok())
}

/// A kernel and its initrds, laid out on the ESP as Arch does.
pub struct LinuxFiles {
    pub files: Vec<EspFile>,
    /// `/vmlinuz-linux`.
    pub kernel: &'static str,
    /// The initrds in load order, as paths from the ESP root.
    pub initrds: Vec<&'static str>,
}

/// `kernel` at `/vmlinuz-linux` with `initramfs` (by default the two test
/// initrds) beside it.
pub fn esp_files(kernel: &Path, initramfs: Option<&Path>, out_dir: &Path) -> Result<LinuxFiles> {
    let kernel = std::fs::read(kernel).with_context(|| format!("reading the kernel {}", kernel.display()))?;
    let mut files = vec![("vmlinuz-linux".to_owned(), kernel)];
    let initrds = match initramfs {
        Some(path) => {
            let data = std::fs::read(path).with_context(|| format!("reading the initramfs {}", path.display()))?;
            files.push(("initramfs-linux.img".into(), data));
            vec!["/initramfs-linux.img"]
        }
        None => {
            let (early, main) = test_initrds(out_dir)?;
            files.push(("intel-ucode.img".into(), early));
            files.push(("initramfs-linux.img".into(), main));
            vec!["/intel-ucode.img", "/initramfs-linux.img"]
        }
    };
    Ok(LinuxFiles { files, kernel: "/vmlinuz-linux", initrds })
}

/// The early and main test initrds.
fn test_initrds(out_dir: &Path) -> Result<(Vec<u8>, Vec<u8>)> {
    let init = std::fs::read(build_init(out_dir)?)?;
    let early = Cpio::new().dir("catnip-test").file("catnip-test/early", 0o644, EARLY_MARKER.as_bytes()).finish();
    let main = Cpio::new()
        .dir("dev")
        .char_dev("dev/console", 0o600, 5, 1)
        .dir("proc")
        .file("init", 0o755, &init)
        .dir("catnip-test")
        .file("catnip-test/main", 0o644, MAIN_MARKER.as_bytes())
        .finish();
    Ok((early, main))
}

/// Compiles `tests/linux-init.rs` into a static x86_64 Linux binary.
fn build_init(out_dir: &Path) -> Result<PathBuf> {
    let source = root().join("tests/linux-init.rs");
    let out = out_dir.join("linux-init");
    let fresh = |out: &Path| -> Option<bool> {
        Some(std::fs::metadata(out).ok()?.modified().ok()? >= std::fs::metadata(&source).ok()?.modified().ok()?)
    };
    if fresh(&out) == Some(true) {
        return Ok(out);
    }
    eprintln!("xtask: building the test /init");
    // Run from the workspace so rustup picks the pinned toolchain.
    let status = Command::new("rustc")
        .args(["--edition", "2024", "--crate-name", "linux_init", "--target", "x86_64-unknown-linux-gnu"])
        .args(["-C", "opt-level=s", "-C", "panic=abort", "-C", "target-feature=+crt-static", "-C", "strip=symbols"])
        .arg("-o")
        .arg(&out)
        .arg(&source)
        .current_dir(root())
        .status()
        .context("running rustc")?;
    if !status.success() {
        bail!(
            "building {} failed ({status}). It links statically against glibc: \
             install your distribution's static libc (Arch: glibc; Debian: libc6-dev; Fedora: glibc-static)",
            source.display()
        );
    }
    Ok(out)
}
