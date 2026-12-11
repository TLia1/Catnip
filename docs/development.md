# Developing Catnip

How to build, run and test Catnip from the repository. For the design behind it, see [DESIGN.md](DESIGN.md).

## Requirements

- `rustup`. The toolchain and the UEFI targets in `rust-toolchain.toml` install themselves on the first build.
- `qemu-system-x86_64` and OVMF (Arch: `qemu-desktop edk2-ovmf`; Debian/Ubuntu: `qemu-system-x86 ovmf`; Fedora: `qemu-system-x86 edk2-ovmf`). Set `CATNIP_OVMF_CODE` and `CATNIP_OVMF_VARS` if your OVMF lives somewhere unusual, and `CATNIP_OVMF_SECBOOT_CODE` for its Secure Boot (SMM) build.
- `openssl`, for the Secure Boot test key and signature.
- Optional: `qemu-system-aarch64` and AAVMF (Arch: `qemu-system-aarch64 edk2-aarch64`; Debian/Ubuntu: `qemu-system-arm qemu-efi-aarch64`) for the aarch64 test and `run --arch aarch64` (`CATNIP_AAVMF_CODE`, `CATNIP_AAVMF_VARS`); `swtpm` for the TPM measurements. Without them those parts are skipped.
- No root: the disk image is written in user space.
- For the Linux boot test: a readable kernel image (found at `/usr/lib/modules/$(uname -r)/vmlinuz`, or set `CATNIP_TEST_KERNEL`) and a static glibc to link the test `/init` (Arch: `glibc`; Debian/Ubuntu: `libc6-dev`; Fedora: `glibc-static`). Without a kernel the test is skipped.
- For fuzzing: nightly Rust and `cargo-fuzz`.

## Commands

```bash
cargo xtask run                 # build, write a GPT disk with a FAT32 ESP, boot it in QEMU
cargo xtask run --headless      # same, without a display adapter: the text menu, on the terminal
cargo xtask run --config my.toml
                                # boot with your own catnip.toml (checked first)
cargo xtask run --kernel /usr/lib/modules/$(uname -r)/vmlinuz
                                # also put a kernel, a test initramfs and an entry for them on the ESP
cargo xtask run --secureboot    # OVMF's Secure Boot build, a test key enrolled, Catnip signed with it
cargo xtask run --arch aarch64 --headless
                                # the aarch64 build on QEMU virt with AAVMF
cargo xtask build --release     # target/xtask/x86_64-release/catnipx64.efi
cargo xtask build --arch aarch64
cargo xtask release --check     # both bootloaders and catnipctl, reproducibly, with SHA256SUMS
cargo xtask test                # unit tests, no_std builds, QEMU boot tests
cargo xtask test graphics editor
                                # only those QEMU tests (menu, safe-mode, persistence, graphics, theme, linux,
                                # editor, snapshots, lockdown, secureboot, tpm, aarch64)
cargo xtask lint                # rustfmt check + Clippy (host and UEFI targets)
cargo xtask fuzz --time 60      # fuzz the parsers and the editor, a minute each
cargo xtask fonts               # remake the embedded fonts from installed Inter and Noto Sans Mono
cargo run -p catnipctl -- check --esp /boot
                                # check catnip.toml, the entries and the theme on an ESP
sudo cargo run -p catnipctl -- snapshots sync
                                # capture the kernels, write the snapshot manifest and store
cargo run -p catnip-preview -- themes/default-grid
                                # a theme in a window, reloaded on save
CATNIP_BLESS=1 cargo test -p catnip-preview --test golden
                                # accept a change to how the bundled themes look
```

Without `--config`, `cargo xtask run` writes a `catnip.toml` that turns on the serial log and, with `--kernel`, adds a `linux` entry. The default initramfs is a test one whose `/init` prints the command line and the initrds it received, then powers off. Pass `--initrd PATH` for your own and `--cmdline TEXT` to replace the default `console=tty0 console=ttyS0`.

Under `cargo xtask run`, the serial port is on your terminal: log lines appear there, and keys typed there reach the firmware. Everything else goes after `--`, straight to QEMU, for example `cargo xtask run -- -smp 4`.

## Tests

### QEMU boot tests

`cargo xtask test` boots QEMU some fifteen times, with copies of Catnip standing in for Windows, a UKI and a kernel (each reports where it was loaded from and with which options). The menu, graphics, Linux and snapshots tests have a display adapter, so the menu is in graphics; the safe-mode and editor tests have none, so it is in text. Every test disk has an empty "Linux root" partition with a fixed PARTUUID, for the editor's partition checks.

- **Menu**: a disk with an ESP and an XBOOTLDR partition, at the resolution `display.resolution` names, manual entries (one a sub-entry with a hotkey), BLS entries (a duplicate, one out of tries, one broken), a UKI, Windows and a hidden EFI shell. It checks the order of the menu and the editor on the broken entry: a typo warning, Tab completion, a preset chip, and Ctrl+P to fix its kernel path before booting it. It checks the error dialog for a kernel that is not an EFI image, boots the UKI with an edited command line, throws an edit away, chainloads the XBOOTLDR entry and "Windows" in turn, and shuts down.
- **Graphics** (the M4 gate), on a release build, at 1920x1080 and at 2560x1600: the first frame must come within 300 ms of Catnip starting, and at 1920x1080 each key's frame within 16 ms (with KVM; under TCG the times are only printed). Screenshots over QMP check the frame's size and background and that Down moves the selection one row.
- **Theme**: a theme on the ESP extends the grid and `[theme_overrides]` recolours it; the arrows move through the grid and down to the tools and back, and a screenshot shows the overridden accent. A second disk's theme has a syntax error, which is reported with its line while the built-in default draws the menu.
- **Persistence** (M7): copies of Catnip chainload one another in one QEMU, sharing its NVRAM. `@saved` picks the entry booted last; `D` makes the UKI the default, which wins over `@saved`; a command line saved with Ctrl+S reaches the next boots without the editor. Booting a BLS entry with a boot counter renames `counted+3-0.conf` to `counted+2-1.conf`, which the test checks on the disk image afterwards.
- **Safe mode**: a `catnip.toml` with a syntax error is reported with its line, and the countdown boots the discovered default.
- **Linux**: a hidden menu boots the BLS entry picked by a `default` glob without a key press or any graphics; the real kernel's `/init` checks the exact command line (from two `options` lines) and both initrds.
- **Editor** (the M3 gate): an entry whose `root=PARTUUID=` has a typo gets a warning naming the disk's real root partition; the test fixes the typo in the editor and boots, and the kernel's `/init` checks it received the fixed line.
- **Snapshots** (the M6 gate, as far as QEMU goes): the built `catnipctl` captures the kernel and initramfs, as the pacman hook does before an update; the "update" then replaces both on the ESP (the same kernel under a bumped version, an initramfs with another marker), and `catnipctl snapshots sync` lists a snapper tree with snapshots from before and after it and one whose kernel was never captured. In the menu, `S` opens the list: the pre/post pair shares a row, the uncaptured snapshot cannot boot, and the snapshot from before the update boots with the old initramfs, its own subvolume and `catnip.overlay=1`.

- **Lockdown** (M8): with `editor.mode = "password"`, `E` asks for the password; a wrong one makes the prompt wait a second, keys typed meanwhile are dropped, the right one opens the editor and the edited entry boots. The next boot asks again, and nothing typed at the prompt reaches the serial log.
- **Secure Boot** (M8): OVMF's Secure Boot build with a test key enrolled as PK, KEK and db, written straight into its variable store, and Catnip Authenticode-signed with it (`xtask/src/secureboot.rs`). The editor is off by default, an unsigned image is refused with the error dialog, a signed "kernel" boots with any command line, and a Catnip with `secure_boot.policy = "strict"` hides its Linux entry and boots a signed UKI.
- **TPM** (M8): without a TPM, `LoaderTpm2ActivePcrBanks` is `0` and nothing is measured; with `swtpm`, `catnip.toml` is measured into PCR 5 and a kernel's command line into PCR 12, with the SHA-256 the test computes.
- **aarch64** (M8): the aarch64 build starts on QEMU `virt` with AAVMF, chainloads a copy of itself and shuts down.

### Releases

`cargo xtask release` builds `catnipx64.efi`, `catnipaa64.efi` and `catnipctl` with the release profile, the checkout's and cargo's paths remapped and, for the PE images, no PDB and lld's `/Brepro`, into `target/xtask/release/` with a `SHA256SUMS`. `--check` builds everything again in another target directory and fails unless the bytes are the same. A `v*` tag runs it in CI and publishes the files on the release page.

### Host tests

- The initramfs hooks (`cargo test -p catnipctl --test initramfs`): `sh` runs them with `mount` and the initramfs' own functions replaced by stubs, and the test checks what they mount where and what they do to the snapshot's `fstab`.
- The bundled themes, frame by frame: `cargo test` draws each at the three preview sizes and compares the result with the PNGs in [crates/catnip-preview/tests/golden](../crates/catnip-preview/tests/golden). A change meant to show is accepted by writing them again with `CATNIP_BLESS=1`; a failing run leaves the frame it drew next to the stored one as `*.actual.png`.
- The package's `check()` runs `cargo test -p catnip-core -p catnipctl`. These tests touch neither the ESP nor the EFI variables of the machine they run on, so they pass in a chroot or a clean build root.

### Fuzzing

`cargo xtask fuzz` runs the fuzz targets in [fuzz/](../fuzz/) (TOML, `catnip.toml`, BLS, PE headers, os-release, versions, globs, command-line checks, the editor fed random keys, PNG, QOI and BMP images, TrueType and PSF fonts, `theme.toml` loaded, laid out and drawn, the snapshot manifest, and the EFI variables the OS can write). CI fuzzes them for a minute each on every change to `catnip-core` or `catnip-ui`, and ten minutes each every night. A crash is uploaded as the `fuzz-artifacts` artifact of the run. To reproduce one:

```bash
gh run download RUN_ID -n fuzz-artifacts -D fuzz/artifacts
```

```bash
cd fuzz && cargo +nightly fuzz run TARGET artifacts/TARGET/crash-...
```

Once it is fixed, add a small input that covers the case to `fuzz/seeds/TARGET/`, and a unit test next to the code.

## Layout

| Path | What |
| --- | --- |
| `crates/catnip-core` | `no_std`: TOML parser, `catnip.toml`, BLS, PE and os-release readers, discovery, entry model, menu state machine, line editor and command-line checks, log ring buffer |
| `crates/catnip-ui` | `no_std`: canvas, dirty-rectangle compositor, PNG/QOI/BMP decoding, TrueType and PSF text, the theme loader, widgets and layout, the graphical menu |
| `crates/catnip-efi` | The UEFI binary, the only crate that talks to the firmware |
| `crates/catnipctl` | Linux CLI: `install`, `update`, `status`, `check`, `entries`, `overrides`, `snapshots sync \| capture \| list \| gc`, `rollback` |
| `crates/catnip-preview` | Desktop theme previewer, and the golden-image tests |
| `themes` | The built-in themes, `default-list` and `default-grid` |
| `xtask` | Build, image, run and test tooling; the font subsetter |
| `assets` | The embedded fonts (with their licences), logo and icons |
| `initramfs` | The overlay hooks for read-only snapshots: mkinitcpio (busybox and systemd), dracut |
| `packaging` | The AUR package; pacman hooks (update Catnip on the ESP, keep the snapshot menu in sync), the snapper plugin and systemd units |
| `tests/linux-init.rs` | The test `/init` that the Linux boot test runs |
| `fuzz` | cargo-fuzz targets for the parsers, with seed inputs |
| `docs` | This documentation, and [DESIGN.md](DESIGN.md) |
| `.github/workflows` | CI: lint, tests with QEMU, fuzzing |
