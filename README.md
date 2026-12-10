# Catnip

A UEFI boot manager for Linux-first machines: themed from text files, snapshot-aware, with a safe kernel command-line editor. See [docs/DESIGN.md](docs/DESIGN.md).

**Status: M3 (command-line editor).** Catnip reads `/EFI/catnip/catnip.toml`, finds what there is to boot, shows a text menu, counts down to the default entry and boots it: Linux through the kernel's EFI stub, with a command line and initrds served over LoadFile2, Unified Kernel Images and any other EFI application by chainloading. A boot that fails shows the EFI status and returns to the menu; `L` or F12 opens the log. `E` opens a [command-line editor](#the-command-line-editor) that boots an edited line once.

Nothing is hard-coded any more. The menu lists, in this order:

| Entries | From |
| --- | --- |
| Manual entries, with their sub-entries | `[[entry]]` tables in `catnip.toml` |
| BLS Type #1 entries | `/loader/entries/*.conf` on the ESP and on an XBOOTLDR partition |
| Unified Kernel Images | `/EFI/Linux/*.efi`, titled from their `.osrel` section, with the version from `.uname` |
| Windows Boot Manager | `/EFI/Microsoft/Boot/bootmgfw.efi` on any FAT volume |
| Other EFI loaders and tools | `/EFI/*/*.efi` on any FAT volume, such as other distributions' shims or an EFI shell |
| Firmware setup, Reboot, Shut down | built in; firmware setup only when the firmware supports it |

BLS entries and UKIs sort by `sort-key`, then newest version first; an entry out of boot tries (`+0-3` in its file name) goes last. A discovered entry that boots the same file as a manual one is dropped, and `discovery.hide` removes entries by id glob.

A minimal `catnip.toml` for Arch with the ESP at `/boot` (every key is optional; see [DESIGN.md](docs/DESIGN.md#configuration-system) for all of them):

```toml
[boot]
timeout = 5              # seconds; 0 boots at once; -1 waits forever
default = "arch"         # an id or a glob such as "arch*"; "@saved" arrives in M7
menu = "visible"         # "hidden": boot the default unless a key is pressed in time

[[entry]]
id = "arch"
title = "Arch Linux"
kernel = "/vmlinuz-linux"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=... rw"

[[entry]]
id = "arch-fallback"
parent = "arch"          # shown under "Arch Linux", inherits its kernel and options
title = "Arch Linux (fallback initramfs)"
initrd = ["/intel-ucode.img", "/initramfs-linux-fallback.img"]
```

Mistakes never leave you without a menu. Unknown keys, wrong types and missing files are listed as problems, with file, line and column, in a banner above the menu and in full behind `P`. A file that does not parse puts Catnip in safe mode: built-in defaults and discovered entries (the `[debug]` table still applies if it comes before the error). `catnipctl check` runs the same parser and discovery on Linux, so you can catch them before rebooting:

```text
$ sudo catnipctl check
ESP: /boot
Configuration: /boot/EFI/catnip/catnip.toml
/boot/EFI/catnip/catnip.toml:2:1: warning: unknown key `boot.timout`; did you mean `timeout`?

Menu:
* arch             Arch Linux                       \vmlinuz-linux
    arch-fallback  Arch Linux (fallback initramfs)  \vmlinuz-linux
  auto-windows     Windows Boot Manager             \EFI\Microsoft\Boot\bootmgfw.efi
  ...
```

## The command-line editor

`E` on a Linux entry or a Unified Kernel Image opens its command line for editing. Enter boots the edited line once; nothing is written anywhere, so the next boot uses the original line again. Esc goes back to the menu (with edits, press it twice: the first only warns).

```text
Edit Arch Linux
\vmlinuz-linux

Command line
console=ttyS0 quiet root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00f rw

[ ] nomodeset   [ ] systemd.unit=rescue.target   [ ] systemd.unit=emergency.target

! `root=`: the firmware sees no partition with PARTUUID ca7c0de0-0000-4000-8000-00000000f00f; did you mean ca7c0de0-0000-4000-8000-00000000f00d?
```

| Key | Action |
| --- | --- |
| ← → | Move one character |
| Ctrl+← / Ctrl+→ | Move one parameter |
| Home / End, Ctrl+A / Ctrl+E | Start / end of the line |
| Backspace / Delete | Delete one character |
| Ctrl+W | Delete the previous parameter |
| Ctrl+K / Ctrl+U | Delete to the end / to the start |
| Ctrl+Z | Undo (64 steps) |
| Ctrl+R | Revert every field to the original |
| Tab | Complete a parameter name; where several fit, list them; otherwise move to the preset chips |
| Space, on the chips | Add or remove that parameter |
| F2 or Ctrl+P | Also edit the kernel path and the initrd list (Linux entries only) |
| ↑ ↓ | Move between rows and fields |
| Enter or F10 | Boot once with the edits |
| Esc | Back to the menu |

Warnings appear under the line as you type, and none of them stops you booting: parameter names within two typos of a known one (`nomodset` → `nomodeset`, out of some 370 kernel, systemd, dracut and mkinitcpio parameters), `systemd.unit=` targets, a parameter given twice, an unbalanced `"`, a line over the kernel's 2048 bytes, and `root=PARTUUID=` or `resume=PARTUUID=` naming a partition the firmware cannot see (with the closest one it can). The chips come from `editor.presets`:

```toml
[editor]
mode = "enabled"         # "disabled" turns `E` off
presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]
```

Not yet: Ctrl+S (saving an edit for later boots) arrives with the overrides in M7, and `mode = "password"` with the lockdown in M8; until then `password` disables the editor. Under Secure Boot a UKI ignores any command line it is given, so there `E` on a UKI explains that and shows the line it embeds.

Over a serial console (`cargo xtask run --headless`), Ctrl+letter arrives as control codes and always works, but whether the firmware decodes a terminal's Home, End, F-key and Ctrl+arrow sequences depends on the firmware: use Ctrl+A, Ctrl+E, Ctrl+P and Enter.

## Requirements

- `rustup`. The toolchain and the UEFI targets in `rust-toolchain.toml` install themselves on the first build.
- `qemu-system-x86_64` and OVMF (Arch: `qemu-desktop edk2-ovmf`; Debian/Ubuntu: `qemu-system-x86 ovmf`; Fedora: `qemu-system-x86 edk2-ovmf`). Set `CATNIP_OVMF_CODE` and `CATNIP_OVMF_VARS` if your OVMF lives somewhere unusual.
- No root: the disk image is written in user space.
- For the Linux boot test: a readable kernel image (found at `/usr/lib/modules/$(uname -r)/vmlinuz`, or set `CATNIP_TEST_KERNEL`) and a static glibc to link the test `/init` (Arch: `glibc`; Debian/Ubuntu: `libc6-dev`; Fedora: `glibc-static`). Without a kernel the test is skipped.

## Commands

```bash
cargo xtask run                 # build, write a GPT disk with a FAT32 ESP, boot it in QEMU
cargo xtask run --headless      # same, serial on the terminal only
cargo xtask run --config my.toml
                                # boot with your own catnip.toml (checked first)
cargo xtask run --kernel /usr/lib/modules/$(uname -r)/vmlinuz
                                # also put a kernel, a test initramfs and an entry for them on the ESP
cargo xtask build --release     # target/xtask/x86_64-release/catnipx64.efi
cargo xtask build --arch aarch64
cargo xtask test                # unit tests, no_std builds, QEMU boot tests
cargo xtask lint                # rustfmt check + Clippy (host and UEFI targets)
cargo xtask fuzz --time 60      # fuzz the parsers and the editor, a minute each (needs nightly and cargo-fuzz)
cargo run -p catnipctl -- check --esp /boot
                                # check catnip.toml and the entries on an ESP
```

Without `--config`, `cargo xtask run` writes a `catnip.toml` that turns on the serial log and, with `--kernel`, adds a `linux` entry. The default initramfs is a test one whose `/init` prints the command line and the initrds it received, then powers off. Pass `--initrd PATH` for your own and `--cmdline TEXT` to replace the default `console=tty0 console=ttyS0`.

`cargo xtask test` boots QEMU four times, with copies of Catnip standing in for Windows, a UKI and a kernel (each reports where it was loaded from and with which options):

- **Menu**: a disk with an ESP and an XBOOTLDR partition, manual entries (one a sub-entry with a hotkey), BLS entries (a duplicate, one out of tries, one broken), a UKI, Windows and a hidden EFI shell. It checks the order of the menu and the editor on the broken entry: a typo warning, Tab completion, a preset chip, and Ctrl+P to fix its kernel path before booting it. It checks the error dialog for a kernel that is not an EFI image, boots the UKI with an edited command line, throws an edit away, chainloads the XBOOTLDR entry and "Windows" in turn, and shuts down.
- **Safe mode**: a `catnip.toml` with a syntax error is reported with its line, and the countdown boots the discovered default.
- **Linux**: a hidden menu boots the BLS entry picked by a `default` glob without a key press; the real kernel's `/init` checks the exact command line (from two `options` lines) and both initrds.
- **Editor** (the M3 gate): an entry whose `root=PARTUUID=` has a typo gets a warning naming the disk's real root partition; the test fixes the typo in the editor and boots, and the kernel's `/init` checks it received the fixed line.

Every test disk has an empty "Linux root" partition with a fixed PARTUUID, for the editor's partition checks.

`cargo xtask fuzz` runs the fuzz targets in `fuzz/` (TOML, `catnip.toml`, BLS, PE headers, os-release, versions, globs, command-line checks, and the editor fed random keys); CI fuzzes them on every change to `catnip-core` and every night.

Under `cargo xtask run`, the serial port is on your terminal: log lines appear there, and keys typed there reach the firmware. Everything else goes after `--`, straight to QEMU, for example `cargo xtask run -- -smp 4`.

## Trying it on a real machine

Kernels must sit on a FAT volume: the ESP (Arch's layout with the ESP at `/boot`) or an XBOOTLDR partition. BLS entries written by `kernel-install` or for systemd-boot are picked up as they are. Install Catnip as an extra boot entry and boot it once with `BootNext`, so that your current bootloader stays the default and the next reboot goes back to it whatever happens. Secure Boot must be off; signing comes in M8.

```bash
cargo xtask build --release
sudo install -D -m 0644 target/xtask/x86_64-release/catnipx64.efi /boot/EFI/catnip/catnipx64.efi
```

Without BLS entries, write a `catnip.toml` like the one above to `/boot/EFI/catnip/catnip.toml`, with `options` holding your command line without `initrd=` arguments (Catnip passes initrds itself). This prints the running system's:

```bash
sed -E 's/(^| )(initrd|BOOT_IMAGE)=[^ ]*//g' /proc/cmdline
```

M1's `/EFI/catnip/cmdline` file is no longer read; Catnip shows a warning while it is still there. Check the result before rebooting:

```bash
sudo cargo run -p catnipctl -- check
```

Create the boot entry without adding it to the boot order (`--create-only`), then boot it once. Replace the disk and partition with your ESP's, and `XXXX` with the number `efibootmgr` printed for Catnip:

```bash
sudo efibootmgr --create-only --disk /dev/nvme0n1 --part 1 --label Catnip --loader '\EFI\catnip\catnipx64.efi'
```

```bash
sudo efibootmgr --bootnext XXXX
```

## Layout

| Path | What |
| --- | --- |
| `crates/catnip-core` | `no_std`: TOML parser, `catnip.toml`, BLS, PE and os-release readers, discovery, entry model, menu state machine, line editor and command-line checks, log ring buffer |
| `crates/catnip-ui` | `no_std`: canvas, compositor, fonts, themes (from M4) |
| `crates/catnip-efi` | The UEFI binary, the only crate that talks to the firmware |
| `crates/catnipctl` | Linux CLI: `check` (snapshots from M6, overrides from M7) |
| `crates/catnip-preview` | Desktop theme previewer (M5) |
| `xtask` | Build, image, run and test tooling |
| `tests/linux-init.rs` | The test `/init` that the Linux boot test runs |
| `fuzz` | cargo-fuzz targets for the parsers, with seed inputs |
| `.github/workflows` | CI: lint, tests with QEMU, fuzzing |

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
