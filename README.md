# Catnip

A UEFI boot manager for Linux-first machines: themed from text files, snapshot-aware, with a safe kernel command-line editor.

**Status: 1.0 candidate (M8, hardening).** Catnip boots your machine every day: Linux through the kernel's EFI stub, Unified Kernel Images, Windows and any other EFI application, on x86_64 and aarch64, with Secure Boot (your own keys through sbctl, or shim) and TPM measurements. The [hardware test list](docs/hardware.md) is what stands between this and the 1.0 tag.

## What it does

- **Finds what there is to boot.** BLS entries (`/loader/entries`, as written for systemd-boot), Unified Kernel Images, Windows, other distributions' loaders, firmware setup, plus your own entries from `catnip.toml`. No configuration is needed when you have BLS entries or UKIs.
- **Draws a graphical menu from a theme.** A list or an icon grid, anti-aliased fonts, sharp at any resolution, in [themes](docs/themes.md) you write in TOML and preview on the desktop without rebooting. Without a graphics adapter, a text menu.
- **Lets you edit the command line safely.** `E` opens an [editor](docs/editor.md) that boots an edited line once and warns about typos (`nomodset`), duplicate parameters and a `root=PARTUUID=` the firmware cannot see.
- **Boots btrfs snapshots** with the kernel and initramfs they were taken with, read-only under an overlay, and [rolls back](docs/snapshots.md#rolling-back) to one.
- **Speaks systemd's Boot Loader Interface**, so `bootctl`, `systemctl reboot --boot-loader-entry=`, `systemd-analyze` and boot counting work with it ([more](docs/boot-loader-interface.md)).
- **Works with Secure Boot.** `catnipctl` signs Catnip with your [sbctl](https://github.com/Foxboron/sbctl) keys or installs it behind shim; the editor locks behind a password or turns off; the configuration and the command line handed to the kernel are measured into the TPM ([more](docs/secure-boot.md)).
- **Never leaves you without a menu.** A mistake in `catnip.toml` or a theme is reported with its line and column, the rest still applies, and `catnipctl check` finds it before you reboot.

## Quick start

On Arch Linux, build and install the package [`catnip-boot-git`](packaging/aur/catnip-boot-git/PKGBUILD), which builds the latest commit:

```bash
git clone https://github.com/TLia1/Catnip.git
```

```bash
cd Catnip/packaging/aur/catnip-boot-git && makepkg -si
```

Then try Catnip on the next boot only; your current boot loader stays installed and first:

```bash
sudo catnipctl install --bootnext
```

When it boots your system as you want, make it the boot loader:

```bash
sudo catnipctl install --set-first
```

[Installing](docs/installing.md) covers the details, installing from a chroot, and building without the package.

## Configuration

Catnip reads `/EFI/catnip/catnip.toml` on the ESP. Every key is optional. A minimal one for Arch with the ESP at `/boot`:

```toml
[boot]
timeout = 5                # seconds; 0 boots at once; -1 waits forever
default = "@saved"         # the entry booted last; or an id, or a glob such as "arch*"

[display]
theme = "default-grid"     # or "default-list", or a folder in /EFI/catnip/themes

[[entry]]
id = "arch"
title = "Arch Linux"
kernel = "/vmlinuz-linux"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=... rw"
```

Check it before rebooting:

```bash
sudo catnipctl check
```

## Documentation

| Page | For |
| --- | --- |
| [Installing](docs/installing.md) | Putting Catnip on the ESP, trying it, making it the boot loader, installing from a chroot |
| [Configuration](docs/configuration.md) | Every key of `catnip.toml` |
| [Themes](docs/themes.md) | Writing and previewing a theme, every widget and its keys |
| [The command-line editor](docs/editor.md) | Its keys, warnings and saved command lines |
| [Snapshots](docs/snapshots.md) | Booting btrfs snapshots, the overlay, rolling back |
| [The Boot Loader Interface](docs/boot-loader-interface.md) | `bootctl`, `systemctl` and boot counting |
| [`catnipctl`](docs/catnipctl.md) | Every command of the Linux tool |
| [Developing](docs/development.md) | Building, running in QEMU, tests, fuzzing, the layout of the repository |
| [Design](docs/DESIGN.md) | Why Catnip is built the way it is, and the roadmap |

## Keys in the menu

| Key | Does |
| --- | --- |
| Arrows, Home, End, PageUp, PageDown | Move |
| Enter | Boot the selected entry |
| `E` | Edit its command line |
| `S` or Tab | Its snapshots |
| `D` | Make it the default |
| `L` or F12 | The log |
| `P` | The problems found in the configuration, entries and theme |
| F1 or `H` | Help |

Every key but the ones that move and Esc can be changed in [`[keys]`](docs/configuration.md#keys).

## License

GPL-3.0-or-later, see [LICENSE](LICENSE).
