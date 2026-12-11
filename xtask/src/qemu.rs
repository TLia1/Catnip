//! Booting the disk image in QEMU with OVMF (x86_64) or AAVMF (aarch64),
//! and with Secure Boot on: OVMF's Secure Boot build, the test key
//! enrolled in its variable store ([`crate::secureboot`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::Arch;
use crate::secureboot::{self, TestKey};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Display {
    /// QEMU's own window (GTK or SDL), plus serial on the terminal. The
    /// menu shows in graphics.
    Window,
    /// No window and no display adapter (`-vga none`): the firmware has no
    /// GOP, so the menu shows in text, on the terminal through serial.
    Headless,
    /// A display adapter but no window (`-display none`): the menu in
    /// graphics, for the tests to read back with QMP `screendump`.
    Offscreen,
}

impl Display {
    /// A window when there is a graphical session to open it in.
    pub fn default_for_session() -> Self {
        let has_gui = ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|s| !s.is_empty()));
        if has_gui {
            Self::Window
        } else {
            eprintln!("xtask: no graphical session found; running headless");
            Self::Headless
        }
    }
}

/// OVMF code + a vars template, as packaged by the main distributions.
/// Override with CATNIP_OVMF_CODE and CATNIP_OVMF_VARS.
const OVMF_X64: &[(&str, &str)] = &[
    // Arch Linux (edk2-ovmf)
    ("/usr/share/edk2/x64/OVMF_CODE.4m.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"),
    // Debian, Ubuntu (ovmf)
    ("/usr/share/OVMF/OVMF_CODE_4M.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
    ("/usr/share/OVMF/OVMF_CODE.fd", "/usr/share/OVMF/OVMF_VARS.fd"),
    // Fedora (edk2-ovmf)
    ("/usr/share/edk2/ovmf/OVMF_CODE.fd", "/usr/share/edk2/ovmf/OVMF_VARS.fd"),
    // openSUSE (qemu-ovmf-x86_64)
    ("/usr/share/qemu/ovmf-x86_64-4m-code.bin", "/usr/share/qemu/ovmf-x86_64-4m-vars.bin"),
    ("/usr/share/qemu/ovmf-x86_64-code.bin", "/usr/share/qemu/ovmf-x86_64-vars.bin"),
];

/// OVMF built with `SMM_REQUIRE`, for Secure Boot that the guest cannot
/// turn off, with its blank vars template. Override with
/// CATNIP_OVMF_SECBOOT_CODE (and CATNIP_OVMF_VARS).
const OVMF_X64_SECBOOT: &[(&str, &str)] = &[
    ("/usr/share/edk2/x64/OVMF_CODE.secboot.4m.fd", "/usr/share/edk2/x64/OVMF_VARS.4m.fd"),
    ("/usr/share/OVMF/OVMF_CODE_4M.secboot.fd", "/usr/share/OVMF/OVMF_VARS_4M.fd"),
    ("/usr/share/OVMF/OVMF_CODE.secboot.fd", "/usr/share/OVMF/OVMF_VARS.fd"),
    ("/usr/share/edk2/ovmf/OVMF_CODE.secboot.fd", "/usr/share/edk2/ovmf/OVMF_VARS.fd"),
];

/// AAVMF, padded to the 64 MiB the `virt` machine's flash takes.
/// Override with CATNIP_AAVMF_CODE and CATNIP_AAVMF_VARS.
const AAVMF: &[(&str, &str)] = &[
    // Arch Linux (edk2-aarch64)
    ("/usr/share/edk2/aarch64/QEMU_EFI.fd", "/usr/share/edk2/aarch64/QEMU_VARS.fd"),
    // Debian, Ubuntu (qemu-efi-aarch64)
    ("/usr/share/AAVMF/AAVMF_CODE.fd", "/usr/share/AAVMF/AAVMF_VARS.fd"),
    // Fedora (edk2-aarch64)
    ("/usr/share/edk2/aarch64/QEMU_EFI-pflash.raw", "/usr/share/edk2/aarch64/vars-template-pflash.raw"),
];

#[derive(Debug)]
pub struct Qemu {
    arch: Arch,
    code: PathBuf,
    vars: PathBuf,
    disk: PathBuf,
    display: Display,
    /// OVMF's SMM build, which needs the machine to have SMM.
    smm: bool,
    extra: Vec<String>,
}

impl Qemu {
    /// Finds the firmware and prepares a fresh copy of its variable store
    /// next to the disk image, so every run starts from empty NVRAM.
    pub fn new(arch: Arch, disk: &Path, display: Display) -> Result<Self> {
        let (code, vars_template) = match arch {
            Arch::X86_64 => find_ovmf()?,
            Arch::Aarch64 => find_aavmf()?,
        };
        let vars = disk.with_extension("vars.fd");
        std::fs::copy(&vars_template, &vars)
            .with_context(|| format!("copying {} to {}", vars_template.display(), vars.display()))?;
        Ok(Self { arch, code, vars, disk: disk.to_owned(), display, smm: false, extra: Vec::new() })
    }

    /// Secure Boot on: OVMF's SMM build when there is one, and `key`
    /// enrolled as PK, KEK and db, so the firmware starts only what `key`
    /// signed.
    pub fn secure_boot(mut self, key: &TestKey) -> Result<Self> {
        if self.arch != Arch::X86_64 {
            bail!("Secure Boot in QEMU is set up for x86_64 (OVMF) only");
        }
        if let Some((code, template)) = find_ovmf_secboot() {
            self.code = code;
            self.smm = true;
            std::fs::copy(&template, &self.vars)
                .with_context(|| format!("copying {} to {}", template.display(), self.vars.display()))?;
        } else {
            eprintln!("xtask: no OVMF Secure Boot (SMM) build found; enrolling the key in the plain one");
        }
        let store = std::fs::read(&self.vars).with_context(|| format!("reading {}", self.vars.display()))?;
        let enrolled = secureboot::enroll(&store, &key.cert).context("enrolling the test key")?;
        std::fs::write(&self.vars, enrolled).with_context(|| format!("writing {}", self.vars.display()))?;
        eprintln!("xtask: test key enrolled as PK, KEK and db in {}", self.vars.display());
        Ok(self)
    }

    #[must_use]
    pub fn extra_args(mut self, args: &[String]) -> Self {
        self.extra.extend_from_slice(args);
        self
    }

    pub fn command(&self) -> Result<Command> {
        let mut cmd = match self.arch {
            Arch::X86_64 => {
                let mut cmd = Command::new("qemu-system-x86_64");
                cmd.args(["-name", "Catnip", "-m", "512M"]);
                if self.smm {
                    // The SMM build keeps the variables where only SMM code,
                    // not the guest, can write them.
                    cmd.args(["-machine", "q35,smm=on"]);
                    cmd.args(["-global", "driver=cfi.pflash01,property=secure,value=on"]);
                    cmd.args(["-global", "ICH9-LPC.disable_s3=1"]);
                } else {
                    cmd.args(["-machine", "q35"]);
                }
                if kvm_available() {
                    cmd.args(["-accel", "kvm", "-cpu", "host"]);
                } else {
                    cmd.args(["-accel", "tcg", "-cpu", "max"]);
                }
                cmd
            }
            Arch::Aarch64 => {
                let mut cmd = Command::new("qemu-system-aarch64");
                cmd.args(["-name", "Catnip", "-m", "512M", "-machine", "virt"]);
                if kvm_available() && std::env::consts::ARCH == "aarch64" {
                    cmd.args(["-accel", "kvm", "-cpu", "host"]);
                } else {
                    cmd.args(["-accel", "tcg", "-cpu", "max"]);
                }
                cmd
            }
        };
        cmd.arg("-drive").arg(drive("if=pflash,format=raw,unit=0,readonly=on,file=", &self.code));
        cmd.arg("-drive").arg(drive("if=pflash,format=raw,unit=1,file=", &self.vars));
        cmd.arg("-drive").arg(drive("if=none,id=disk0,format=raw,file=", &self.disk));
        cmd.args(["-device", "virtio-blk-pci,drive=disk0,bootindex=0"]);
        // No NIC: otherwise OVMF tries PXE and HTTP boot before giving up.
        cmd.args(["-nic", "none"]);
        cmd.args(["-serial", "stdio"]);
        match (self.arch, self.display) {
            (Arch::X86_64, Display::Window) => {}
            (Arch::X86_64, Display::Headless) => {
                cmd.args(["-display", "none", "-vga", "none"]);
            }
            (Arch::X86_64, Display::Offscreen) => {
                cmd.args(["-display", "none"]);
            }
            // `virt` has no display adapter or keyboard unless asked.
            (Arch::Aarch64, Display::Headless) => {
                cmd.args(["-display", "none"]);
            }
            (Arch::Aarch64, display) => {
                cmd.args(["-device", "ramfb", "-device", "qemu-xhci", "-device", "usb-kbd"]);
                if display == Display::Offscreen {
                    cmd.args(["-display", "none"]);
                }
            }
        }
        cmd.args(&self.extra);
        eprintln!("xtask: {}", render(&cmd));
        Ok(cmd)
    }
}

fn find_ovmf() -> Result<(PathBuf, PathBuf)> {
    if let (Some(code), Some(vars)) = (std::env::var_os("CATNIP_OVMF_CODE"), std::env::var_os("CATNIP_OVMF_VARS")) {
        return Ok((code.into(), vars.into()));
    }
    for (code, vars) in OVMF_X64 {
        if Path::new(code).is_file() && Path::new(vars).is_file() {
            return Ok((code.into(), vars.into()));
        }
    }
    let tried: Vec<_> = OVMF_X64.iter().map(|(c, _)| format!("  {c}")).collect();
    bail!(
        "OVMF firmware not found. Install your distribution's OVMF/edk2-ovmf package, \
         or set CATNIP_OVMF_CODE and CATNIP_OVMF_VARS. Looked for:\n{}",
        tried.join("\n")
    )
}

fn find_ovmf_secboot() -> Option<(PathBuf, PathBuf)> {
    if let Some(code) = std::env::var_os("CATNIP_OVMF_SECBOOT_CODE") {
        let vars = std::env::var_os("CATNIP_OVMF_VARS")?;
        return Some((code.into(), vars.into()));
    }
    OVMF_X64_SECBOOT
        .iter()
        .find(|(code, vars)| Path::new(code).is_file() && Path::new(vars).is_file())
        .map(|(code, vars)| (code.into(), vars.into()))
}

fn find_aavmf() -> Result<(PathBuf, PathBuf)> {
    if let (Some(code), Some(vars)) = (std::env::var_os("CATNIP_AAVMF_CODE"), std::env::var_os("CATNIP_AAVMF_VARS")) {
        return Ok((code.into(), vars.into()));
    }
    for (code, vars) in AAVMF {
        if Path::new(code).is_file() && Path::new(vars).is_file() {
            return Ok((code.into(), vars.into()));
        }
    }
    let tried: Vec<_> = AAVMF.iter().map(|(c, _)| format!("  {c}")).collect();
    bail!(
        "AAVMF firmware not found. Install your distribution's edk2-aarch64/qemu-efi-aarch64 package, \
         or set CATNIP_AAVMF_CODE and CATNIP_AAVMF_VARS. Looked for:\n{}",
        tried.join("\n")
    )
}

/// Whether QEMU and the firmware for `arch` are installed, for tests
/// that skip without them.
pub fn available(arch: Arch) -> Result<(), String> {
    let program = match arch {
        Arch::X86_64 => "qemu-system-x86_64",
        Arch::Aarch64 => "qemu-system-aarch64",
    };
    if Command::new(program).arg("--version").output().is_err() {
        return Err(format!("{program} is not installed"));
    }
    let firmware = match arch {
        Arch::X86_64 => find_ovmf(),
        Arch::Aarch64 => find_aavmf(),
    };
    firmware.map(|_| ()).map_err(|e| format!("{e:#}"))
}

pub fn kvm_available() -> bool {
    std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm").is_ok()
}

/// `prefix` + `path`, with commas doubled as QEMU's option syntax requires.
fn drive(prefix: &str, path: &Path) -> OsString {
    let mut s = OsString::from(prefix);
    s.push(path.as_os_str().to_string_lossy().replace(',', ",,"));
    s
}

fn render(cmd: &Command) -> String {
    let mut parts = vec![cmd.get_program().to_string_lossy().into_owned()];
    parts.extend(cmd.get_args().map(|a| a.to_string_lossy().into_owned()));
    parts.join(" ")
}
