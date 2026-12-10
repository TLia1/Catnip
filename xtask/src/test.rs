//! `cargo xtask test`: host unit tests, a `no_std` build of the portable
//! crates for every UEFI target, and QEMU boot tests driven over serial.
//!
//! Catnip prints `CATNIP:EVENT …` lines on serial (`ready`, `select`, `boot`,
//! `boot-failed`); the tests wait for them and type keys back through the
//! serial console, where OVMF's terminal driver turns VT100 sequences into
//! key presses.
//!
//! - **Menu**: a kernel that is not an EFI image fails to load and shows the
//!   error dialog; a key returns to the menu; "Windows Boot Manager" (a copy
//!   of Catnip) is chainloaded and comes up; it shuts the machine down.
//! - **Linux** (when a kernel is found): the "Arch Linux" entry boots a real
//!   kernel whose test `/init` prints the command line and both initrds'
//!   markers, then powers off. This is the M1 gate in QEMU.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::{Arch, BuildArgs, TestArgs, build, cargo, image, linux, out_dir, qemu};

/// OVMF under TCG (no KVM) can take a while to reach the boot manager.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// From pressing Enter to the test init's output, kernel boot included.
const LINUX_TIMEOUT: Duration = Duration::from_secs(180);

/// VT100 cursor-down, as a serial terminal sends it.
const DOWN: &[u8] = b"\x1b[B";
const ENTER: &[u8] = b"\r";

pub fn run(args: &TestArgs) -> Result<ExitCode> {
    cargo(&["test", "--workspace"])?;
    for arch in [Arch::X86_64, Arch::Aarch64] {
        // Catches a stray `std` import in the crates that must stay no_std.
        cargo(&["build", "-p", "catnip-core", "-p", "catnip-ui", "--target", arch.triple()])?;
    }
    if args.no_qemu {
        eprintln!("xtask: skipping the QEMU tests (--no-qemu)");
    } else {
        let build_args = BuildArgs { release: false, arch: Arch::X86_64 };
        let efi = build::build(&build_args)?;
        menu_test(&efi).context("QEMU menu test")?;
        match linux::find_kernel() {
            Some(kernel) => linux_test(&efi, &kernel, &build_args).context("QEMU Linux boot test")?,
            None => eprintln!(
                "xtask: skipping the Linux boot test: no readable kernel found (set CATNIP_TEST_KERNEL to one)"
            ),
        }
    }
    eprintln!("xtask: all tests passed");
    Ok(ExitCode::SUCCESS)
}

fn menu_test(efi: &std::path::Path) -> Result<()> {
    let catnip = std::fs::read(efi)?;
    let mut files = image::catnip_files(efi, Arch::X86_64)?;
    // Not an EFI image: LoadImage must refuse it.
    files.push(("vmlinuz-linux".into(), b"not a kernel".to_vec()));
    files.push(("initramfs-linux.img".into(), b"not an initramfs".to_vec()));
    // Stands in for Windows: chainloading it starts a second Catnip.
    files.push(("EFI/Microsoft/Boot/bootmgfw.efi".into(), catnip));
    let disk = image::write_disk_image(efi, "disk-menu.img", &files)?;
    let mut vm = Vm::start(&disk)?;

    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    for want in [r"image=\EFI\BOOT\BOOTX64.EFI", "entries=linux,auto-windows,", ",reboot,shutdown", "default=linux"] {
        if !ready.contains(want) {
            bail!("unexpected menu, wanted `{want}` in: {ready}");
        }
    }

    eprintln!("xtask: menu: booting the broken kernel");
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=linux", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT boot-failed id=linux", STEP_TIMEOUT)?;
    vm.send(b"x")?; // dismisses the error dialog

    eprintln!("xtask: menu: chainloading \"Windows\"");
    vm.select("auto-windows")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=auto-windows", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    if !ready.contains(r"image=\EFI\Microsoft\Boot\bootmgfw.efi") {
        bail!("the chainloaded image does not know where it came from: {ready}");
    }

    eprintln!("xtask: menu: shutting down from the chainloaded Catnip");
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: menu: error dialog, chainload and shutdown work");
    Ok(())
}

fn linux_test(efi: &std::path::Path, kernel: &std::path::Path, build_args: &BuildArgs) -> Result<()> {
    eprintln!("xtask: linux: booting {}", kernel.display());
    // `quiet` keeps kernel messages from landing in the middle of /init's lines.
    let cmdline = "console=ttyS0 quiet catnip.test=m1 rootflags=subvol=@ panic=-1";
    let mut files = image::catnip_files(efi, Arch::X86_64)?;
    files.extend(linux::esp_files(kernel, None, cmdline, &out_dir(build_args)?)?);
    let disk = image::write_disk_image(efi, "disk-linux.img", &files)?;
    let mut vm = Vm::start(&disk)?;

    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    if !ready.contains("default=linux") {
        bail!("the Arch Linux entry is not the default: {ready}");
    }
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=linux", STEP_TIMEOUT)?;

    let got = vm.expect("CATNIP-INIT cmdline=", LINUX_TIMEOUT)?;
    let got = got.split_once("CATNIP-INIT cmdline=").map_or("", |(_, rest)| rest.trim());
    if got != cmdline {
        bail!("the kernel got the command line `{got}`, not `{cmdline}`");
    }
    let early = vm.expect("CATNIP-INIT early=", STEP_TIMEOUT)?;
    if !early.contains(linux::EARLY_MARKER) {
        bail!("the first initrd did not arrive: {early}");
    }
    let main = vm.expect("CATNIP-INIT main=", STEP_TIMEOUT)?;
    if !main.contains(linux::MAIN_MARKER) {
        bail!("the second initrd did not arrive: {main}");
    }
    vm.expect("CATNIP-INIT poweroff", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: linux: the kernel got the command line and both initrds");
    Ok(())
}

/// A headless QEMU, its serial console on our stdin/stdout. Killed on drop
/// if still running, so no QEMU outlives a failed or interrupted test.
struct Vm {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    transcript: Vec<String>,
}

impl Vm {
    fn start(disk: &std::path::Path) -> Result<Self> {
        let mut cmd = qemu::Qemu::new(Arch::X86_64, disk, qemu::Display::Headless)?.command()?;
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .context("starting QEMU")?;
        let stdin = child.stdin.take().context("QEMU stdin")?;
        let stdout = child.stdout.take().context("QEMU stdout")?;
        Ok(Self { child, stdin, lines: spawn_line_reader(stdout), transcript: Vec::new() })
    }

    fn send(&mut self, keys: &[u8]) -> Result<()> {
        self.stdin.write_all(keys).and_then(|()| self.stdin.flush()).context("typing on serial")
    }

    /// Waits for a serial line containing `needle` and returns it.
    fn expect(&mut self, needle: &str, timeout: Duration) -> Result<String> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.lines.recv_timeout(left) {
                Ok(line) => {
                    let found = line.contains(needle);
                    self.transcript.push(line.clone());
                    if found {
                        return Ok(line);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    bail!("no `{needle}` within {}s\n{}", timeout.as_secs(), self.tail())
                }
                Err(RecvTimeoutError::Disconnected) => {
                    bail!("QEMU closed serial before `{needle}`\n{}", self.tail())
                }
            }
        }
    }

    /// Presses Down until the entry `id` is selected.
    fn select(&mut self, id: &str) -> Result<()> {
        for _ in 0..16 {
            self.send(DOWN)?;
            let line = self.expect("CATNIP:EVENT select id=", STEP_TIMEOUT)?;
            if line.trim_end().ends_with(&format!("id={id}")) {
                return Ok(());
            }
        }
        bail!("never reached entry `{id}`\n{}", self.tail())
    }

    /// Waits for QEMU to exit on its own, successfully (a power-off).
    fn expect_clean_exit(&mut self) -> Result<()> {
        let deadline = Instant::now() + STEP_TIMEOUT;
        loop {
            if let Some(status) = self.child.try_wait()? {
                return check_exit(status);
            }
            if Instant::now() >= deadline {
                bail!("QEMU still running {}s after power-off\n{}", STEP_TIMEOUT.as_secs(), self.tail());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn tail(&self) -> String {
        let start = self.transcript.len().saturating_sub(40);
        let mut out = String::from("--- last serial lines ---\n");
        for line in &self.transcript[start..] {
            out.push_str(line);
            out.push('\n');
        }
        out
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        if self.child.try_wait().ok().flatten().is_none() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn check_exit(status: ExitStatus) -> Result<()> {
    if !status.success() {
        bail!("QEMU exited with {status}");
    }
    Ok(())
}

fn spawn_line_reader(stdout: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut buf = Vec::new();
        // Serial carries the firmware console's escape codes and may not be
        // UTF-8; split on '\n' and decode lossily.
        while reader.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
            if tx.send(String::from_utf8_lossy(&buf).trim_end().to_owned()).is_err() {
                break;
            }
            buf.clear();
        }
    });
    rx
}
