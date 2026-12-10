//! `cargo xtask test`: host unit tests, a `no_std` build of the portable
//! crates for every UEFI target, and a QEMU boot smoke test.
//!
//! The smoke test is the M0 gate, automated for serial: boot the image
//! headless, wait for `CATNIP:EVENT ready`, send a key through the serial
//! console, and expect `CATNIP:EVENT poweroff` and a clean QEMU exit.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ExitCode, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::{Arch, BuildArgs, TestArgs, build, cargo, image, qemu};

/// OVMF under TCG (no KVM) can take a while to reach the boot manager.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const POWEROFF_TIMEOUT: Duration = Duration::from_secs(30);

pub fn run(args: &TestArgs) -> Result<ExitCode> {
    cargo(&["test", "--workspace"])?;
    for arch in [Arch::X86_64, Arch::Aarch64] {
        // Catches a stray `std` import in the crates that must stay no_std.
        cargo(&["build", "-p", "catnip-core", "-p", "catnip-ui", "--target", arch.triple()])?;
    }
    if args.no_qemu {
        eprintln!("xtask: skipping the QEMU smoke test (--no-qemu)");
    } else {
        smoke_test().context("QEMU smoke test")?;
    }
    eprintln!("xtask: all tests passed");
    Ok(ExitCode::SUCCESS)
}

fn smoke_test() -> Result<()> {
    let build_args = BuildArgs { release: false, arch: Arch::X86_64 };
    let efi = build::build(&build_args)?;
    let disk = image::write_disk_image(&efi, build_args.arch)?;
    let mut cmd = qemu::Qemu::new(build_args.arch, &disk, qemu::Display::Headless)?.command()?;
    let mut child =
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit()).spawn().context("starting QEMU")?;
    let mut guard = KillOnDrop(Some(&mut child));
    let result = drive(guard.child());
    if result.is_err() {
        guard.kill();
    }
    result
}

fn drive(child: &mut Child) -> Result<()> {
    let stdout = child.stdout.take().context("QEMU stdout")?;
    let lines = spawn_line_reader(stdout);
    let mut transcript = Vec::new();

    eprintln!("xtask: smoke: waiting for CATNIP:EVENT ready");
    expect(&lines, &mut transcript, "CATNIP:EVENT ready", READY_TIMEOUT)?;

    // A carriage return on serial reaches the firmware console as Enter.
    let mut stdin = child.stdin.take().context("QEMU stdin")?;
    stdin.write_all(b"\r").and_then(|()| stdin.flush()).context("sending a key over serial")?;

    expect(&lines, &mut transcript, "CATNIP:EVENT poweroff", POWEROFF_TIMEOUT)?;
    let status = wait_with_timeout(child, POWEROFF_TIMEOUT)?;
    if !status.success() {
        bail!("QEMU exited with {status}");
    }
    eprintln!("xtask: smoke: booted, drew the first screen, took a key and powered off");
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

fn expect(lines: &Receiver<String>, transcript: &mut Vec<String>, needle: &str, timeout: Duration) -> Result<()> {
    let deadline = Instant::now() + timeout;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match lines.recv_timeout(left) {
            Ok(line) => {
                let found = line.contains(needle);
                transcript.push(line);
                if found {
                    return Ok(());
                }
            }
            Err(RecvTimeoutError::Timeout) => {
                bail!("no `{needle}` within {}s\n{}", timeout.as_secs(), tail(transcript))
            }
            Err(RecvTimeoutError::Disconnected) => {
                bail!("QEMU closed serial before `{needle}`\n{}", tail(transcript))
            }
        }
    }
}

fn tail(transcript: &[String]) -> String {
    let start = transcript.len().saturating_sub(40);
    let mut out = String::from("--- last serial lines ---\n");
    for line in &transcript[start..] {
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn wait_with_timeout(child: &mut Child, timeout: Duration) -> Result<std::process::ExitStatus> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            bail!("QEMU still running {}s after power-off", timeout.as_secs());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Makes sure no QEMU outlives a failed or interrupted test.
struct KillOnDrop<'a>(Option<&'a mut Child>);

impl KillOnDrop<'_> {
    fn child(&mut self) -> &mut Child {
        self.0.as_deref_mut().expect("child taken")
    }

    fn kill(&mut self) {
        if let Some(child) = self.0.as_deref_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for KillOnDrop<'_> {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_deref_mut()
            && child.try_wait().ok().flatten().is_none()
        {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
