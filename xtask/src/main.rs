//! `cargo xtask`: build Catnip, put it on a disk image and boot it in QEMU.
//!
//! ```text
//! cargo xtask build   [--release] [--arch x86_64|aarch64]
//! cargo xtask run     [--release] [--arch x86_64|aarch64] [--headless] [--secureboot] [--config FILE]
//!                     [--kernel PATH [--initrd PATH] [--cmdline TEXT]] [-- <extra qemu args>]
//! cargo xtask test    [--no-qemu | TEST…]
//! cargo xtask release [--check]
//! cargo xtask lint
//! cargo xtask fuzz  [--time SECS] [TARGET…]
//! cargo xtask fonts [--sans FILE] [--mono FILE]
//! ```

#![forbid(unsafe_code)]

mod build;
mod cpio;
mod fonts;
mod image;
mod linux;
mod pe;
mod qemu;
mod release;
mod secureboot;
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
    /// The menu shows in graphics in the QEMU window; the log, and the
    /// firmware text console, on this terminal through the emulated serial
    /// port. Keys typed here reach the firmware too.
    Run(RunArgs),
    /// Host unit tests, a no_std build of the portable crates, and QEMU boot tests.
    Test(TestArgs),
    /// Build what a release ships, for both architectures, reproducibly,
    /// with SHA256SUMS (target/xtask/release/).
    Release(ReleaseArgs),
    /// rustfmt check and Clippy (warnings denied) for the host and the UEFI target.
    Lint,
    /// Fuzz the parsers (fuzz/fuzz_targets) with cargo-fuzz.
    ///
    /// Needs a nightly toolchain (`rustup toolchain install nightly`) and
    /// `cargo install cargo-fuzz`. New inputs go to fuzz/corpus/<target>,
    /// crashes to fuzz/artifacts/<target>.
    Fuzz(FuzzArgs),
    /// Remake the embedded fonts in assets/fonts from fonts installed here.
    ///
    /// Subsets Inter and Noto Sans Mono to the characters a boot menu
    /// shows, with their kerning, and rasterises the bitmap fallback font.
    Fonts(FontsArgs),
}

#[derive(Debug, Args)]
struct FontsArgs {
    /// Inter, as a collection with every weight (Arch: inter-font).
    #[arg(long, default_value_os_t = fonts::default_sans())]
    sans: PathBuf,
    /// The face of --sans to use for text.
    #[arg(long, default_value_t = 0)]
    sans_index: u32,
    /// The face of --sans to use for titles and the selection.
    #[arg(long, default_value_t = 12)]
    bold_index: u32,
    /// Noto Sans Mono Regular (Arch: noto-fonts).
    #[arg(long, default_value_os_t = fonts::default_mono())]
    mono: PathBuf,
}

#[derive(Debug, Args)]
struct ReleaseArgs {
    /// Build everything a second time in another target directory and
    /// fail unless the bytes are the same.
    #[arg(long)]
    check: bool,
}

#[derive(Debug, Args)]
struct FuzzArgs {
    /// Seconds to fuzz each target.
    #[arg(long, default_value_t = 30)]
    time: u64,
    /// The targets to run [default: all].
    targets: Vec<String>,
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
    /// No QEMU window and no display adapter: without a GOP the menu is in
    /// text, here on this terminal through serial.
    #[arg(long)]
    headless: bool,
    /// Secure Boot on: OVMF's Secure Boot build with a test key enrolled
    /// as PK, KEK and db, and Catnip (and an unsigned --kernel) signed with
    /// it. Anything else unsigned on the ESP is refused by the firmware.
    #[arg(long)]
    secureboot: bool,
    /// The catnip.toml to put on the ESP. By default, one that turns on the
    /// serial log and, with --kernel, adds an entry for the kernel.
    #[arg(long)]
    config: Option<PathBuf>,
    /// A Linux kernel to put on the ESP as /vmlinuz-linux, with a "linux"
    /// entry for it in the default catnip.toml.
    /// Try /usr/lib/modules/$(uname -r)/vmlinuz.
    #[arg(long)]
    kernel: Option<PathBuf>,
    /// The initramfs for --kernel, put on the ESP as /initramfs-linux.img.
    /// By default, a test initramfs that prints the command line and the
    /// initrds it received, then powers off.
    #[arg(long, requires = "kernel")]
    initrd: Option<PathBuf>,
    /// The kernel command line for --kernel, the entry's `options`
    /// [default: console=tty0 console=ttyS0].
    #[arg(long, requires = "kernel", conflicts_with = "config")]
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
    /// Run only these QEMU tests, and not the host tests
    /// (menu, safe-mode, persistence, graphics, theme, linux, editor,
    /// snapshots, lockdown, secureboot, tpm, aarch64).
    #[arg(conflicts_with = "no_qemu")]
    tests: Vec<String>,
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
            let key = if args.secureboot { Some(secureboot::test_key(&secureboot_dir())?) } else { None };
            let mut files = image::catnip_files(&efi, args.build.arch)?;
            if let Some(key) = &key {
                let signed = secureboot::sign(&std::fs::read(&efi)?, key, &out_dir(&args.build)?)?;
                for (_, data) in &mut files {
                    data.clone_from(&signed);
                }
                eprintln!("xtask: Catnip signed with the test key");
            }
            let mut config = match &args.config {
                Some(path) => {
                    let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
                    check_config(path, &text);
                    text
                }
                None => DEV_CONFIG.to_owned(),
            };
            if let Some(kernel) = &args.kernel {
                let mut linux = linux::esp_files(kernel, args.initrd.as_deref(), &out_dir(&args.build)?)?;
                if args.config.is_none() {
                    let cmdline = args.cmdline.as_deref().unwrap_or("console=tty0 console=ttyS0");
                    config.push_str(&linux_entry(&linux, cmdline));
                }
                if let Some(key) = &key
                    && let Some((_, data)) = linux
                        .files
                        .iter_mut()
                        .find(|(path, _)| path.trim_start_matches('/') == linux.kernel.trim_start_matches('/'))
                {
                    match secureboot::sign(data, key, &out_dir(&args.build)?) {
                        Ok(signed) => {
                            *data = signed;
                            eprintln!("xtask: the kernel signed with the test key");
                        }
                        Err(e) => eprintln!("xtask: the kernel stays as it is ({e:#}): the firmware will refuse it"),
                    }
                }
                files.extend(linux.files);
            }
            files.push(("EFI/catnip/catnip.toml".into(), config.into_bytes()));
            let disk = image::write_disk_image(&efi, "disk.img", &files, None)?;
            let display = if args.headless { qemu::Display::Headless } else { qemu::Display::default_for_session() };
            let mut vm = qemu::Qemu::new(args.build.arch, &disk, display)?;
            if let Some(key) = &key {
                vm = vm.secure_boot(key)?;
            }
            let status = vm.extra_args(&args.qemu_args).command()?.status().context("starting QEMU")?;
            Ok(exit_code(status))
        }
        Cli::Test(args) => test::run(&args),
        Cli::Release(args) => {
            release::release(args.check)?;
            Ok(ExitCode::SUCCESS)
        }
        Cli::Lint => lint(),
        Cli::Fuzz(args) => fuzz(&args),
        Cli::Fonts(args) => {
            fonts::run(&args)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Runs each fuzz target for `args.time` seconds, from its seeds and the
/// corpus earlier runs left.
fn fuzz(args: &FuzzArgs) -> Result<ExitCode> {
    let dir = root().join("fuzz");
    let mut targets = args.targets.clone();
    if targets.is_empty() {
        for entry in std::fs::read_dir(dir.join("fuzz_targets")).context("listing fuzz/fuzz_targets")? {
            let path = entry?.path();
            if let Some(name) =
                path.file_stem().and_then(|s| s.to_str()).filter(|_| path.extension() == Some("rs".as_ref()))
            {
                targets.push(name.to_owned());
            }
        }
        targets.sort();
    }
    // Through rustup's `cargo` proxy, not the pinned one running xtask:
    // only the proxy understands `+nightly`.
    let nightly_cargo = || {
        let mut cmd = Command::new("cargo");
        cmd.arg("+nightly").current_dir(&dir);
        for var in ["CARGO", "RUSTC", "RUSTDOC", "RUSTUP_TOOLCHAIN"] {
            cmd.env_remove(var);
        }
        cmd
    };
    let found = nightly_cargo().args(["fuzz", "--version"]).output().is_ok_and(|out| out.status.success());
    if !found {
        bail!(
            "cargo-fuzz with a nightly toolchain is needed: rustup toolchain install nightly && cargo install cargo-fuzz"
        );
    }
    for target in &targets {
        let corpus = dir.join("corpus").join(target);
        std::fs::create_dir_all(&corpus).with_context(|| format!("creating {}", corpus.display()))?;
        eprintln!("xtask: fuzzing {target} for {} s", args.time);
        let status = nightly_cargo()
            .args(["fuzz", "run", target])
            .arg(&corpus)
            .arg(dir.join("seeds").join(target))
            .arg("--")
            .arg(format!("-max_total_time={}", args.time))
            .status()
            .context("running cargo fuzz")?;
        if !status.success() {
            bail!("fuzz target {target} failed ({status}); the input is in fuzz/artifacts/{target}");
        }
    }
    eprintln!("xtask: fuzzed {} for {} s each", targets.join(", "), args.time);
    Ok(ExitCode::SUCCESS)
}

/// The `catnip.toml` of `cargo xtask run` without --config.
const DEV_CONFIG: &str = "\
# Written by `cargo xtask run`; pass --config FILE to boot with your own.

[boot]
timeout = 10

[debug]
serial = true
";

/// An `[[entry]]` booting the kernel from --kernel.
fn linux_entry(linux: &linux::LinuxFiles, cmdline: &str) -> String {
    let initrds: Vec<String> = linux.initrds.iter().map(|p| toml_string(p)).collect();
    format!(
        "\n[[entry]]\nid = \"linux\"\ntitle = \"Linux (--kernel)\"\nkernel = {}\ninitrd = [{}]\noptions = {}\n",
        toml_string(linux.kernel),
        initrds.join(", "),
        toml_string(cmdline)
    )
}

/// `text` as a TOML basic string.
fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Prints what Catnip will say about `text`, before booting it.
fn check_config(path: &Path, text: &str) {
    let loaded = catnip_core::config::load(text);
    if loaded.safe_mode {
        eprintln!("xtask: {} has errors: Catnip will start in safe mode", path.display());
    }
    for problem in &loaded.problems {
        let at = problem.pos.map(|pos| format!(":{pos}")).unwrap_or_default();
        eprintln!("xtask: {}{at}: {}", path.display(), problem.message);
    }
}

fn lint() -> Result<ExitCode> {
    cargo(&["fmt", "--all", "--check"])?;
    // The fuzz crate is a workspace of its own, which `cargo fmt --all` skips.
    let mut targets: Vec<PathBuf> = std::fs::read_dir(root().join("fuzz/fuzz_targets"))
        .context("listing fuzz/fuzz_targets")?
        .map(|entry| entry.map(|e| e.path()))
        .collect::<Result<_, _>>()?;
    targets.sort();
    eprintln!("xtask: rustfmt --check fuzz/fuzz_targets/*.rs");
    let status = Command::new("rustfmt")
        .args(["--edition", "2024", "--check"])
        .args(&targets)
        .current_dir(root())
        .status()
        .context("running rustfmt")?;
    if !status.success() {
        bail!("the fuzz targets need formatting: rustfmt --edition 2024 fuzz/fuzz_targets/*.rs");
    }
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

/// Where the Secure Boot test key lives: made once, kept across runs.
fn secureboot_dir() -> PathBuf {
    target_dir().join("xtask").join("secureboot")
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

#[cfg(test)]
mod tests {
    use super::*;
    use catnip_core::entry::EntryKind;

    #[test]
    fn generated_config_is_valid() {
        let linux = linux::LinuxFiles {
            files: Vec::new(),
            kernel: "/vmlinuz-linux",
            initrds: vec!["/intel-ucode.img", "/initramfs-linux.img"],
        };
        let cmdline = "root=\"LABEL=a b\" path=C:\\x\ttab";
        let loaded = catnip_core::config::load(&format!("{DEV_CONFIG}{}", linux_entry(&linux, cmdline)));
        assert!(loaded.problems.is_empty(), "{:?}", loaded.problems);
        let EntryKind::Linux { cmdline: got, initrds, .. } = &loaded.config.entries[0].entry.kind else {
            panic!("not a Linux entry");
        };
        assert_eq!(got, cmdline);
        assert_eq!(initrds.len(), 2);
    }
}
