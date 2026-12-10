//! `cargo xtask test`: host unit tests, a `no_std` build of the portable
//! crates for every UEFI target, and QEMU boot tests driven over serial.
//!
//! Each disk carries a `catnip.toml` with `debug.test_events`, so Catnip
//! prints `CATNIP:EVENT …` lines on serial (`problem`, `ready`, `select`,
//! `boot`, `boot-failed`); the tests wait for them and type keys back
//! through the serial console, where OVMF's terminal driver turns VT100
//! sequences into key presses. Copies of Catnip stand in for Windows, a UKI
//! and a kernel: chainloading one starts another Catnip, whose `ready`
//! event says where it was loaded from and with which options.
//!
//! - **Menu**: manual entries (one a sub-entry with a hotkey), BLS entries
//!   (one deduplicated, one out of tries, one broken), a UKI, an entry on an
//!   XBOOTLDR partition, Windows, a hidden EFI shell. A kernel that is not
//!   an EFI image fails to load and shows the error dialog; then the UKI,
//!   the XBOOTLDR entry (with its options) and "Windows" are chainloaded in
//!   turn, and the last Catnip shuts the machine down.
//! - **Safe mode**: a `catnip.toml` with a syntax error still gets its
//!   `[debug]` settings, reports the error with line and column, and the
//!   discovered default boots when the countdown ends.
//! - **Linux** (when a kernel is found): a hidden menu boots the BLS entry
//!   chosen by a `default` glob without a key press; the kernel's test
//!   `/init` prints the command line (from two `options` lines) and both
//!   initrds' markers, then powers off.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::image::EspFile;
use crate::{Arch, BuildArgs, TestArgs, build, cargo, image, linux, out_dir, pe, qemu};

/// OVMF under TCG (no KVM) can take a while to reach the boot manager.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// From pressing Enter to the test init's output, kernel boot included.
const LINUX_TIMEOUT: Duration = Duration::from_secs(180);

/// VT100 cursor-down, as a serial terminal sends it.
const DOWN: &[u8] = b"\x1b[B";
const ENTER: &[u8] = b"\r";

/// What every test configuration starts with.
const DEBUG: &str = "[debug]\nserial = true\ntest_events = true\n";
const CONFIG_PATH: &str = "EFI/catnip/catnip.toml";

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
        safe_mode_test(&efi).context("QEMU safe-mode test")?;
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

const MENU_CONFIG: &str = r#"
[boot]
timeout = -1
default = "broken"

[discovery]
hide = ["auto-efi-*shell*"]

[[entry]]
id = "broken"
title = "Broken kernel"
kernel = "/vmlinuz-broken"
initrd = "/initramfs-broken.img"
options = "quiet"

[[entry]]
id = "broken-rescue"
parent = "broken"
title = "Broken kernel (rescue)"
options = "systemd.unit=rescue.target"
hotkey = "r"
"#;

fn menu_test(efi: &Path) -> Result<()> {
    let catnip = std::fs::read(efi)?;
    let uki = pe::add_sections(
        &catnip,
        &[
            (".osrel", b"NAME=\"Catnip UKI\"\nID=catnip\nVERSION_ID=2\n"),
            (".uname", b"6.99.0-catnip"),
            (".cmdline", b"catnip.test=uki-embedded"),
            (".linux", b"not a kernel: the firmware runs Catnip instead"),
        ],
    )?;
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(files(&[
        (CONFIG_PATH, format!("{DEBUG}{MENU_CONFIG}").as_bytes()),
        // Not an EFI image: LoadImage must refuse it.
        ("vmlinuz-broken", b"not a kernel"),
        ("initramfs-broken.img", b"not an initramfs"),
        // Boots what the manual entry boots: dropped.
        ("loader/entries/arch.conf", b"title Duplicate\nlinux /vmlinuz-broken\ninitrd /initramfs-broken.img\n"),
        // Out of tries: listed after everything but the tools.
        ("loader/entries/bad+0-3.conf", b"title Out of tries\nlinux /vmlinuz-broken\n"),
        // Nothing to boot: a problem.
        ("loader/entries/notes.conf", b"title Notes\n"),
        ("EFI/Linux/catnip-uki.efi", &uki),
        // Stands in for Windows.
        ("EFI/Microsoft/Boot/bootmgfw.efi", &catnip),
        // Hidden by `discovery.hide`.
        ("EFI/tools/shellx64.efi", b"an EFI shell"),
    ]));
    let xbootldr = files(&[
        ("catnip.efi", &catnip),
        ("loader/entries/xbl.conf", b"title On XBOOTLDR\nlinux /catnip.efi\noptions catnip.test=xbootldr\n"),
        // For the Catnip started from here, which takes this for its ESP.
        (CONFIG_PATH, format!("{DEBUG}[boot]\ntimeout = -1\n").as_bytes()),
    ]);
    let disk = image::write_disk_image(efi, "disk-menu.img", &esp, Some(&xbootldr))?;
    let mut vm = Vm::start(&disk)?;

    vm.expect("CATNIP:EVENT problem warning /loader/entries/notes.conf: has no `linux`", READY_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(
        &ready,
        &[
            r"image=\EFI\BOOT\BOOTX64.EFI",
            "config=problems",
            "entries=broken,broken-rescue,catnip-uki.efi,xbl,auto-windows,bad,",
            ",reboot,shutdown",
            "default=broken",
        ],
    )?;

    eprintln!("xtask: menu: booting the broken kernel by its sub-entry's hotkey");
    vm.send(b"r")?;
    vm.expect("CATNIP:EVENT boot id=broken-rescue", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT boot-failed id=broken-rescue", STEP_TIMEOUT)?;
    vm.send(b"x")?; // dismisses the error dialog

    eprintln!("xtask: menu: chainloading the UKI");
    vm.select("catnip-uki.efi")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=catnip-uki.efi", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &[r"image=\EFI\Linux\catnip-uki.efi", "default=broken"])?;

    eprintln!("xtask: menu: booting the entry on XBOOTLDR");
    vm.select("xbl")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=xbl", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(
        &ready,
        &[
            r"image=\catnip.efi",
            "config=ok",
            "entries=xbl,auto-windows,auto-efi-tools-shellx64,",
            "options=catnip.test=xbootldr",
        ],
    )?;

    eprintln!("xtask: menu: chainloading \"Windows\" from the ESP");
    vm.select("auto-windows")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=auto-windows", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &[r"image=\EFI\Microsoft\Boot\bootmgfw.efi"])?;

    eprintln!("xtask: menu: shutting down from the last Catnip");
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: menu: config, BLS, UKI, XBOOTLDR, hotkey, error dialog, chainload and shutdown work");
    Ok(())
}

fn safe_mode_test(efi: &Path) -> Result<()> {
    let catnip = std::fs::read(efi)?;
    // `[debug]` comes before the error, so it still applies.
    let config = format!(
        "{DEBUG}\n[boot]\ntimeout = -1\n\n[[entry]]\nid = \"x\"\ntitle = \"no closing quote\nkernel = \"/k\"\n"
    );
    let bad_line = config.lines().position(|l| l.starts_with("title")).context("no title line")? + 1;
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(files(&[(CONFIG_PATH, config.as_bytes()), ("EFI/Microsoft/Boot/bootmgfw.efi", &catnip)]));
    let disk = image::write_disk_image(efi, "disk-safe-mode.img", &esp, None)?;
    let mut vm = Vm::start(&disk)?;

    let problem = vm.expect("CATNIP:EVENT problem", READY_TIMEOUT)?;
    expect_in(&problem, &[&format!("problem error catnip.toml:{bad_line}:")])?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    // Built-in defaults: no manual entry, a 5 s countdown to the first entry.
    expect_in(&ready, &["config=safe-mode", "entries=auto-windows,", "default=auto-windows"])?;
    eprintln!("xtask: safe mode: waiting for the countdown");
    vm.expect("CATNIP:EVENT boot id=auto-windows", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    vm.send(b"x")?; // stops the second countdown
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: safe mode: the error has its line, [debug] applies, the countdown boots the default");
    Ok(())
}

fn linux_test(efi: &Path, kernel: &Path, build_args: &BuildArgs) -> Result<()> {
    eprintln!("xtask: linux: booting {}", kernel.display());
    // `quiet` keeps kernel messages from landing in the middle of /init's lines.
    let options = ["console=ttyS0 quiet", "catnip.test=m2 rootflags=subvol=@ panic=-1"];
    let linux = linux::esp_files(kernel, None, &out_dir(build_args)?)?;
    let mut entry = format!("title Arch Linux\nversion 6.99\nlinux {}\n", linux.kernel);
    for initrd in &linux.initrds {
        entry.push_str(&format!("initrd {initrd}\n"));
    }
    for line in options {
        entry.push_str(&format!("options {line}\n"));
    }
    let config = format!("{DEBUG}\n[boot]\nmenu = \"hidden\"\ndefault = \"arch*\"\n");
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(linux.files);
    esp.extend(files(&[
        (CONFIG_PATH, config.as_bytes()),
        ("loader/entries/arch.conf", entry.as_bytes()),
        // Sorts first; `default` must still pick the Arch entry.
        ("loader/entries/aaa.conf", b"sort-key aaa\nlinux /vmlinuz-missing\n"),
    ]));
    let disk = image::write_disk_image(efi, "disk-linux.img", &esp, None)?;
    let mut vm = Vm::start(&disk)?;

    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["config=ok", "entries=aaa,arch,", "default=arch"])?;
    // The menu is hidden: no key, and Catnip boots the default by itself.
    vm.expect("CATNIP:EVENT boot id=arch", STEP_TIMEOUT)?;

    let cmdline = options.join(" ");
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
    eprintln!("xtask: linux: the hidden menu booted the BLS entry; the kernel got its command line and both initrds");
    Ok(())
}

/// ESP files from borrowed paths and contents.
fn files(list: &[(&str, &[u8])]) -> Vec<EspFile> {
    list.iter().map(|(path, data)| ((*path).to_owned(), data.to_vec())).collect()
}

/// Fails unless `line` contains every one of `wanted`.
fn expect_in(line: &str, wanted: &[&str]) -> Result<()> {
    for want in wanted {
        if !line.contains(want) {
            bail!("wanted `{want}` in: {line}");
        }
    }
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
    fn start(disk: &Path) -> Result<Self> {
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
