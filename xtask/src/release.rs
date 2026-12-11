//! `cargo xtask release`: what a tagged release ships (DESIGN.md, Hygiene:
//! "Release binaries are built reproducibly in CI, and checksums are
//! published with each release").
//!
//! Both bootloaders and `catnipctl` (for the host's architecture) are
//! built with the release profile, with the paths of this checkout and of
//! the cargo home remapped so that the bytes do not depend on where the
//! build ran (and, for the PE images, no PDB and lld's `/Brepro`, so that
//! nothing in them comes from the clock or the target directory), and
//! copied to
//! `target/xtask/release/` with a `SHA256SUMS`
//! that `sha256sum -c` reads. `--check` builds everything again in another
//! target directory and fails unless every file is the same.

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use catnip_core::sha256;

use crate::{Arch, root, target_dir};

pub fn release(check: bool) -> Result<()> {
    let out = target_dir().join("xtask").join("release");
    let files = build_all(&target_dir())?;
    std::fs::create_dir_all(&out).with_context(|| format!("creating {}", out.display()))?;
    let mut sums = String::new();
    for (name, path) in &files {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        std::fs::write(out.join(name), &data)?;
        sums.push_str(&format!("{}  {name}\n", sha256::hex(&sha256::digest(&data))));
    }
    std::fs::write(out.join("SHA256SUMS"), &sums)?;
    eprint!("xtask: release in {}:\n{sums}", out.display());

    if check {
        let again = target_dir().join("xtask").join("release-check");
        eprintln!("xtask: building again in {} to check reproducibility", again.display());
        let files_again = build_all(&again)?;
        let mut differ = Vec::new();
        for ((name, a), (_, b)) in files.iter().zip(&files_again) {
            if std::fs::read(a)? != std::fs::read(b)? {
                differ.push(name.as_str());
            }
        }
        if !differ.is_empty() {
            bail!("not reproducible: {} differ between the two builds", differ.join(", "));
        }
        eprintln!("xtask: both builds are byte for byte the same");
    }
    Ok(())
}

/// Builds everything into `target`; returns each file's release name and
/// where it was built.
fn build_all(target: &Path) -> Result<Vec<(String, PathBuf)>> {
    let mut files = Vec::new();
    for arch in [Arch::X86_64, Arch::Aarch64] {
        // No PDB, whose record in the debug directory would carry a GUID
        // hashed from the target directory's paths, and a PE timestamp
        // hashed from the content.
        let flags = ["-Clink-arg=/DEBUG:NONE", "-Clink-arg=/Brepro"];
        cargo_release(target, &["--package", "catnip-efi", "--target", arch.triple()], &flags)?;
        let built = target.join(arch.triple()).join("release").join("catnip-efi.efi");
        crate::build::check_sbat(&built)?;
        files.push((arch.efi_name().to_owned(), built));
    }
    cargo_release(target, &["--package", "catnipctl"], &[])?;
    files.push((format!("catnipctl-{}-linux", std::env::consts::ARCH), target.join("release").join("catnipctl")));
    Ok(files)
}

fn cargo_release(target: &Path, args: &[&str], extra_flags: &[&str]) -> Result<()> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let cargo_home = std::env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".cargo")))
        .context("neither CARGO_HOME nor HOME is set")?;
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| Path::new(&home).join(".rustup")));
    // Flags separated by 0x1f, as CARGO_ENCODED_RUSTFLAGS takes them.
    let mut flags = vec![
        format!("--remap-path-prefix={}=/catnip", root().display()),
        format!("--remap-path-prefix={}=/cargo", cargo_home.display()),
    ];
    if let Some(rustup) = rustup_home {
        flags.push(format!("--remap-path-prefix={}=/rustup", rustup.display()));
    }
    flags.extend(extra_flags.iter().map(|f| (*f).to_owned()));
    eprintln!("xtask: cargo build --release {} (paths remapped)", args.join(" "));
    let status = Command::new(cargo)
        .args(["build", "--release", "--locked"])
        .args(args)
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_ENCODED_RUSTFLAGS", flags.join("\x1f"))
        .env("SOURCE_DATE_EPOCH", "0")
        .current_dir(root())
        .status()
        .context("running cargo")?;
    if !status.success() {
        bail!("`cargo build --release {}` failed ({status})", args.join(" "));
    }
    Ok(())
}
