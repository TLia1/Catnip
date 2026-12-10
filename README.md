# Catnip

A UEFI boot manager for Linux-first machines: themed from text files, snapshot-aware, with a safe kernel command-line editor. See [docs/DESIGN.md](docs/DESIGN.md).

**Status: M0 (foundations).** The workspace, the pinned toolchain and the `xtask` tooling are in place. The bootloader starts, reports what it found on screen and on serial, and powers off. There is no menu yet.

## Requirements

- `rustup`. The toolchain and the UEFI targets in `rust-toolchain.toml` install themselves on the first build.
- `qemu-system-x86_64` and OVMF (Arch: `qemu-desktop edk2-ovmf`; Debian/Ubuntu: `qemu-system-x86 ovmf`; Fedora: `qemu-system-x86 edk2-ovmf`). Set `CATNIP_OVMF_CODE` and `CATNIP_OVMF_VARS` if your OVMF lives somewhere unusual.
- No root: the disk image is written in user space.

## Commands

```bash
cargo xtask run                 # build, write a GPT disk with a FAT32 ESP, boot it in QEMU
cargo xtask run --headless      # same, serial on the terminal only
cargo xtask build --release     # target/xtask/x86_64-release/catnipx64.efi
cargo xtask build --arch aarch64
cargo xtask test                # unit tests, no_std builds, QEMU boot smoke test
cargo xtask lint                # rustfmt check + Clippy (host and UEFI targets)
```

Under `cargo xtask run`, the serial port is on your terminal: log lines appear there, and keys typed there reach the firmware. Everything else goes after `--`, straight to QEMU, for example `cargo xtask run -- -smp 4`.

## Layout

| Path | What |
| --- | --- |
| `crates/catnip-core` | `no_std`: parsers, entry model, menu state, log ring buffer |
| `crates/catnip-ui` | `no_std`: canvas, compositor, fonts, themes (from M4) |
| `crates/catnip-efi` | The UEFI binary, the only crate that talks to the firmware |
| `crates/catnipctl` | Linux CLI (from M2) |
| `crates/catnip-preview` | Desktop theme previewer (M5) |
| `xtask` | Build, image, run and test tooling |

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
