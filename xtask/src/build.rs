//! `cargo xtask build`: compile catnip-efi for UEFI and name it like the
//! installed file.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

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
    check_sbat(&built)?;
    let out = out_dir(args)?.join(args.arch.efi_name());
    std::fs::copy(&built, &out).with_context(|| format!("copying {} to {}", built.display(), out.display()))?;

    let size = std::fs::metadata(&out)?.len();
    eprintln!("xtask: built {} ({} KiB)", out.display(), size.div_ceil(1024));
    if args.release && size > SIZE_BUDGET {
        eprintln!("xtask: warning: over the {} MiB size budget", SIZE_BUDGET / (1024 * 1024));
    }
    Ok(out)
}

/// Fails unless the image has the `.sbat` section shim requires
/// (crates/catnip-efi/src/sbat.rs), readable and starting with the SBAT
/// header line.
pub fn check_sbat(efi: &Path) -> Result<()> {
    let data = std::fs::read(efi).with_context(|| format!("reading {}", efi.display()))?;
    let image = catnip_core::pe::parse(&data).map_err(|e| anyhow::anyhow!("{}: {e}", efi.display()))?;
    let Some(section) = image.section(".sbat") else {
        bail!("{} has no .sbat section: shim would refuse it", efi.display());
    };
    let start = section.offset as usize;
    let text = data.get(start..start + section.size as usize).context(".sbat runs past the end of the file")?;
    if !text.starts_with(b"sbat,1,") || !text.windows(7).any(|w| w == b"catnip,") {
        bail!("{}: .sbat does not hold the SBAT header and Catnip's line", efi.display());
    }
    Ok(())
}
