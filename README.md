# Catnip

A UEFI boot manager for Linux-first machines: themed from text files, snapshot-aware, with a safe kernel command-line editor. See [docs/DESIGN.md](docs/DESIGN.md).

**Status: M1 (first boot).** Catnip shows a text menu, counts down to the default entry and boots it: Linux through the kernel's EFI stub, with a command line and initrds served over LoadFile2, or any other EFI application by chainloading. A boot that fails shows the EFI status and returns to the menu; `L` or F12 opens the log.

The entries are hard-coded until M2 brings `catnip.toml` and BLS discovery. Each one is listed only when its files exist:

| Entry | Files |
| --- | --- |
| Arch Linux (also LTS, Zen, Hardened) | `/vmlinuz-linux` and `/initramfs-linux.img` at the ESP root, with `/intel-ucode.img` and `/amd-ucode.img` first when present |
| … (fallback initramfs) | the same, with `/initramfs-linux-fallback.img` |
| Windows Boot Manager | `/EFI/Microsoft/Boot/bootmgfw.efi` on any FAT volume |
| Firmware setup, Reboot, Shut down | built in; firmware setup only when the firmware supports it |

The kernel command line cannot be hard-coded, so it comes from `/EFI/catnip/cmdline` on the ESP, written like `/etc/kernel/cmdline`: one line, or several joined with spaces, `#` lines ignored. This file is an M1 stopgap: M2 replaces it with `options` in `catnip.toml`.

## Requirements

- `rustup`. The toolchain and the UEFI targets in `rust-toolchain.toml` install themselves on the first build.
- `qemu-system-x86_64` and OVMF (Arch: `qemu-desktop edk2-ovmf`; Debian/Ubuntu: `qemu-system-x86 ovmf`; Fedora: `qemu-system-x86 edk2-ovmf`). Set `CATNIP_OVMF_CODE` and `CATNIP_OVMF_VARS` if your OVMF lives somewhere unusual.
- No root: the disk image is written in user space.
- For the Linux boot test: a readable kernel image (found at `/usr/lib/modules/$(uname -r)/vmlinuz`, or set `CATNIP_TEST_KERNEL`) and a static glibc to link the test `/init` (Arch: `glibc`; Debian/Ubuntu: `libc6-dev`; Fedora: `glibc-static`). Without a kernel the test is skipped.

## Commands

```bash
cargo xtask run                 # build, write a GPT disk with a FAT32 ESP, boot it in QEMU
cargo xtask run --headless      # same, serial on the terminal only
cargo xtask run --kernel /usr/lib/modules/$(uname -r)/vmlinuz
                                # also put a kernel and a test initramfs on the ESP
cargo xtask build --release     # target/xtask/x86_64-release/catnipx64.efi
cargo xtask build --arch aarch64
cargo xtask test                # unit tests, no_std builds, QEMU boot tests
cargo xtask lint                # rustfmt check + Clippy (host and UEFI targets)
```

With `--kernel`, the default initramfs is a test one whose `/init` prints the command line and the initrds it received, then powers off. Pass `--initrd PATH` for your own and `--cmdline TEXT` to replace the default `console=tty0 console=ttyS0`.

`cargo xtask test` boots QEMU twice. The menu test makes a kernel that is not an EFI image fail to load and checks the error dialog, chainloads a stand-in "Windows Boot Manager" (a copy of Catnip), and shuts down from it. The Linux test boots a real kernel through the "Arch Linux" entry and checks that its `/init` saw the exact command line and both initrds.

Under `cargo xtask run`, the serial port is on your terminal: log lines appear there, and keys typed there reach the firmware. Everything else goes after `--`, straight to QEMU, for example `cargo xtask run -- -smp 4`.

## Trying it on a real machine

M1 expects Arch's layout: the ESP mounted at `/boot`, so kernels sit at its root. Install Catnip as an extra boot entry and boot it once with `BootNext`, so that your current bootloader stays the default and the next reboot goes back to it whatever happens. Secure Boot must be off; signing comes in M8.

```bash
cargo xtask build --release
sudo install -D -m 0644 target/xtask/x86_64-release/catnipx64.efi /boot/EFI/catnip/catnipx64.efi
```

Write the command line without `initrd=` arguments (Catnip passes initrds itself), for example from the running system:

```bash
sed -E 's/(^| )(initrd|BOOT_IMAGE)=[^ ]*//g' /proc/cmdline | sudo tee /boot/EFI/catnip/cmdline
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
| `crates/catnip-core` | `no_std`: entry model, menu state machine, log ring buffer; parsers from M2 |
| `crates/catnip-ui` | `no_std`: canvas, compositor, fonts, themes (from M4) |
| `crates/catnip-efi` | The UEFI binary, the only crate that talks to the firmware |
| `crates/catnipctl` | Linux CLI (from M2) |
| `crates/catnip-preview` | Desktop theme previewer (M5) |
| `xtask` | Build, image, run and test tooling |
| `tests/linux-init.rs` | The test `/init` that the Linux boot test runs |

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
