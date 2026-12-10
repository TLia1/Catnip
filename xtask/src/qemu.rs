//! Booting the disk image in QEMU with OVMF.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};

use crate::Arch;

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

#[derive(Debug)]
pub struct Qemu {
    code: PathBuf,
    vars: PathBuf,
    disk: PathBuf,
    display: Display,
    extra: Vec<String>,
}

impl Qemu {
    /// Finds the firmware and prepares a fresh copy of its variable store
    /// next to the disk image, so every run starts from empty NVRAM.
    pub fn new(arch: Arch, disk: &Path, display: Display) -> Result<Self> {
        if arch != Arch::X86_64 {
            bail!(
                "running {} in QEMU arrives with M8 (AAVMF); `cargo xtask build --arch {}` works today",
                arch.name(),
                arch.name()
            );
        }
        let (code, vars_template) = find_ovmf()?;
        let vars = disk.with_extension("vars.fd");
        std::fs::copy(&vars_template, &vars)
            .with_context(|| format!("copying {} to {}", vars_template.display(), vars.display()))?;
        Ok(Self { code, vars, disk: disk.to_owned(), display, extra: Vec::new() })
    }

    pub fn extra_args(mut self, args: &[String]) -> Self {
        self.extra.extend_from_slice(args);
        self
    }

    pub fn command(&self) -> Result<Command> {
        let mut cmd = Command::new("qemu-system-x86_64");
        cmd.args(["-name", "Catnip", "-machine", "q35", "-m", "512M"]);
        if kvm_available() {
            cmd.args(["-accel", "kvm", "-cpu", "host"]);
        } else {
            cmd.args(["-accel", "tcg", "-cpu", "max"]);
        }
        cmd.arg("-drive").arg(drive("if=pflash,format=raw,unit=0,readonly=on,file=", &self.code));
        cmd.arg("-drive").arg(drive("if=pflash,format=raw,unit=1,file=", &self.vars));
        cmd.arg("-drive").arg(drive("if=none,id=disk0,format=raw,file=", &self.disk));
        cmd.args(["-device", "virtio-blk-pci,drive=disk0,bootindex=0"]);
        // No NIC: otherwise OVMF tries PXE and HTTP boot before giving up.
        cmd.args(["-nic", "none"]);
        cmd.args(["-serial", "stdio"]);
        match self.display {
            Display::Window => {}
            Display::Headless => {
                cmd.args(["-display", "none", "-vga", "none"]);
            }
            Display::Offscreen => {
                cmd.args(["-display", "none"]);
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
