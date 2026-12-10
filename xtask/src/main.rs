//! `cargo xtask`: build Catnip, put it on a disk image and boot it in QEMU.
//!
//! ```text
//! cargo xtask build [--release] [--arch x86_64|aarch64]
//! cargo xtask run   [--release] [--headless] [--kernel PATH [--initrd PATH] [--cmdline TEXT]] [-- <extra qemu args>]
//! cargo xtask test  [--no-qemu]
//! cargo xtask lint
//! ```

#![forbid(unsafe_code)]

mod build;
mod cpio;
mod image;
mod linux;
mod qemu;
mod test;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, ValueEnum};

#[derive(Debug, Parser)]
#[command(name = "cargo xtask", about = "Build, image and run the Catnip bootloader")]
enum Cli {
    /// Build the bootloader (target/xtask/<arch>-<profile>/catnipx64.efi).
    Build(BuildArgs),
    /// Build, write a GPT disk image with a FAT32 ESP, and boot it in QEMU with OVMF.
    ///
    /// The firmware text console shows in the QEMU window and, with the log,
    /// on this terminal through the emulated serial port. Keys typed here
    /// reach the firmware too.
    Run(RunArgs),
    /// Host unit tests, a no_std build of the portable crates, and QEMU boot tests.
    Test(TestArgs),
    /// rustfmt check and Clippy (warnings denied) for the host and the UEFI target.
    Lint,
}

#[derive(Debug, Clone, Args)]
struct BuildArgs {
    /// Optimised build (lto, opt-level "s"): what ships.
    #[arg(long)]
    release: bool,
    #[arg(long, value_enum, default_value_t = Arch::X86_64)]
    arch: Arch,
}

#[derive(Debug, Args)]
struct RunArgs {
    #[command(flatten)]
    build: BuildArgs,
    /// No QEMU window: serial on this terminal only.
    #[arg(long)]
    headless: bool,
    /// A Linux kernel to put on the ESP as /vmlinuz-linux, which the
    /// built-in "Arch Linux" entry boots. Try /usr/lib/modules/$(uname -r)/vmlinuz.
    #[arg(long)]
    kernel: Option<PathBuf>,
    /// The initramfs for --kernel, put on the ESP as /initramfs-linux.img.
    /// By default, a test initramfs that prints the command line and the
    /// initrds it received, then powers off.
    #[arg(long, requires = "kernel")]
    initrd: Option<PathBuf>,
    /// The kernel command line for --kernel, written to /EFI/catnip/cmdline
    /// [default: console=tty0 console=ttyS0].
    #[arg(long, requires = "kernel")]
    cmdline: Option<String>,
    /// Extra arguments passed to QEMU as-is (after `--`).
    #[arg(last = true)]
    qemu_args: Vec<String>,
}

#[derive(Debug, Args)]
struct TestArgs {
    /// Skip the QEMU boot tests.
    #[arg(long)]
    no_qemu: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
enum Arch {
    #[value(name = "x86_64")]
    X86_64,
    #[value(name = "aarch64")]
    Aarch64,
}

impl Arch {
    fn triple(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64-unknown-uefi",
            Self::Aarch64 => "aarch64-unknown-uefi",
        }
    }

    /// The installed name, `/EFI/catnip/<name>`.
    fn efi_name(self) -> &'static str {
        match self {
            Self::X86_64 => "catnipx64.efi",
            Self::Aarch64 => "catnipaa64.efi",
        }
    }

    /// The removable-media path firmware boots without an NVRAM entry.
    fn removable_name(self) -> &'static str {
        match self {
            Self::X86_64 => "BOOTX64.EFI",
            Self::Aarch64 => "BOOTAA64.EFI",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::X86_64 => "x86_64",
            Self::Aarch64 => "aarch64",
        }
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(e) => {
            eprintln!("xtask: error: {e:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli {
        Cli::Build(args) => {
            build::build(&args)?;
            Ok(ExitCode::SUCCESS)
        }
        Cli::Run(args) => {
            let efi = build::build(&args.build)?;
            let mut files = image::catnip_files(&efi, args.build.arch)?;
            if let Some(kernel) = &args.kernel {
                let out = out_dir(&args.build)?;
                let cmdline = args.cmdline.as_deref().unwrap_or("console=tty0 console=ttyS0");
                files.extend(linux::esp_files(kernel, args.initrd.as_deref(), cmdline, &out)?);
            }
            let disk = image::write_disk_image(&efi, "disk.img", &files)?;
            let display = if args.headless { qemu::Display::Headless } else { qemu::Display::default_for_session() };
            let status = qemu::Qemu::new(args.build.arch, &disk, display)?
                .extra_args(&args.qemu_args)
                .command()?
                .status()
                .context("starting QEMU")?;
            Ok(exit_code(status))
        }
        Cli::Test(args) => test::run(&args),
        Cli::Lint => lint(),
    }
}

fn lint() -> Result<ExitCode> {
    cargo(&["fmt", "--all", "--check"])?;
    cargo(&["clippy", "--workspace", "--all-targets", "--", "-D", "warnings"])?;
    for arch in [Arch::X86_64, Arch::Aarch64] {
        cargo(&[
            "clippy",
            "-p",
            "catnip-core",
            "-p",
            "catnip-ui",
            "-p",
            "catnip-efi",
            "--target",
            arch.triple(),
            "--",
            "-D",
            "warnings",
        ])?;
    }
    eprintln!("xtask: lint passed");
    Ok(ExitCode::SUCCESS)
}

/// The workspace root (the parent of `xtask/`).
fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().expect("xtask lives inside the workspace")
}

fn target_dir() -> PathBuf {
    std::env::var_os("CARGO_TARGET_DIR").map_or_else(|| root().join("target"), PathBuf::from)
}

/// Where xtask puts what it makes: `target/xtask/<arch>-<profile>/`.
fn out_dir(args: &BuildArgs) -> Result<PathBuf> {
    let profile = if args.release { "release" } else { "debug" };
    let dir = target_dir().join("xtask").join(format!("{}-{profile}", args.arch.name()));
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

/// Runs `cargo <args>` in the workspace root, failing on a non-zero exit.
fn cargo(args: &[&str]) -> Result<()> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    eprintln!("xtask: cargo {}", args.join(" "));
    let status = Command::new(cargo).args(args).current_dir(root()).status().context("running cargo")?;
    if !status.success() {
        bail!("`cargo {}` failed ({status})", args.join(" "));
    }
    Ok(())
}

fn exit_code(status: std::process::ExitStatus) -> ExitCode {
    match status.code() {
        Some(0) => ExitCode::SUCCESS,
        Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        None => ExitCode::FAILURE,
    }
}
