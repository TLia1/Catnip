# Catnip

A UEFI boot manager for Linux-first machines: themed from text files, snapshot-aware, with a safe kernel command-line editor. See [docs/DESIGN.md](docs/DESIGN.md).

**Status: M7 (daily driver).** Catnip reads `/EFI/catnip/catnip.toml`, finds what there is to boot, shows a [graphical menu](#graphics) drawn by a [theme](#themes) (or a text one without a graphics adapter), counts down to the default entry and boots it: Linux through the kernel's EFI stub, with a command line and initrds served over LoadFile2, Unified Kernel Images and any other EFI application by chainloading. A boot that fails shows the EFI status and returns to the menu; `L` or F12 opens the log. `E` opens a [command-line editor](#the-command-line-editor) that boots an edited line once. `S` or Tab opens an entry's [snapshots](#snapshots), each booted with the kernel and initramfs it was taken with. It speaks systemd's [Boot Loader Interface](#the-boot-loader-interface), so `bootctl`, `systemctl reboot --boot-loader-entry=` and `systemd-bless-boot` work with it, and [`catnipctl install`](#installing) makes it your boot loader.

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
default = "@saved"       # the entry booted last; or an id, or a glob such as "arch*"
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

Mistakes never leave you without a menu. Unknown keys, wrong types and missing files are listed as problems, with file, line and column, in a banner above the menu and in full behind `P`. A file that does not parse puts Catnip in safe mode: built-in defaults and discovered entries (the `[debug]` table still applies if it comes before the error). `catnipctl check` runs the same parser, discovery and theme loader on Linux, so you can catch them before rebooting:

```text
$ sudo catnipctl check
ESP: /boot
Configuration: /boot/EFI/catnip/catnip.toml
Theme: default-list ("Default list", built in)
/boot/EFI/catnip/catnip.toml:2:1: warning: unknown key `boot.timout`; did you mean `timeout`?

Menu:
* arch             Arch Linux                       \vmlinuz-linux
    arch-fallback  Arch Linux (fallback initramfs)  \vmlinuz-linux
  auto-windows     Windows Boot Manager             \EFI\Microsoft\Boot\bootmgfw.efi
  ...
```

## Graphics

The menu is drawn with the firmware's Graphics Output Protocol at the display's native resolution, in a [theme](#themes); the default is a dark gradient, the entries in a centred panel, details for the selected entry in a monospace font, hints at the bottom. Text is anti-aliased TrueType (Inter and Noto Sans Mono, embedded; see [assets/fonts](assets/fonts/README.md)) and sharp at any scale. The editor, the log, the problems list and the error dialog are drawn the same way.

```toml
[display]
resolution = "native"    # the display's preferred mode (EDID), else the firmware's current one; "keep"; or "1920x1080"
scale = "auto"           # 1 up to 1200 pixels tall, 1.5 up to 1800, 2 above; or a number from 0.5 to 8
```

Only what changes is redrawn and copied to the screen, so keys answer within a frame. In QEMU the first frame comes about 50 ms after Catnip starts (the target is 300 ms), and keys take under 7 ms at 1920x1080. A hidden menu that boots without a key press sets up no graphics at all. Without a GOP (`-vga none`, a serial console, some servers), or if the screen buffers cannot be allocated, Catnip falls back to the text menu, which works as before. Before booting, the screen is cleared to black and the mode is left for the kernel's `efifb` or `simpledrm`.

## Themes

Everything on the menu screen comes from a theme: a folder holding a `theme.toml` and its images and fonts, on the ESP under `/EFI/catnip/themes/<name>/`. Two are built in, `default-list` (the default) and `default-grid`, an icon grid in the manner of rEFInd; their files are in [themes/](themes/) to copy from.

```toml
[display]
theme = "default-grid"   # a folder in /EFI/catnip/themes, or a built-in theme

[theme_overrides]        # merged over the theme: recolour it without copying it
palette.accent = "#f5c2e7"
```

A theme has a palette, a background (a colour, a gradient or an image), fonts (TrueType `.ttf`, or PSF bitmap fonts), and a list of widgets, each placed by `anchor`, `offset` and `size`: `menu`, `label`, `image`, `rect`, `countdown` (text or a bar), `clock`, `hints`, `details`, `snapshots` and `message`. Sizes are logical pixels, scaled with the display, or percentages of the screen such as `"100% - 96"`; labels are templates such as `"{selected.title}"` or `"Booting in {seconds} s"`. A theme can `extends` another and change only what it needs to:

```toml
[theme]
name = "Mine"
format = 1
extends = "default-list"   # everything not set here

[palette]
accent = "#a6e3a1"

[background]
image = "wallpaper.png"    # next to this theme.toml
fit = "cover"
overlay = "$bg/60"         # a tint over the image, for contrast
```

A menu widget's `style` is `list` or `grid`, and switching is that one line: every other key of the menu keeps its meaning. In a grid the arrows move in two dimensions, and from an entries menu down into a tools menu (firmware setup, reboot, shut down) and back.

Icons are found by name, first hit wins: the entry's `icon` key, then its os-release `ID` and each `ID_LIKE`, then `generic-linux` or `generic-efi`; for each name, `icons/<name>.png` in the theme (and the themes it extends), then `/EFI/catnip/icons/<name>.png`, then the built-in set ([assets/icons](assets/icons/README.md)).

A theme can never cost you the menu. A wrong value is reported with its line and the rest of the theme still applies; an image that cannot be read is left out, a font replaced by the built-in bitmap font; a `theme.toml` that does not parse, or has no menu, gives way to the built-in default. Each one is listed behind `P` and by `catnipctl check`.

### Previewing a theme

`catnip-preview` draws a theme on the desktop with the bootloader's own code, over a fixture menu, and redraws it whenever one of the theme's files changes, so writing a theme never needs a reboot:

```bash
cargo run -p catnip-preview -- themes/default-grid
```

The arrows, Enter, `E`, `L`, `P` and Esc work as in Catnip; F5 reloads, F6 cycles 1366x768, 1920x1080 and 3840x2160, F7 the display scales. `--esp /boot` finds themes, fonts and icons on an ESP, `--config` reads a `catnip.toml`'s `display.theme` and `[theme_overrides]`, `--fixtures FILE` replaces the menu ([the default](crates/catnip-preview/fixtures/default.toml)). Without a window, `--screenshot out.png --size 3840x2160` writes one frame and `--check` prints the theme's problems.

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
| Ctrl+S | Save the command line for later boots, then boot |
| Ctrl+O | Put back the entry's own command line, when a saved one is in use |
| Esc | Back to the menu |

Warnings appear under the line as you type, and none of them stops you booting: parameter names within two typos of a known one (`nomodset` → `nomodeset`, out of some 370 kernel, systemd, dracut and mkinitcpio parameters), `systemd.unit=` targets, a parameter given twice, an unbalanced `"`, a line over the kernel's 2048 bytes, and `root=PARTUUID=` or `resume=PARTUUID=` naming a partition the firmware cannot see (with the closest one it can). The chips come from `editor.presets`:

```toml
[editor]
mode = "enabled"         # "disabled" turns `E` off
presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]
```

Ctrl+S saves the edited command line for later boots, then boots it. Saved lines live in an EFI variable (`CatnipOverrides`, 4 KiB at most), never in `catnip.toml` or a BLS file; an entry using one shows an `edited` note, and in its editor Ctrl+O brings back the entry's own line (saving that forgets the saved one). A saved line whose entry disappears, say after a kernel update renamed its BLS file, is dropped. From Linux, `catnipctl overrides` lists them, `clear [ID]` forgets them, and `promote ID` writes one into `catnip.toml` or the entry's BLS file:

```text
$ sudo catnipctl overrides
arch
  saved: root=PARTUUID=... rw quiet nomodeset
  own:   root=PARTUUID=... rw quiet
$ sudo catnipctl overrides promote arch
Wrote the command line of arch into /boot/EFI/catnip/catnip.toml, and forgot the saved one.
```

`mode = "password"` arrives with the lockdown in M8; until then `password` disables the editor. Under Secure Boot a UKI ignores any command line it is given, so there `E` on a UKI explains that and shows the line it embeds.

Over a serial console (`cargo xtask run --headless`), Ctrl+letter arrives as control codes and always works, but whether the firmware decodes a terminal's Home, End, F-key and Ctrl+arrow sequences depends on the firmware: use Ctrl+A, Ctrl+E, Ctrl+P and Enter.

## Snapshots

Catnip boots btrfs snapshots (snapper, Timeshift, or plain numbered folders) as children of the entry they belong to, which shows a "12 snapshots" badge. `S` or Tab opens the list, newest first; Enter boots the selected one, `E` edits its command line first, Esc goes back. A snapper pre/post pair shares a row, and Left and Right pick the snapshot taken before or after the change.

A snapshot from two weeks ago holds the kernel modules of two weeks ago, so it must boot the kernel of two weeks ago. With the ESP at `/boot`, kernels and initramfs images are not in any snapshot: `catnipctl` copies them into a store on the ESP (`/EFI/catnip/store/<sha256>-<name>`, so snapshots sharing a kernel share its files) before each snapshot and each kernel update, and writes `/EFI/catnip/snapshots.toml`, which the bootloader reads. A snapshot whose kernel was never captured is listed with the reason and cannot boot.

```text
$ sudo catnipctl snapshots list
/boot/EFI/catnip/snapshots.toml, written 2026-12-10T16:53:10+01:00

Group "root" (snapper), attached to @default → "arch"
  No.  Date              Kind         Kernel          Description
  143  2026-12-08 22:16  post of 142  6.12.5-arch1-1  pacman -Syu
  142  2026-12-08 22:14  pre          6.12.4-arch1-1  pacman -Syu
  141  2026-12-01 09:00  single       6.12.4-arch1-1  timeline
  140  2026-11-20 09:00  single       6.11.9-arch1-1  before trying the nvidia driver  [cannot boot: no initramfs was captured for 6.11.9-arch1-1]

Store: 5 file(s), 35 MiB
```

Snapper snapshots are read-only, and systemd does not boot well on a read-only root. Catnip boots them with `catnip.overlay=1`, which an initramfs hook turns into an overlay: the snapshot underneath, read-only, and a tmpfs on top, so the system runs normally and every change is gone at reboot. To keep a snapshot, roll back to it:

```bash
sudo catnipctl rollback 142 --dry-run   # say what would change
sudo catnipctl rollback 142             # then reboot
```

On a flat layout (`rootflags=subvol=@`), `@` is kept as `@.pre-rollback-<date>` and replaced by a writable snapshot of 142; an entry that boots the default subvolume gets `snapper rollback` instead. If 142 had another kernel, its kernel and initramfs are copied back onto the ESP, then the snapshots are synced again.

The [package](#installing) installs `catnipctl`, the pacman hooks, the snapper plugin, the systemd units and the initramfs hooks. Add `catnip-overlay` to `HOOKS` in `/etc/mkinitcpio.conf`, after `filesystems`, and rebuild the images and the menu:

```bash
sudo mkinitcpio -P
```

```bash
sudo catnipctl snapshots sync
```

With the `systemd` hook in `HOOKS`, use `sd-catnip-overlay` instead; dracut picks up its module (`90catnip-overlay`) by itself. `catnipctl snapshots capture` warns when the initramfs it captures has no hook. Snapper snapshots of `/` in `/.snapshots` need no settings; anything else goes in `/etc/catnip/catnipctl.toml`:

```toml
[snapshots]
store_max_mb = 1024          # past it, the oldest snapshots leave the menu (it says so)

[[snapshots.group]]
id = "root"
provider = "snapper"         # snapper | timeshift | directory
path = "/.snapshots"
attach = "@default"          # the entry they belong to: an id, a glob, or @default
```

A theme styles the list with a `snapshots` widget: by default a card over the dimmed menu, or with `style = "panel"` a panel placed like any widget, with `date_format`, `font`, `color`, `background`, `border`, `padding`, `row.selected` and `row.disabled`.

## Requirements

- `rustup`. The toolchain and the UEFI targets in `rust-toolchain.toml` install themselves on the first build.
- `qemu-system-x86_64` and OVMF (Arch: `qemu-desktop edk2-ovmf`; Debian/Ubuntu: `qemu-system-x86 ovmf`; Fedora: `qemu-system-x86 edk2-ovmf`). Set `CATNIP_OVMF_CODE` and `CATNIP_OVMF_VARS` if your OVMF lives somewhere unusual.
- No root: the disk image is written in user space.
- For the Linux boot test: a readable kernel image (found at `/usr/lib/modules/$(uname -r)/vmlinuz`, or set `CATNIP_TEST_KERNEL`) and a static glibc to link the test `/init` (Arch: `glibc`; Debian/Ubuntu: `libc6-dev`; Fedora: `glibc-static`). Without a kernel the test is skipped.

## Commands

```bash
cargo xtask run                 # build, write a GPT disk with a FAT32 ESP, boot it in QEMU
cargo xtask run --headless      # same, without a display adapter: the text menu, on the terminal
cargo xtask run --config my.toml
                                # boot with your own catnip.toml (checked first)
cargo xtask run --kernel /usr/lib/modules/$(uname -r)/vmlinuz
                                # also put a kernel, a test initramfs and an entry for them on the ESP
cargo xtask build --release     # target/xtask/x86_64-release/catnipx64.efi
cargo xtask build --arch aarch64
cargo xtask test                # unit tests, no_std builds, QEMU boot tests
cargo xtask test graphics editor
                                # only those QEMU tests (menu, safe-mode, persistence, graphics, theme, linux, editor, snapshots)
cargo xtask lint                # rustfmt check + Clippy (host and UEFI targets)
cargo xtask fuzz --time 60      # fuzz the parsers and the editor, a minute each (needs nightly and cargo-fuzz)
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

`cargo xtask test` boots QEMU ten times, with copies of Catnip standing in for Windows, a UKI and a kernel (each reports where it was loaded from and with which options). The menu, graphics, Linux and snapshots tests have a display adapter, so the menu is in graphics; the safe-mode and editor tests have none, so it is in text:

- **Menu**: a disk with an ESP and an XBOOTLDR partition, at the resolution `display.resolution` names, manual entries (one a sub-entry with a hotkey), BLS entries (a duplicate, one out of tries, one broken), a UKI, Windows and a hidden EFI shell. It checks the order of the menu and the editor on the broken entry: a typo warning, Tab completion, a preset chip, and Ctrl+P to fix its kernel path before booting it. It checks the error dialog for a kernel that is not an EFI image, boots the UKI with an edited command line, throws an edit away, chainloads the XBOOTLDR entry and "Windows" in turn, and shuts down.
- **Graphics** (the M4 gate), on a release build, at 1920x1080 and at 2560x1600: the first frame must come within 300 ms of Catnip starting, and at 1920x1080 each key's frame within 16 ms (with KVM; under TCG the times are only printed). Screenshots over QMP check the frame's size and background and that Down moves the selection one row.
- **Theme**: a theme on the ESP extends the grid and `[theme_overrides]` recolours it; the arrows move through the grid and down to the tools and back, and a screenshot shows the overridden accent. A second disk's theme has a syntax error, which is reported with its line while the built-in default draws the menu.
- **Persistence** (M7): copies of Catnip chainload one another in one QEMU, sharing its NVRAM. `@saved` picks the entry booted last; `D` makes the UKI the default, which wins over `@saved`; a command line saved with Ctrl+S reaches the next boots without the editor. Booting a BLS entry with a boot counter renames `counted+3-0.conf` to `counted+2-1.conf`, which the test checks on the disk image afterwards.
- **Safe mode**: a `catnip.toml` with a syntax error is reported with its line, and the countdown boots the discovered default.
- **Linux**: a hidden menu boots the BLS entry picked by a `default` glob without a key press or any graphics; the real kernel's `/init` checks the exact command line (from two `options` lines) and both initrds.
- **Editor** (the M3 gate): an entry whose `root=PARTUUID=` has a typo gets a warning naming the disk's real root partition; the test fixes the typo in the editor and boots, and the kernel's `/init` checks it received the fixed line.
- **Snapshots** (the M6 gate, as far as QEMU goes): the built `catnipctl` captures the kernel and initramfs, as the pacman hook does before an update; the "update" then replaces both on the ESP (the same kernel under a bumped version, an initramfs with another marker), and `catnipctl snapshots sync` lists a snapper tree with snapshots from before and after it and one whose kernel was never captured. In the menu, `S` opens the list: the pre/post pair shares a row, the uncaptured snapshot cannot boot, and the snapshot from before the update boots with the old initramfs, its own subvolume and `catnip.overlay=1`.

Every test disk has an empty "Linux root" partition with a fixed PARTUUID, for the editor's partition checks.

The initramfs hooks are tested on the host too (`cargo test -p catnipctl --test initramfs`): `sh` runs them with `mount` and the initramfs' own functions replaced by stubs, and the test checks what they mount where and what they do to the snapshot's `fstab`.

The bundled themes are also checked on the host, frame by frame: `cargo test` draws each at the three preview sizes and compares the result with the PNGs in [crates/catnip-preview/tests/golden](crates/catnip-preview/tests/golden). A change meant to show is accepted by writing them again with `CATNIP_BLESS=1`; a failing run leaves the frame it drew next to the stored one as `*.actual.png`.

`cargo xtask fuzz` runs the fuzz targets in `fuzz/` (TOML, `catnip.toml`, BLS, PE headers, os-release, versions, globs, command-line checks, the editor fed random keys, PNG, QOI and BMP images, TrueType and PSF fonts, `theme.toml` loaded, laid out and drawn, the snapshot manifest, and the EFI variables the OS can write); CI fuzzes them on every change to `catnip-core` or `catnip-ui` and every night.

Under `cargo xtask run`, the serial port is on your terminal: log lines appear there, and keys typed there reach the firmware. Everything else goes after `--`, straight to QEMU, for example `cargo xtask run -- -smp 4`.

## Installing

On Arch, the AUR package [`catnip-git`](packaging/aur/catnip-git/PKGBUILD) builds Catnip and `catnipctl` and installs them with the pacman hooks, the snapper plugin and the initramfs hooks; `makepkg -si` in that folder builds the latest commit on GitHub. A package never touches the ESP. `catnipctl install` does, once, and from then on the package's hook runs `catnipctl update` after every upgrade:

```bash
sudo catnipctl install --bootnext
```

That copies `catnipx64.efi` to `/EFI/catnip/` on the ESP (found at `/efi`, `/boot` or `/boot/efi`; or `--esp DIR`), adds a "Catnip" boot entry at the end of the firmware's boot order, and sets `BootNext`, so the next boot, and only that one, starts Catnip. Your current boot loader stays installed and first. Kernels must sit on a FAT volume: the ESP (Arch's layout with the ESP at `/boot`) or an XBOOTLDR partition; BLS entries written by `kernel-install` or for systemd-boot are picked up as they are. Secure Boot must be off; signing comes in M8. Check what Catnip will show before rebooting:

```bash
sudo catnipctl check
```

Once it boots your system as you want, make it the boot loader:

```bash
sudo catnipctl install --set-first
```

The old boot loader stays in the boot order, after Catnip, and the firmware's boot menu still reaches it. `--removable` also installs Catnip as `/EFI/BOOT/BOOTX64.EFI`, for firmware that forgets boot entries (it replaces whatever is there), and `--no-nvram` only copies the files. Without the package, build it and pass the binary:

```bash
cargo xtask build --release
```

```bash
sudo cargo run --release -p catnipctl -- install --source target/xtask/x86_64-release/catnipx64.efi --bootnext
```

Without BLS entries, write a `catnip.toml` like the one above to `/boot/EFI/catnip/catnip.toml`, with `options` holding your command line without `initrd=` arguments (Catnip passes initrds itself). This prints the running system's:

```bash
sed -E 's/(^| )(initrd|BOOT_IMAGE)=[^ ]*//g' /proc/cmdline
```

`catnipctl status` shows the installed version, Secure Boot, what the last boot recorded and the menu the next boot will show.

## The Boot Loader Interface

Catnip implements systemd's [Boot Loader Interface](https://systemd.io/BOOT_LOADER_INTERFACE/): it tells the OS which loader booted it, from which ESP, which entry and how long each step took (`systemd-analyze` reads that), and it reads the variables the OS sets. The default entry is, first match wins:

1. `LoaderEntryOneShot`, for the next boot only: `systemctl reboot --boot-loader-entry=ID`, `bootctl set-oneshot ID`, or `catnipctl entries oneshot ID`;
2. `LoaderEntryDefault`: `bootctl set-default ID`, `catnipctl entries set-default ID`, or `D` in the menu on the selected entry;
3. `boot.default` in `catnip.toml`, where `"@saved"` is the entry booted last;
4. the first entry not out of boot tries.

`systemctl reboot --boot-loader-menu=SECS` shows the menu on the next boot with that countdown (0 waits), and `bootctl set-timeout` overrides `boot.timeout` (`menu-force` waits, `menu-hidden` or 0 hides the menu, `menu-disabled` hides it with no key to open it). Ids are those `catnipctl entries` lists; a BLS entry's file name (`arch.conf`) works too.

```text
$ sudo catnipctl entries
* arch          Arch Linux (6.12.4-arch1-1)  \vmlinuz-linux  [edited]
  arch-lts      Arch Linux LTS               \vmlinuz-linux-lts
  auto-windows  Windows Boot Manager         \EFI\Microsoft\Boot\bootmgfw.efi
  ...

Default: arch (LoaderEntryDefault)
```

With `boot.counting = true`, Catnip does systemd's [Automatic Boot Assessment](https://systemd.io/AUTOMATIC_BOOT_ASSESSMENT/): a BLS entry or UKI named `arch+3-0.conf` has three tries; Catnip renames it to `arch+2-1.conf` before booting it (the only file it ever writes), and `systemd-bless-boot` removes the counter once the system reaches `boot-complete.target`. An entry out of tries goes last and is never the default on its own, so a broken update falls back to the previous kernel, and the snapshot from before the update is one key away. `kernel-install` adds the counter when `/etc/kernel/tries` holds a number.

```toml
[boot]
counting = true
```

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
| `.github/workflows` | CI: lint, tests with QEMU, fuzzing |

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
