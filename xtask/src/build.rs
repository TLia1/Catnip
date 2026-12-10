//! `cargo xtask build`: compile catnip-efi for UEFI and name it like the
//! installed file.

use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::{BuildArgs, cargo, out_dir, target_dir};

/// Size budget for the release binary (DESIGN.md, Repository layout).
const SIZE_BUDGET: u64 = 2 * 1024 * 1024;

/// Builds the bootloader and returns the path of `catnipx64.efi` (or
/// `catnipaa64.efi`).
pub fn build(args: &BuildArgs) -> Result<PathBuf> {
    let triple = args.arch.triple();
    let mut cargo_args = vec!["build", "--package", "catnip-efi", "--target", triple];
    if args.release {
        cargo_args.push("--release");
    }
    cargo(&cargo_args)?;

    let profile = if args.release { "release" } else { "debug" };
    let built = target_dir().join(triple).join(profile).join("catnip-efi.efi");
    let out = out_dir(args)?.join(args.arch.efi_name());
    std::fs::copy(&built, &out).with_context(|| format!("copying {} to {}", built.display(), out.display()))?;

    let size = std::fs::metadata(&out)?.len();
    eprintln!("xtask: built {} ({} KiB)", out.display(), size.div_ceil(1024));
    if args.release && size > SIZE_BUDGET {
        eprintln!("xtask: warning: over the {} MiB size budget", SIZE_BUDGET / (1024 * 1024));
    }
    Ok(out)
}
