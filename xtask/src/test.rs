//! `cargo xtask test`: host unit tests, a `no_std` build of the portable
//! crates for every UEFI target, and QEMU boot tests driven over serial.
//!
//! Each disk carries a `catnip.toml` with `debug.test_events`, so Catnip
//! prints `CATNIP:EVENT …` lines on serial (`problem`, `ready`, `theme`,
//! `display`, `frame`, `key`, `select`, `editor`, `editor-warnings`,
//! `editor-cancel`, `boot`, `boot-failed`, `set-default`, `override`,
//! `override-saved`, `boot-count`); the tests wait for them and type keys back
//! through the serial console, where OVMF's terminal driver turns VT100
//! sequences and control codes into key presses. Copies of Catnip stand in
//! for Windows, a UKI and a kernel: chainloading one starts another Catnip,
//! whose `ready` event says where it was loaded from and with which options.
//!
//! The menu and Linux tests run with a display adapter, so the menu is in
//! graphics; the safe-mode and editor tests without one (`-vga none`), so
//! it is in text.
//!
//! - **Menu**: manual entries (one a sub-entry with a hotkey), BLS entries
//!   (one deduplicated, one out of tries, one broken), a UKI, an entry on an
//!   XBOOTLDR partition, Windows, a hidden EFI shell. In the editor, the
//!   broken entry gets a typo flagged and undone, a name completed with
//!   Tab, a preset chip, and its kernel path fixed behind Ctrl+P, then boots: a
//!   Catnip comes up with the edited options. There, a kernel that is not
//!   an EFI image fails to load and shows the error dialog; then the UKI
//!   (with an edited command line), the XBOOTLDR entry (after an edit
//!   thrown away with Esc) and "Windows" are chainloaded in turn, and the
//!   last Catnip shuts the machine down. The display is set to the mode
//!   `display.resolution` names.
//! - **Graphics**, M4's gate, on a release build: at the display's native
//!   size (1920x1080, then 2560x1600 with a 1.5 scale), the first frame
//!   comes within 300 ms of Catnip starting, and at 1920x1080 every key's
//!   frame within 16 ms (checked with KVM; under TCG, and for 2560x1600's
//!   full-screen redraws, the times are reported). QMP `screendump` checks
//!   the frame: its size, the background, and the selection moving down a
//!   row on Down.
//! - **Theme**, M5's: a theme on the ESP extends the bundled grid, and
//!   `[theme_overrides]` recolours it. The arrows move through the grid in
//!   two dimensions and down into the tools' row and back, and a
//!   screenshot shows the override's accent. A theme with a syntax error is
//!   reported with its line and replaced by the built-in default.
//! - **Persistence**, M7's in QEMU: chainloaded Catnips share one NVRAM.
//!   `@saved` follows the entry booted last, `d` sets `LoaderEntryDefault`
//!   (which wins over it), and a command line saved with Ctrl+S reaches
//!   the next boots unedited. A boot-counted BLS entry is renamed before
//!   it boots, which the test checks on the disk image.
//! - **Safe mode**: a `catnip.toml` with a syntax error still gets its
//!   `[debug]` settings, reports the error with line and column, and the
//!   discovered default boots when the countdown ends.
//! - **Linux** (when a kernel is found): a hidden menu boots the BLS entry
//!   chosen by a `default` glob without a key press, and without setting up
//!   graphics; the kernel's test
//!   `/init` prints the command line (from two `options` lines) and both
//!   initrds' markers, then powers off.
//! - **Editor** (when a kernel is found), M3's gate: an entry whose
//!   `root=PARTUUID=` has a typo gets a warning naming the partition it
//!   probably meant; the typo is fixed in the editor, the warning goes, and
//!   the kernel boots with the fixed line.
//! - **Snapshots** (when a kernel is found), M6's gate in QEMU: the built
//!   `catnipctl` captures the installed kernel and initramfs into the
//!   store, as the pacman hook does before an update, and the update then
//!   replaces both on the ESP (the same kernel under a bumped version, an
//!   initramfs with another marker). `catnipctl snapshots sync` lists a
//!   snapper tree whose snapshots hold one version or the other, or one
//!   never captured. In the menu, `s` opens the list: the pre/post pair
//!   shares a row, the uncaptured snapshot cannot boot, and the snapshot
//!   taken before the update boots with the kernel and initramfs it had
//!   (the old marker), its subvolume and `catnip.overlay=1`.
//! - **Lockdown**, M8: with `editor.mode = "password"`, `e` asks for the
//!   password; a wrong one makes the prompt wait a second (keys typed
//!   meanwhile are dropped), the right one opens the editor, and the edited
//!   entry boots. The next boot asks again. Nothing typed at the prompt
//!   reaches the serial log.
//! - **Secure Boot**, M8: OVMF's Secure Boot build with a test key
//!   enrolled as PK, KEK and db, and Catnip signed with it. The editor is
//!   off by default, an unsigned image is refused with the error dialog, a
//!   signed "kernel" boots with any command line (the relaxed policy), and
//!   a Catnip with `secure_boot.policy = "strict"` hides its Linux entries
//!   and boots a signed UKI.
//! - **TPM**, M8: without a TPM, `LoaderTpm2ActivePcrBanks` is `0` and
//!   nothing is measured. With `swtpm` installed, a software TPM 2.0: the
//!   configuration is measured into PCR 5 and the command line handed to a
//!   kernel into PCR 12, each with the SHA-256 the test computes.
//! - **aarch64**, M8, when `qemu-system-aarch64` and AAVMF are installed:
//!   the aarch64 build comes up on QEMU's `virt` machine, chainloads a
//!   copy of itself, and shuts the machine down.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, ChildStdin, ExitCode, ExitStatus, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

use crate::image::EspFile;
use crate::{Arch, BuildArgs, TestArgs, build, cargo, image, linux, out_dir, pe, qemu, target_dir};

/// OVMF under TCG (no KVM) can take a while to reach the boot manager.
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const STEP_TIMEOUT: Duration = Duration::from_secs(30);
/// From pressing Enter to the test init's output, kernel boot included.
const LINUX_TIMEOUT: Duration = Duration::from_secs(180);

/// VT100 keys, as a serial terminal sends them.
const DOWN: &[u8] = b"\x1b[B";
const UP: &[u8] = b"\x1b[A";
const LEFT: &[u8] = b"\x1b[D";
const RIGHT: &[u8] = b"\x1b[C";
const ESC: &[u8] = b"\x1b";
const ENTER: &[u8] = b"\r";
const TAB: &[u8] = b"\t";
const BACKSPACE: &[u8] = b"\x08";
/// Ctrl and a letter arrive as control codes.
/// Ctrl+P, the editor's other key for F2: OVMF builds decode F2's escape
/// sequence differently (some split `ESC O Q` into three keys), while a
/// control code reads the same everywhere.
const CTRL_P: &[u8] = b"\x10";
const CTRL_S: &[u8] = b"\x13";
const CTRL_U: &[u8] = b"\x15";
const CTRL_W: &[u8] = b"\x17";

/// DESIGN.md, Performance targets.
const FIRST_FRAME_US: u64 = 300_000;
const KEY_FRAME_US: u64 = 16_000;
const MAX_EFI_SIZE: u64 = 2 * 1024 * 1024;

/// What every test configuration starts with.
const DEBUG: &str = "[debug]\nserial = true\ntest_events = true\n";
const CONFIG_PATH: &str = "EFI/catnip/catnip.toml";

/// The QEMU tests, by the names `cargo xtask test NAME…` takes.
const QEMU_TESTS: &[&str] = &[
    "menu",
    "safe-mode",
    "persistence",
    "graphics",
    "theme",
    "linux",
    "editor",
    "snapshots",
    "lockdown",
    "secureboot",
    "tpm",
    "aarch64",
];

pub fn run(args: &TestArgs) -> Result<ExitCode> {
    for name in &args.tests {
        if !QEMU_TESTS.contains(&name.as_str()) {
            bail!("no QEMU test `{name}`; there are: {}", QEMU_TESTS.join(", "));
        }
    }
    // Naming tests skips everything else.
    let all = args.tests.is_empty();
    let wanted = |name: &str| all || args.tests.iter().any(|t| t == name);
    if all {
        cargo(&["test", "--workspace"])?;
        for arch in [Arch::X86_64, Arch::Aarch64] {
            // Catches a stray `std` import in the crates that must stay no_std.
            cargo(&["build", "-p", "catnip-core", "-p", "catnip-ui", "--target", arch.triple()])?;
        }
    }
    if args.no_qemu {
        eprintln!("xtask: skipping the QEMU tests (--no-qemu)");
        return Ok(ExitCode::SUCCESS);
    }
    let build_args = BuildArgs { release: false, arch: Arch::X86_64 };
    let efi = build::build(&build_args)?;
    if wanted("menu") {
        menu_test(&efi).context("QEMU menu test")?;
    }
    if wanted("safe-mode") {
        safe_mode_test(&efi).context("QEMU safe-mode test")?;
    }
    if wanted("persistence") {
        persistence_test(&efi).context("QEMU persistence test")?;
    }
    if wanted("graphics") {
        graphics_test().context("QEMU graphics test")?;
    }
    if wanted("theme") {
        theme_test(&efi).context("QEMU theme test")?;
    }
    if wanted("lockdown") {
        lockdown_test(&efi).context("QEMU lockdown test")?;
    }
    if wanted("secureboot") {
        secureboot_test(&efi).context("QEMU Secure Boot test")?;
    }
    if wanted("tpm") {
        tpm_test(&efi).context("QEMU TPM test")?;
    }
    if wanted("aarch64") {
        match qemu::available(Arch::Aarch64) {
            Ok(()) => aarch64_test().context("QEMU aarch64 test")?,
            Err(why) => eprintln!("xtask: skipping the aarch64 test: {why}"),
        }
    }
    if wanted("linux") || wanted("editor") || wanted("snapshots") {
        match linux::find_kernel() {
            Some(kernel) => {
                if wanted("linux") {
                    linux_test(&efi, &kernel, &build_args).context("QEMU Linux boot test")?;
                }
                if wanted("editor") {
                    editor_test(&efi, &kernel, &build_args).context("QEMU editor test")?;
                }
                if wanted("snapshots") {
                    snapshots_test(&efi, &kernel, &build_args).context("QEMU snapshots test")?;
                }
            }
            None => eprintln!(
                "xtask: skipping the Linux boot, editor and snapshots tests: no readable kernel found \
                 (set CATNIP_TEST_KERNEL to one)"
            ),
        }
    }
    eprintln!("xtask: {} passed", if all { "all tests" } else { "the tests named" });
    Ok(ExitCode::SUCCESS)
}

const MENU_CONFIG: &str = r#"
[boot]
timeout = -1
default = "broken"

[display]
resolution = "1024x768"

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
    let mut vm = Vm::start(&disk, qemu::Display::Offscreen)?;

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
    vm.expect("CATNIP:EVENT display graphics 1024x768", STEP_TIMEOUT)?;

    eprintln!("xtask: menu: editing the broken entry: a typo, Tab completion, a chip, the kernel path");
    vm.send(b"e")?;
    vm.expect("CATNIP:EVENT editor id=broken line=quiet", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT editor-warnings none", STEP_TIMEOUT)?;
    vm.send(b" nomodset")?;
    vm.expect("CATNIP:EVENT editor-warnings 1: `nomodset`: did you mean `nomodeset`?", STEP_TIMEOUT)?;
    vm.send(CTRL_W)?;
    vm.expect("CATNIP:EVENT editor-warnings none", STEP_TIMEOUT)?;
    vm.send(b"nomod")?;
    vm.send(TAB)?; // completes `nomodeset`
    vm.expect("CATNIP:EVENT key Tab", STEP_TIMEOUT)?;
    vm.send(TAB)?; // nothing more to complete: on to the chips
    vm.send(RIGHT)?;
    vm.send(b" ")?; // systemd.unit=rescue.target
    vm.expect("CATNIP:EVENT key Space", STEP_TIMEOUT)?;
    // Ctrl+P (F2) shows the paths; from the chips, Up three times reaches
    // the kernel.
    vm.send(CTRL_P)?;
    vm.expect("CATNIP:EVENT key Ctrl+P", STEP_TIMEOUT)?;
    for _ in 0..3 {
        vm.send(UP)?;
    }
    vm.send(CTRL_U)?;
    vm.send(b"/EFI/catnip/catnipx64.efi")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=broken edited", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(
        &ready,
        &[r"image=\EFI\catnip\catnipx64.efi", "default=broken", "options=quiet nomodeset systemd.unit=rescue.target"],
    )?;

    eprintln!("xtask: menu: booting the broken kernel by its sub-entry's hotkey");
    vm.send(b"r")?;
    vm.expect("CATNIP:EVENT boot id=broken-rescue", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT boot-failed id=broken-rescue", STEP_TIMEOUT)?;
    vm.send(b"x")?; // dismisses the error dialog

    eprintln!("xtask: menu: chainloading the UKI with an edited command line");
    vm.select("catnip-uki.efi")?;
    vm.send(b"e")?;
    vm.expect("CATNIP:EVENT editor id=catnip-uki.efi line=catnip.test=uki-embedded", STEP_TIMEOUT)?;
    vm.send(CTRL_U)?;
    vm.send(b"catnip.test=uki-edited")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=catnip-uki.efi edited", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &[r"image=\EFI\Linux\catnip-uki.efi", "default=broken", "options=catnip.test=uki-edited"])?;

    eprintln!("xtask: menu: booting the entry on XBOOTLDR, after an edit thrown away");
    vm.select("xbl")?;
    vm.send(b"e")?;
    vm.expect("CATNIP:EVENT editor id=xbl line=catnip.test=xbootldr", STEP_TIMEOUT)?;
    vm.send(BACKSPACE)?;
    vm.expect("CATNIP:EVENT editor-warnings", STEP_TIMEOUT)?;
    // With an edit on screen, the first Esc only asks.
    vm.send(ESC)?;
    vm.expect("CATNIP:EVENT key Esc", STEP_TIMEOUT)?;
    vm.send(ESC)?;
    vm.expect("CATNIP:EVENT editor-cancel id=xbl", STEP_TIMEOUT)?;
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
    eprintln!("xtask: menu: config, BLS, UKI, XBOOTLDR, editor, hotkey, error dialog, chainload and shutdown work");
    Ok(())
}

const PERSISTENCE_CONFIG: &str = r#"
[boot]
timeout = -1
default = "@saved"
counting = true

[discovery]
hide = ["auto-*"]

[[entry]]
id = "first"
title = "First"
efi = "/EFI/test/a.efi"
"#;

/// M7, as far as QEMU goes: what one boot leaves in NVRAM, the next
/// reads. Copies of Catnip chainload each other within one QEMU, so they
/// share its variable store: `@saved` follows the entry booted last, `d`
/// sets `LoaderEntryDefault`, which wins over it, and a command line saved
/// with Ctrl+S is used by later boots without the editor. Booting a
/// boot-counted BLS entry renames its file, which is checked on the disk
/// image afterwards.
fn persistence_test(efi: &Path) -> Result<()> {
    let catnip = std::fs::read(efi)?;
    let uki = pe::add_sections(
        &catnip,
        &[(".osrel", b"NAME=\"Catnip UKI\"\nID=catnip\n"), (".cmdline", b"catnip.test=embedded"), (".linux", b"-")],
    )?;
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(files(&[
        (CONFIG_PATH, format!("{DEBUG}{PERSISTENCE_CONFIG}").as_bytes()),
        ("EFI/test/a.efi", &catnip),
        ("EFI/test/b.efi", &catnip),
        ("loader/entries/counted+3-0.conf", b"title Counted\nlinux /EFI/test/b.efi\noptions catnip.test=counted\n"),
        ("EFI/Linux/catnip-uki.efi", &uki),
    ]));
    let disk = image::write_disk_image(efi, "disk-persistence.img", &esp, None)?;
    let mut vm = Vm::start(&disk, qemu::Display::Headless)?;

    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["entries=first,catnip-uki.efi,counted,", "default=first", "default-from=config"])?;
    eprintln!("xtask: persistence: booting the boot-counted entry");
    vm.select("counted")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=counted", STEP_TIMEOUT)?;
    vm.expect(
        r"CATNIP:EVENT boot-count from=\loader\entries\counted+3-0.conf to=\loader\entries\counted+2-1.conf",
        STEP_TIMEOUT,
    )?;

    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(
        &ready,
        &[r"image=\EFI\test\b.efi", "default=counted", "default-from=config", "options=catnip.test=counted"],
    )?;
    eprintln!("xtask: persistence: @saved chose it; now `d` on the UKI, and a command line saved for it");
    vm.press_to(UP, "catnip-uki.efi")?;
    vm.send(b"d")?;
    vm.expect("CATNIP:EVENT set-default id=catnip-uki.efi", STEP_TIMEOUT)?;
    vm.send(b"e")?;
    vm.expect("CATNIP:EVENT editor id=catnip-uki.efi line=catnip.test=embedded", STEP_TIMEOUT)?;
    vm.send(CTRL_U)?;
    vm.send(b"catnip.test=saved")?;
    vm.send(CTRL_S)?;
    vm.expect("CATNIP:EVENT override-saved id=catnip-uki.efi line=catnip.test=saved", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT boot id=catnip-uki.efi edited", STEP_TIMEOUT)?;

    vm.expect("CATNIP:EVENT override id=catnip-uki.efi line=catnip.test=saved", READY_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(
        &ready,
        &[
            r"image=\EFI\Linux\catnip-uki.efi",
            "default=catnip-uki.efi",
            "default-from=efi",
            "options=catnip.test=saved",
        ],
    )?;
    eprintln!("xtask: persistence: LoaderEntryDefault won; booting it again, unedited");
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=catnip-uki.efi", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["default=catnip-uki.efi", "options=catnip.test=saved"])?;
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;

    let names = image::esp_dir(&disk, "loader/entries")?;
    if names != ["counted+2-1.conf"] {
        bail!("after one counted boot, /loader/entries holds {names:?}, not counted+2-1.conf");
    }
    eprintln!("xtask: persistence: @saved, `d`, a saved command line and the boot-counting rename all persist");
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
    let mut vm = Vm::start(&disk, qemu::Display::Headless)?;

    let problem = vm.expect("CATNIP:EVENT problem", READY_TIMEOUT)?;
    expect_in(&problem, &[&format!("problem error catnip.toml:{bad_line}:")])?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    // Built-in defaults: no manual entry, a 5 s countdown to the first entry.
    expect_in(&ready, &["config=safe-mode", "entries=auto-windows,", "default=auto-windows"])?;
    vm.expect("CATNIP:EVENT display text", STEP_TIMEOUT)?;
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
    let mut vm = Vm::start(&disk, qemu::Display::Offscreen)?;

    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["config=ok", "entries=aaa,arch,", "default=arch"])?;
    // The menu is hidden: no key, and Catnip boots the default by itself,
    // without setting up a display it would not use.
    vm.expect("CATNIP:EVENT boot id=arch", STEP_TIMEOUT)?;
    if vm.saw("CATNIP:EVENT display") {
        bail!("the hidden menu set up the display before booting\n{}", vm.tail());
    }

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

/// M3's gate: a broken `root=` is fixed in the editor and booted.
fn editor_test(efi: &Path, kernel: &Path, build_args: &BuildArgs) -> Result<()> {
    eprintln!("xtask: editor: fixing a broken root= and booting {}", kernel.display());
    let root = image::ROOT_PARTUUID.to_string();
    // One hex digit off, as a hand-copied PARTUUID might be.
    let typo = format!("{}f", &root[..root.len() - 1]);
    let broken = format!("console=ttyS0 quiet panic=-1 root=PARTUUID={typo} rw");
    let fixed = format!("console=ttyS0 quiet panic=-1 root=PARTUUID={root} rw");
    let linux = linux::esp_files(kernel, None, &out_dir(build_args)?)?;
    let initrds: Vec<String> = linux.initrds.iter().map(|i| format!("\"{i}\"")).collect();
    let config = format!(
        "{DEBUG}\n[boot]\ntimeout = -1\n\n[[entry]]\nid = \"arch\"\ntitle = \"Arch Linux\"\nkernel = \"{}\"\ninitrd = [{}]\noptions = \"{broken}\"\n",
        linux.kernel,
        initrds.join(", ")
    );
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(linux.files);
    esp.extend(files(&[(CONFIG_PATH, config.as_bytes())]));
    let disk = image::write_disk_image(efi, "disk-editor.img", &esp, None)?;
    let mut vm = Vm::start(&disk, qemu::Display::Headless)?;

    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["config=ok", "entries=arch,", "default=arch"])?;
    vm.expect("CATNIP:EVENT display text", STEP_TIMEOUT)?;
    vm.send(b"e")?;
    vm.expect(&format!("CATNIP:EVENT editor id=arch line={broken}"), STEP_TIMEOUT)?;
    vm.expect(
        &format!(
            "CATNIP:EVENT editor-warnings 1: `root=`: the firmware sees no partition with PARTUUID {typo}; did you mean {root}?"
        ),
        STEP_TIMEOUT,
    )?;
    // The cursor starts at the end: step back over ` rw`, fix the digit.
    for _ in 0..3 {
        vm.send(LEFT)?;
    }
    vm.send(BACKSPACE)?;
    vm.send(&root.as_bytes()[root.len() - 1..])?;
    vm.expect("CATNIP:EVENT editor-warnings none", STEP_TIMEOUT)?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=arch edited", STEP_TIMEOUT)?;

    let got = vm.expect("CATNIP-INIT cmdline=", LINUX_TIMEOUT)?;
    let got = got.split_once("CATNIP-INIT cmdline=").map_or("", |(_, rest)| rest.trim());
    if got != fixed {
        bail!("the kernel got the command line `{got}`, not `{fixed}`");
    }
    let main = vm.expect("CATNIP-INIT main=", STEP_TIMEOUT)?;
    if !main.contains(linux::MAIN_MARKER) {
        bail!("the initrds did not arrive after editing: {main}");
    }
    vm.expect("CATNIP-INIT poweroff", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: editor: the PARTUUID typo was flagged with the right partition, fixed, and booted");
    Ok(())
}

/// What the initramfs the update brings carries instead of
/// [`linux::MAIN_MARKER`].
const UPDATED_MARKER: &str = "main initrd after the update";

/// M6's gate, as far as QEMU goes: a snapshot taken before an update
/// boots the kernel and initramfs it had, from the store.
fn snapshots_test(efi: &Path, kernel: &Path, build_args: &BuildArgs) -> Result<()> {
    eprintln!("xtask: snapshots: booting a snapshot taken before an update, with {}", kernel.display());
    cargo(&["build", "-p", "catnipctl"])?;
    let catnipctl = target_dir().join("debug/catnipctl");
    let out = out_dir(build_args)?;
    let work = out.join("snapshots-test");
    if work.exists() {
        std::fs::remove_dir_all(&work).with_context(|| format!("removing {}", work.display()))?;
    }
    let esp = work.join("esp");
    let tree = work.join("snapshots");
    let write = |path: &Path, data: &[u8]| -> Result<()> {
        std::fs::create_dir_all(path.parent().expect("a file in a folder"))?;
        std::fs::write(path, data).with_context(|| format!("writing {}", path.display()))
    };

    // Before the update: the installed kernel and the test initrds.
    let old_kernel = std::fs::read(kernel)?;
    let (_, old_version) = linux::kernel_version(&old_kernel)?;
    let (new_kernel, new_version) = linux::bump_version(&old_kernel)?;
    let linux = linux::esp_files(kernel, None, &out)?;
    for (path, data) in &linux.files {
        write(&esp.join(path), data)?;
    }
    let root = image::ROOT_PARTUUID;
    let parent = format!("console=ttyS0 quiet panic=-1 root=PARTUUID={root} rw rootflags=subvol=@,compress=zstd");
    let initrds: Vec<String> = linux.initrds.iter().map(|i| format!("\"{i}\"")).collect();
    let config = format!(
        "{DEBUG}\n[boot]\ntimeout = -1\n\n[[entry]]\nid = \"arch\"\ntitle = \"Arch Linux\"\nkernel = \"{}\"\n\
         initrd = [{}]\noptions = \"{parent}\"\n",
        linux.kernel,
        initrds.join(", ")
    );
    write(&esp.join(CONFIG_PATH), config.as_bytes())?;
    let settings = work.join("catnipctl.toml");
    let settings_text = format!(
        "[[snapshots.group]]\nid = \"root\"\nprovider = \"snapper\"\npath = \"{}\"\nattach = \"arch\"\n\
         subvolume = \"/@snapshots/{{name}}/snapshot\"\n",
        tree.display()
    );
    write(&settings, settings_text.as_bytes())?;
    // Snapper's layout: N/info.xml, and N/snapshot the root as it was.
    let snapshot = |number: u32, info: &str, version: &str| -> Result<()> {
        let dir = tree.join(number.to_string());
        write(
            &dir.join("info.xml"),
            format!("<?xml version=\"1.0\"?>\n<snapshot>\n  <num>{number}</num>\n{info}</snapshot>\n").as_bytes(),
        )?;
        let modules = dir.join("snapshot/usr/lib/modules").join(version);
        write(&modules.join("vmlinuz"), b"the kernel package's copy")?;
        write(&modules.join("pkgbase"), b"linux\n")
    };
    snapshot(
        140,
        "  <type>single</type>\n  <date>2026-11-20 08:00:00</date>\n  <description>before trying the nvidia driver</description>\n",
        "6.1.0-gone",
    )?;
    snapshot(
        141,
        "  <type>single</type>\n  <date>2026-12-01 08:00:00</date>\n  <description>timeline</description>\n",
        &old_version,
    )?;
    snapshot(
        142,
        "  <type>pre</type>\n  <date>2026-12-08 21:14:00</date>\n  <description>pacman -Syu</description>\n",
        &old_version,
    )?;
    let catnipctl = |args: &[&str]| -> Result<String> {
        let output = std::process::Command::new(&catnipctl)
            .args(args)
            .arg("--esp")
            .arg(&esp)
            .arg("--settings")
            .arg(&settings)
            .output()
            .context("running catnipctl")?;
        let text = format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        for line in text.lines() {
            eprintln!("xtask: snapshots: catnipctl: {line}");
        }
        if !output.status.success() {
            bail!("`catnipctl {}` failed ({})", args.join(" "), output.status);
        }
        Ok(text)
    };
    // The pacman hook, before the transaction.
    catnipctl(&["snapshots", "capture"])?;

    // `pacman -Syu`: a new kernel, a new initramfs, and snapper's post.
    write(&esp.join(linux.kernel.trim_start_matches('/')), &new_kernel)?;
    let main_initrd = linux.initrds.last().expect("a main initrd").trim_start_matches('/');
    write(&esp.join(main_initrd), &linux::main_initrd(&out, UPDATED_MARKER)?)?;
    snapshot(
        143,
        "  <type>post</type>\n  <pre_num>142</pre_num>\n  <date>2026-12-08 21:16:00</date>\n  <description>pacman -Syu</description>\n",
        &new_version,
    )?;
    catnipctl(&["snapshots", "sync"])?;
    let list = catnipctl(&["snapshots", "list"])?;
    if !list.contains("[cannot boot: no initramfs was captured for 6.1.0-gone]") {
        bail!("`catnipctl snapshots list` does not say why snapshot 140 cannot boot");
    }

    let mut files = image::catnip_files(efi, Arch::X86_64)?;
    files.extend(esp_tree(&esp)?);
    let disk = image::write_disk_image(efi, "disk-snapshots.img", &files, None)?;
    let mut vm = Vm::start(&disk, qemu::Display::Offscreen)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["config=ok", "entries=arch,", "default=arch"])?;
    vm.expect("CATNIP:EVENT frame first us=", STEP_TIMEOUT)?;
    if vm.saw("CATNIP:EVENT problem") {
        bail!("the synced manifest has problems\n{}", vm.tail());
    }

    // Newest first: the update's pair on one row, its pre selected.
    vm.send(b"s")?;
    vm.expect("CATNIP:EVENT snapshots id=arch rows=3", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT snapshot id=snap-root-142 bootable=yes", STEP_TIMEOUT)?;
    vm.send(RIGHT)?;
    vm.expect("CATNIP:EVENT snapshot id=snap-root-143 bootable=yes", STEP_TIMEOUT)?;
    vm.send(LEFT)?;
    vm.expect("CATNIP:EVENT snapshot id=snap-root-142 bootable=yes", STEP_TIMEOUT)?;
    vm.send(DOWN)?;
    vm.expect("CATNIP:EVENT snapshot id=snap-root-141 bootable=yes", STEP_TIMEOUT)?;
    vm.send(DOWN)?;
    vm.expect("CATNIP:EVENT snapshot id=snap-root-140 bootable=no", STEP_TIMEOUT)?;
    vm.send(UP)?;
    vm.expect("CATNIP:EVENT snapshot id=snap-root-141", STEP_TIMEOUT)?;
    vm.send(UP)?;
    vm.expect("CATNIP:EVENT snapshot id=snap-root-142", STEP_TIMEOUT)?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=snap-root-142", STEP_TIMEOUT)?;

    let want = format!(
        "console=ttyS0 quiet panic=-1 root=PARTUUID={root} rw rootflags=subvol=/@snapshots/142/snapshot,compress=zstd catnip.overlay=1"
    );
    let got = vm.expect("CATNIP-INIT cmdline=", LINUX_TIMEOUT)?;
    let got = got.split_once("CATNIP-INIT cmdline=").map_or("", |(_, rest)| rest.trim());
    if got != want {
        bail!("the snapshot booted with `{got}`, not `{want}`");
    }
    let early = vm.expect("CATNIP-INIT early=", STEP_TIMEOUT)?;
    if !early.contains(linux::EARLY_MARKER) {
        bail!("the snapshot's early initrd did not arrive: {early}");
    }
    let main = vm.expect("CATNIP-INIT main=", STEP_TIMEOUT)?;
    if !main.contains(linux::MAIN_MARKER) {
        bail!("the snapshot did not boot the initramfs it had before the update: {main}");
    }
    vm.expect("CATNIP-INIT poweroff", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!(
        "xtask: snapshots: after the update to {new_version}, the snapshot from before it booted {old_version} \
         and its initramfs from the store, on its own subvolume with the overlay"
    );
    Ok(())
}

/// Every file under `dir`, as ESP files.
fn esp_tree(dir: &Path) -> Result<Vec<EspFile>> {
    let mut files = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).with_context(|| format!("listing {}", folder.display()))? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let name = path.strip_prefix(dir)?.to_str().context("a non-UTF-8 file name")?.to_owned();
            files.push((name, std::fs::read(&path)?));
        }
    }
    files.sort();
    Ok(files)
}

const GRAPHICS_CONFIG: &str = r#"
[boot]
timeout = -1

[[entry]]
id = "linux"
title = "Arch Linux"
kernel = "/EFI/catnip/catnipx64.efi"
options = "quiet"
"#;

/// Theme colours the screenshots are checked against (catnip-ui's
/// default list theme).
const BACKGROUND_TOP: [u8; 3] = [0x1e, 0x1e, 0x2e];
const BACKGROUND: [u8; 3] = [0x11, 0x11, 0x1b];
const ACCENT: [u8; 3] = [0x89, 0xb4, 0xfa];

/// M4's gate: the release build's first frame within 300 ms at the
/// display's native size, every key's frame within 16 ms, and a frame that
/// looks like the menu.
fn graphics_test() -> Result<()> {
    let efi = build::build(&BuildArgs { release: true, arch: Arch::X86_64 })?;
    let size = std::fs::metadata(&efi)?.len();
    if size > MAX_EFI_SIZE {
        bail!("{} is {} KiB, over the {} KiB budget", efi.display(), size / 1024, MAX_EFI_SIZE / 1024);
    }
    let catnip = std::fs::read(&efi)?;
    let mut esp = image::catnip_files(&efi, Arch::X86_64)?;
    esp.extend(files(&[
        (CONFIG_PATH, format!("{DEBUG}{GRAPHICS_CONFIG}").as_bytes()),
        ("EFI/Microsoft/Boot/bootmgfw.efi", &catnip),
    ]));
    let disk = image::write_disk_image(&efi, "disk-graphics.img", &esp, None)?;
    let kvm = qemu::kvm_available();
    if !kvm {
        eprintln!("xtask: graphics: no KVM; frame times are reported, not checked");
    }
    for (width, height) in [(1920, 1080), (2560, 1600)] {
        graphics_at(&disk, width, height, kvm).with_context(|| format!("at {width}x{height}"))?;
    }
    eprintln!("xtask: graphics: the first frame within 300 ms at native size, key frames within 16 ms at 1920x1080");
    Ok(())
}

fn graphics_at(disk: &Path, width: usize, height: usize, kvm: bool) -> Result<()> {
    // A full-screen redraw costs a few passes over every pixel; past 1080p
    // that nears the budget inside a VM, where host load shows too.
    let check_keys = kvm && width * height <= 1920 * 1080;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    // QEMU's VGA reports this size as the display's preferred one; OVMF
    // starts in it.
    let extra = [
        "-vga".to_owned(),
        "none".to_owned(),
        "-device".to_owned(),
        format!("VGA,xres={width},yres={height}"),
        "-qmp".to_owned(),
        format!("tcp:127.0.0.1:{port},server=on,wait=off"),
    ];
    let mut vm = Vm::start_with(disk, qemu::Display::Offscreen, &extra)?;
    let mut qmp = Qmp::connect(port)?;
    let shot = disk.with_file_name(format!("screen-{width}x{height}.ppm"));

    vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    vm.expect(&format!("CATNIP:EVENT display graphics {width}x{height}"), STEP_TIMEOUT)?;
    let first = number_after(&vm.expect("CATNIP:EVENT frame first us=", STEP_TIMEOUT)?, "us=")?;
    eprintln!("xtask: graphics: {width}x{height}: first frame {} ms after Catnip started", first / 1000);
    if kvm && first > FIRST_FRAME_US {
        bail!("the first frame took {} ms, over {} ms", first / 1000, FIRST_FRAME_US / 1000);
    }

    // Each key's frame: the selection moving, the editor opening, an edit,
    // the edit thrown away, the log and back. Timed before any screenshot:
    // a screendump makes QEMU track writes to video memory again, and the
    // next full frame then pays a fault on every page of it.
    let mut times = Vec::new();
    let mut press = |vm: &mut Vm, keys: &[u8]| -> Result<()> {
        vm.send(keys)?;
        let key = vm.expect("CATNIP:EVENT key ", STEP_TIMEOUT)?;
        let key = key.split_once("CATNIP:EVENT key ").map_or("?", |(_, k)| k.trim()).to_owned();
        let us = number_after(&vm.expect("CATNIP:EVENT frame us=", STEP_TIMEOUT)?, "us=")?;
        times.push(format!("{key} {:.1}", us as f64 / 1000.0));
        if check_keys && us > KEY_FRAME_US {
            bail!("the frame after {key} took {us} us, over {KEY_FRAME_US} us\n{}", vm.tail());
        }
        Ok(())
    };
    press(&mut vm, DOWN)?;
    press(&mut vm, UP)?;
    press(&mut vm, b"e")?;
    for c in b" nomodset" {
        press(&mut vm, &[*c])?;
    }
    press(&mut vm, ESC)?; // with an edit on screen, the first Esc asks
    press(&mut vm, ESC)?;
    // Printed before the frame event `press` waited for.
    if !vm.saw("CATNIP:EVENT editor-cancel id=linux") {
        bail!("the second Esc did not close the editor\n{}", vm.tail());
    }
    press(&mut vm, b"l")?;
    press(&mut vm, ESC)?;
    eprintln!("xtask: graphics: {width}x{height}: key to frame, ms: {}", times.join(", "));

    // Back on the menu, as it was first drawn.
    let screen = qmp.screendump(&shot)?;
    if (screen.width, screen.height) != (width, height) {
        bail!("the screen is {}x{}, not {width}x{height}", screen.width, screen.height);
    }
    screen.expect_near(2, 2, BACKGROUND_TOP, "the background's top")?;
    screen.expect_near(2, height - 3, BACKGROUND, "the background's bottom")?;
    let before = screen.selection()?;
    vm.send(DOWN)?;
    vm.expect("CATNIP:EVENT frame us=", STEP_TIMEOUT)?;
    let after = qmp.screendump(&shot)?.selection()?;
    let pitch = after.0 - before.0;
    if after.0 <= before.1 || pitch > 3 * (before.1 - before.0 + 1) {
        bail!("Down moved the selection from rows {before:?} to {after:?}, not one entry down");
    }

    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()
}

const THEME_CONFIG: &str = r##"
[boot]
timeout = -1

[display]
theme = "mine"

[theme_overrides]
palette.accent = "#f5c2e7"

[[entry]]
id = "arch"
title = "Arch Linux"
kernel = "/EFI/catnip/catnipx64.efi"

[[entry]]
id = "fedora"
title = "Fedora Linux"
kernel = "/EFI/catnip/catnipx64.efi"
"##;

/// Everything from the bundled grid but its name.
const THEME_MINE: &str = "[theme]\nname = \"Mine\"\nformat = 1\nextends = \"default-grid\"\n";
const THEME_BROKEN: &str = "[theme]\nname = \"Broken\"\n[[widget]\ntype = \"menu\"\n";
/// `palette.accent` as `[theme_overrides]` sets it.
const PINK: [u8; 3] = [0xf5, 0xc2, 0xe7];

/// M5: a theme from the ESP, inheritance, overrides, arrows in a grid, and
/// the fallback for a broken theme.
fn theme_test(efi: &Path) -> Result<()> {
    let catnip = std::fs::read(efi)?;
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(files(&[
        (CONFIG_PATH, format!("{DEBUG}{THEME_CONFIG}").as_bytes()),
        ("EFI/catnip/themes/mine/theme.toml", THEME_MINE.as_bytes()),
        ("EFI/Microsoft/Boot/bootmgfw.efi", &catnip),
    ]));
    let disk = image::write_disk_image(efi, "disk-theme.img", &esp, None)?;
    let port = TcpListener::bind("127.0.0.1:0")?.local_addr()?.port();
    let extra = [
        "-vga".to_owned(),
        "none".to_owned(),
        "-device".to_owned(),
        "VGA,xres=1280,yres=800".to_owned(),
        "-qmp".to_owned(),
        format!("tcp:127.0.0.1:{port},server=on,wait=off"),
    ];
    let mut vm = Vm::start_with(&disk, qemu::Display::Offscreen, &extra)?;
    let mut qmp = Qmp::connect(port)?;
    vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    vm.expect("CATNIP:EVENT theme id=mine fallback=no problems=0", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT display graphics 1280x800", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT frame first us=", STEP_TIMEOUT)?;
    // One row of three systems; under it, the tools, narrower, centred.
    vm.press_to(RIGHT, "fedora")?;
    vm.press_to(DOWN, "reboot")?;
    vm.press_to(UP, "fedora")?;
    vm.press_to(RIGHT, "auto-windows")?;
    vm.press_to(LEFT, "fedora")?;
    let shot = disk.with_file_name("screen-theme.ppm");
    let screen = qmp.screendump(&shot)?;
    let pink = (0..screen.height)
        .flat_map(|y| (0..screen.width).map(move |x| (x, y)))
        .filter(|&(x, y)| near(screen.pixel(x, y), PINK, 4))
        .count();
    // The selected tile's border, two pixels around 168 by about 170.
    if pink < 500 {
        bail!("only {pink} pixels in the overridden accent colour; is the selection drawn in it?");
    }
    vm.press_to(RIGHT, "auto-windows")?;
    vm.press_to(DOWN, "shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;

    // A broken theme: the problem, with its line, and the default list.
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    let config = format!("{DEBUG}[boot]\ntimeout = -1\n[display]\ntheme = \"broken\"\n");
    esp.extend(files(&[
        (CONFIG_PATH, config.as_bytes()),
        ("EFI/catnip/themes/broken/theme.toml", THEME_BROKEN.as_bytes()),
    ]));
    let disk = image::write_disk_image(efi, "disk-theme-broken.img", &esp, None)?;
    let mut vm = Vm::start(&disk, qemu::Display::Offscreen)?;
    vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    vm.expect("CATNIP:EVENT problem error themes/broken/theme.toml:3:", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT theme id=default-list fallback=yes problems=1", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT display graphics", STEP_TIMEOUT)?;
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: theme: an ESP theme with overrides, grid arrows, and the fallback for a broken theme");
    Ok(())
}

/// The number after `key` in `line`.
fn number_after(line: &str, key: &str) -> Result<u64> {
    let rest = line.split_once(key).map(|(_, r)| r).with_context(|| format!("no `{key}` in: {line}"))?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().with_context(|| format!("no number after `{key}` in: {line}"))
}

/// A QEMU Machine Protocol connection, for screenshots.
struct Qmp {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Qmp {
    fn connect(port: u16) -> Result<Self> {
        let deadline = Instant::now() + STEP_TIMEOUT;
        let stream = loop {
            match TcpStream::connect(("127.0.0.1", port)) {
                Ok(stream) => break stream,
                Err(_) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(e).context("connecting to QEMU's QMP socket"),
            }
        };
        stream.set_read_timeout(Some(STEP_TIMEOUT))?;
        let mut qmp = Self { reader: BufReader::new(stream.try_clone()?), writer: stream };
        let greeting = qmp.read_line()?;
        if !greeting.contains("\"QMP\"") {
            bail!("not a QMP greeting: {greeting}");
        }
        qmp.execute(r#"{"execute": "qmp_capabilities"}"#)?;
        Ok(qmp)
    }

    fn read_line(&mut self) -> Result<String> {
        let mut line = String::new();
        if self.reader.read_line(&mut line).context("reading from QMP")? == 0 {
            bail!("QEMU closed the QMP socket");
        }
        Ok(line)
    }

    /// Sends `command` and waits for its reply, skipping events.
    fn execute(&mut self, command: &str) -> Result<String> {
        self.writer.write_all(command.as_bytes())?;
        self.writer.write_all(b"\n")?;
        loop {
            let line = self.read_line()?;
            if line.contains("\"return\"") {
                return Ok(line);
            }
            if line.contains("\"error\"") {
                bail!("QMP refused {command}: {line}");
            }
        }
    }

    fn screendump(&mut self, path: &Path) -> Result<Screen> {
        let _ = std::fs::remove_file(path);
        let path_text = path.to_str().context("a screenshot path that is not UTF-8")?;
        self.execute(&format!(
            r#"{{"execute": "screendump", "arguments": {{"filename": {}}}}}"#,
            json_string(path_text)
        ))?;
        Screen::read_ppm(path)
    }
}

fn json_string(text: &str) -> String {
    let mut out = String::from('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A screenshot, as QEMU's `screendump` writes it: binary PPM, RGB.
struct Screen {
    width: usize,
    height: usize,
    rgb: Vec<u8>,
}

impl Screen {
    fn read_ppm(path: &Path) -> Result<Self> {
        let data = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
        // "P6", width, height, maximum value, each after whitespace, then
        // one whitespace byte and the pixels.
        let mut fields = Vec::new();
        let mut at = 0;
        while fields.len() < 4 {
            while data.get(at).is_some_and(u8::is_ascii_whitespace) {
                at += 1;
            }
            let start = at;
            while data.get(at).is_some_and(|b| !b.is_ascii_whitespace()) {
                at += 1;
            }
            if start == at {
                bail!("{}: a truncated PPM header", path.display());
            }
            fields.push(String::from_utf8_lossy(&data[start..at]).into_owned());
        }
        if fields[0] != "P6" || fields[3] != "255" {
            bail!("{}: not an 8-bit binary PPM ({} {})", path.display(), fields[0], fields[3]);
        }
        let width: usize = fields[1].parse()?;
        let height: usize = fields[2].parse()?;
        let rgb = data.get(at + 1..).unwrap_or_default().to_vec();
        if rgb.len() != width * height * 3 {
            bail!("{}: {} bytes of pixels for {width}x{height}", path.display(), rgb.len());
        }
        Ok(Self { width, height, rgb })
    }

    fn pixel(&self, x: usize, y: usize) -> [u8; 3] {
        let i = (y * self.width + x) * 3;
        [self.rgb[i], self.rgb[i + 1], self.rgb[i + 2]]
    }

    /// Fails unless the pixel at (x, y) is `want`, give or take the
    /// gradient's dithering.
    fn expect_near(&self, x: usize, y: usize, want: [u8; 3], what: &str) -> Result<()> {
        let got = self.pixel(x, y);
        if !near(got, want, 3) {
            bail!("{what} at ({x}, {y}) is {got:02x?}, not about {want:02x?}");
        }
        Ok(())
    }

    /// The first and last screen rows of the selection: the one band of
    /// rows that are mostly accent colour.
    fn selection(&self) -> Result<(usize, usize)> {
        let rows: Vec<usize> = (0..self.height)
            .filter(|&y| (0..self.width).filter(|&x| near(self.pixel(x, y), ACCENT, 2)).count() > self.width / 8)
            .collect();
        let (Some(&first), Some(&last)) = (rows.first(), rows.last()) else {
            bail!("no selection on screen");
        };
        if last - first + 1 != rows.len() {
            bail!("the accent colour fills rows {rows:?}, more than one band");
        }
        Ok((first, last))
    }
}

fn near(a: [u8; 3], b: [u8; 3], tolerance: u8) -> bool {
    a.iter().zip(b).all(|(&a, b)| a.abs_diff(b) <= tolerance)
}

/// ESP files from borrowed paths and contents.
/// The password of the lockdown test, and its hash at the lowest
/// iteration count Catnip takes, so that a debug build checks it quickly.
const PASSWORD: &str = "meow-meow";

fn lockdown_test(efi: &Path) -> Result<()> {
    let catnip = std::fs::read(efi)?;
    let hash = catnip_core::password::Hash::new(PASSWORD.as_bytes(), b"lockdown-test", 1000);
    let config = format!(
        "{DEBUG}\n[boot]\ntimeout = -1\n\n[editor]\nmode = \"password\"\npassword = \"{hash}\"\n\n\
         [discovery]\nhide = [\"auto-*\"]\n\n\
         [[entry]]\nid = \"locked\"\ntitle = \"Locked\"\nkernel = \"/EFI/test/kernel.efi\"\noptions = \"catnip.test=locked\"\n"
    );
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(files(&[(CONFIG_PATH, config.as_bytes()), ("EFI/test/kernel.efi", &catnip)]));
    let disk = image::write_disk_image(efi, "disk-lockdown.img", &esp, None)?;
    let mut vm = Vm::start(&disk, qemu::Display::Headless)?;

    vm.expect("CATNIP:EVENT editor-access password", READY_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["config=ok", "entries=locked,", "default=locked"])?;
    eprintln!("xtask: lockdown: a wrong password, then the right one");
    vm.send(b"e")?;
    vm.expect("CATNIP:EVENT password-prompt id=locked", STEP_TIMEOUT)?;
    vm.send(b"not-the-password")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT password-wrong failures=1 wait=1000", STEP_TIMEOUT)?;
    // Typed during the wait: dropped, so it cannot unlock anything.
    vm.send(PASSWORD.as_bytes())?;
    vm.send(ENTER)?;
    std::thread::sleep(Duration::from_millis(1500));
    vm.send(PASSWORD.as_bytes())?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT password-ok", STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT editor id=locked line=catnip.test=locked", STEP_TIMEOUT)?;
    if vm.saw("password-wrong failures=2") {
        bail!("the password typed during the wait was taken\n{}", vm.tail());
    }
    vm.send(CTRL_U)?;
    vm.send(b"catnip.test=unlocked")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=locked edited", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &[r"image=\EFI\test\kernel.efi", "options=catnip.test=unlocked"])?;

    eprintln!("xtask: lockdown: the next boot asks again; Esc goes back");
    vm.send(b"e")?;
    vm.expect("CATNIP:EVENT password-prompt id=locked", STEP_TIMEOUT)?;
    vm.send(b"x")?;
    vm.send(ESC)?;
    vm.expect("CATNIP:EVENT password-cancel", STEP_TIMEOUT)?;
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    if let Some(line) = vm.transcript.iter().find(|line| line.contains(PASSWORD) || line.contains("not-the-password")) {
        bail!("a password reached the serial log: {line}");
    }
    eprintln!("xtask: lockdown: the password guards the editor, waits after a failure and is never logged");
    Ok(())
}

const SECUREBOOT_CONFIG: &str = r#"
[boot]
timeout = -1

[discovery]
hide = ["auto-windows"]

[[entry]]
id = "unsigned"
title = "Unsigned"
efi = "/EFI/test/unsigned.efi"
"#;

/// The configuration of the Catnip on XBOOTLDR, which takes that
/// partition for its ESP.
const STRICT_CONFIG: &str = r#"
[boot]
timeout = -1

[secure_boot]
policy = "strict"
"#;

fn secureboot_test(efi: &Path) -> Result<()> {
    let key = crate::secureboot::test_key(&crate::secureboot_dir())?;
    let work = efi.with_file_name("secureboot");
    let catnip = std::fs::read(efi)?;
    let signed = crate::secureboot::sign(&catnip, &key, &work)?;
    let uki = pe::add_sections(
        &catnip,
        &[(".osrel", b"NAME=\"Signed UKI\"\nID=catnip\n"), (".cmdline", b"catnip.test=uki"), (".linux", b"-")],
    )?;
    let signed_uki = crate::secureboot::sign(&uki, &key, &work)?;
    let mut esp = vec![
        (format!("EFI/BOOT/{}", Arch::X86_64.removable_name()), signed.clone()),
        (format!("EFI/catnip/{}", Arch::X86_64.efi_name()), signed.clone()),
    ];
    esp.extend(files(&[
        (CONFIG_PATH, format!("{DEBUG}{SECUREBOOT_CONFIG}").as_bytes()),
        ("EFI/test/unsigned.efi", &catnip),
    ]));
    let xbootldr = files(&[
        ("catnip.efi", &signed),
        ("loader/entries/strict.conf", b"title Strict\nlinux /catnip.efi\noptions catnip.test=any-command-line\n"),
        ("EFI/Linux/signed-uki.efi", &signed_uki),
        (CONFIG_PATH, format!("{DEBUG}{STRICT_CONFIG}").as_bytes()),
    ]);
    let disk = image::write_disk_image(efi, "disk-secureboot.img", &esp, Some(&xbootldr))?;
    let qemu = qemu::Qemu::new(Arch::X86_64, &disk, qemu::Display::Headless)?.secure_boot(&key)?;
    let mut vm = Vm::spawn(&qemu)?;

    let security = vm.expect("CATNIP:EVENT security", READY_TIMEOUT)?;
    if !security.contains("secure-boot=enabled") {
        bail!("this OVMF does not enforce Secure Boot with the enrolled key: {security}");
    }
    expect_in(&security, &["policy=relaxed", "shim=none"])?;
    vm.expect("CATNIP:EVENT editor-access off", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &["entries=unsigned,", ",strict,", ",signed-uki.efi,"])?;

    eprintln!("xtask: secureboot: the unsigned image is refused");
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=unsigned", STEP_TIMEOUT)?;
    let failed = vm.expect("CATNIP:EVENT boot-failed id=unsigned", STEP_TIMEOUT)?;
    if !["SECURITY_VIOLATION", "ACCESS_DENIED"].iter().any(|status| failed.contains(status)) {
        bail!("wanted a Secure Boot refusal, got: {failed}");
    }
    vm.send(b"x")?;

    eprintln!("xtask: secureboot: a signed kernel boots with any command line (relaxed)");
    vm.select("strict")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=strict", STEP_TIMEOUT)?;
    let security = vm.expect("CATNIP:EVENT security", READY_TIMEOUT)?;
    expect_in(&security, &["secure-boot=enabled", "policy=strict"])?;
    vm.expect(
        r#"CATNIP:EVENT problem warning catnip.toml: secure_boot.policy = "strict" hides 1 entry"#,
        STEP_TIMEOUT,
    )?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &[r"image=\catnip.efi", "options=catnip.test=any-command-line"])?;
    if ready.contains("entries=strict") || ready.contains(",strict,") {
        bail!("strict policy left the Linux entry in the menu: {ready}");
    }

    eprintln!("xtask: secureboot: strict, the signed UKI boots");
    expect_in(&ready, &["entries=signed-uki.efi,", "default=signed-uki.efi"])?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=signed-uki.efi", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &[r"image=\EFI\Linux\signed-uki.efi"])?;
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: secureboot: signed images boot, unsigned ones are refused, strict hides Linux entries");
    Ok(())
}

const TPM_CONFIG: &str = r#"
[boot]
timeout = -1

[discovery]
hide = ["auto-*"]

[[entry]]
id = "kernel"
title = "Kernel"
kernel = "/EFI/test/kernel.efi"
options = "catnip.test=measured"
"#;

fn tpm_test(efi: &Path) -> Result<()> {
    let catnip = std::fs::read(efi)?;
    let config = format!("{DEBUG}{TPM_CONFIG}");
    let mut esp = image::catnip_files(efi, Arch::X86_64)?;
    esp.extend(files(&[(CONFIG_PATH, config.as_bytes()), ("EFI/test/kernel.efi", &catnip)]));
    let disk = image::write_disk_image(efi, "disk-tpm.img", &esp, None)?;

    eprintln!("xtask: tpm: no TPM, nothing measured");
    let mut vm = Vm::start(&disk, qemu::Display::Headless)?;
    vm.expect("CATNIP:EVENT tpm banks=0", READY_TIMEOUT)?;
    vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    if vm.saw("CATNIP:EVENT measured") {
        bail!("measured without a TPM\n{}", vm.tail());
    }
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect_clean_exit()?;
    drop(vm);

    let Some(swtpm) = Swtpm::start(&efi.with_file_name("swtpm"))? else {
        eprintln!("xtask: tpm: skipping the measurements: swtpm is not installed");
        return Ok(());
    };
    eprintln!("xtask: tpm: a software TPM 2.0, the configuration and the command line measured");
    let mut vm = Vm::start_with(&disk, qemu::Display::Headless, &swtpm.qemu_args())?;
    let banks = vm.expect("CATNIP:EVENT tpm banks=", READY_TIMEOUT)?;
    if banks.trim_end().ends_with("banks=0") {
        bail!("swtpm is running but Catnip saw no TPM: {banks}");
    }
    let config_sha = catnip_core::sha256::hex(&catnip_core::sha256::digest(config.as_bytes()));
    vm.expect(&format!("CATNIP:EVENT measured pcr=5 what=config sha256={config_sha}"), STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=kernel", STEP_TIMEOUT)?;
    let cmdline: Vec<u8> = "catnip.test=measured".encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    let cmdline_sha = catnip_core::sha256::hex(&catnip_core::sha256::digest(&cmdline));
    vm.expect(&format!("CATNIP:EVENT measured pcr=12 what=cmdline sha256={cmdline_sha}"), STEP_TIMEOUT)?;
    vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: tpm: PCR 5 has the configuration and PCR 12 the command line, as the test hashed them");
    Ok(())
}

/// A software TPM 2.0 for QEMU, stopped on drop.
struct Swtpm {
    child: Child,
    socket: std::path::PathBuf,
}

impl Swtpm {
    /// `None` if swtpm is not installed.
    fn start(dir: &Path) -> Result<Option<Self>> {
        if std::process::Command::new("swtpm").arg("--version").output().is_err() {
            return Ok(None);
        }
        let _ = std::fs::remove_dir_all(dir);
        std::fs::create_dir_all(dir)?;
        let socket = dir.join("swtpm.sock");
        let child = std::process::Command::new("swtpm")
            .arg("socket")
            .arg("--tpm2")
            .arg("--tpmstate")
            .arg(format!("dir={}", dir.display()))
            .arg("--ctrl")
            .arg(format!("type=unixio,path={}", socket.display()))
            .stdout(Stdio::null())
            .spawn()
            .context("starting swtpm")?;
        let deadline = Instant::now() + Duration::from_secs(10);
        while !socket.exists() {
            if Instant::now() >= deadline {
                bail!("swtpm did not create {}", socket.display());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Ok(Some(Self { child, socket }))
    }

    fn qemu_args(&self) -> Vec<String> {
        [
            "-chardev",
            &format!("socket,id=chrtpm,path={}", self.socket.display()),
            "-tpmdev",
            "emulator,id=tpm0,chardev=chrtpm",
            "-device",
            "tpm-tis,tpmdev=tpm0",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect()
    }
}

impl Drop for Swtpm {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn aarch64_test() -> Result<()> {
    let efi = build::build(&BuildArgs { release: false, arch: Arch::Aarch64 })?;
    let catnip = std::fs::read(&efi)?;
    let config = format!(
        "{DEBUG}\n[boot]\ntimeout = -1\n\n[[entry]]\nid = \"copy\"\ntitle = \"A copy\"\nefi = \"/EFI/test/copy.efi\"\noptions = \"catnip.test=aarch64\"\n"
    );
    let mut esp = image::catnip_files(&efi, Arch::Aarch64)?;
    esp.extend(files(&[(CONFIG_PATH, config.as_bytes()), ("EFI/test/copy.efi", &catnip)]));
    let disk = image::write_disk_image(&efi, "disk-aarch64.img", &esp, None)?;
    let qemu = qemu::Qemu::new(Arch::Aarch64, &disk, qemu::Display::Headless)?;
    let mut vm = Vm::spawn(&qemu)?;
    // TCG emulating another architecture: the firmware takes its time.
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT * 2)?;
    expect_in(&ready, &[r"image=\EFI\BOOT\BOOTAA64.EFI", "entries=copy,", "default=copy"])?;
    vm.expect("CATNIP:EVENT display text", STEP_TIMEOUT)?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=copy", STEP_TIMEOUT)?;
    let ready = vm.expect("CATNIP:EVENT ready", READY_TIMEOUT)?;
    expect_in(&ready, &[r"image=\EFI\test\copy.efi", "options=catnip.test=aarch64"])?;
    vm.select("shutdown")?;
    vm.send(ENTER)?;
    vm.expect("CATNIP:EVENT boot id=shutdown", STEP_TIMEOUT)?;
    vm.expect_clean_exit()?;
    eprintln!("xtask: aarch64: Catnip boots, chainloads and shuts down on QEMU virt with AAVMF");
    Ok(())
}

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

/// A QEMU without a window, its serial console on our stdin/stdout. Killed on drop
/// if still running, so no QEMU outlives a failed or interrupted test.
struct Vm {
    child: Child,
    stdin: ChildStdin,
    lines: Receiver<String>,
    transcript: Vec<String>,
}

impl Vm {
    fn start(disk: &Path, display: qemu::Display) -> Result<Self> {
        Self::start_with(disk, display, &[])
    }

    fn start_with(disk: &Path, display: qemu::Display, extra: &[String]) -> Result<Self> {
        Self::spawn(&qemu::Qemu::new(Arch::X86_64, disk, display)?.extra_args(extra))
    }

    fn spawn(qemu: &qemu::Qemu) -> Result<Self> {
        let mut cmd = qemu.command()?;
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

    /// Whether a line read so far contains `needle`.
    fn saw(&self, needle: &str) -> bool {
        self.transcript.iter().any(|line| line.contains(needle))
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

    /// Presses `keys` once and fails unless the entry `id` is then selected.
    fn press_to(&mut self, keys: &[u8], id: &str) -> Result<()> {
        self.send(keys)?;
        let line = self.expect("CATNIP:EVENT select id=", STEP_TIMEOUT)?;
        if !line.trim_end().ends_with(&format!("id={id}")) {
            bail!("wanted `{id}` selected, got: {line}\n{}", self.tail());
        }
        Ok(())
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
