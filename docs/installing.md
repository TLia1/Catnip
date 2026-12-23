# Installing Catnip

Catnip is two programs: the bootloader, `catnipx64.efi`, which lives on the ESP, and `catnipctl`, which installs and manages it from Linux. Installing the package never touches the ESP: `catnipctl install` does, once, and the package's pacman hook keeps it up to date after that.

- [Before you start](#before-you-start)
- [On Arch Linux](#on-arch-linux)
- [Trying it, then making it the boot loader](#trying-it-then-making-it-the-boot-loader)
- [Installing from a chroot](#installing-from-a-chroot)
- [Without the package](#without-the-package)
- [Writing a `catnip.toml`](#writing-a-catniptoml)
- [Going back](#going-back)

## Before you start

- A UEFI machine, booted in UEFI mode (`/sys/firmware/efi` exists), x86_64 or aarch64.
- Secure Boot off, or set up with your own keys or shim: see [Secure Boot](secure-boot.md). `catnipctl install` signs Catnip when sbctl has keys.
- Kernels on a FAT volume: the ESP (Arch's layout with the ESP at `/boot`) or an XBOOTLDR partition. BLS entries written by `kernel-install` or for systemd-boot are picked up as they are.
- The ESP mounted at `/efi`, `/boot` or `/boot/efi`, or pass `--esp DIR` to `catnipctl`.

## On Arch Linux

The package [`catnip-boot-git`](../packaging/aur/catnip-boot-git/PKGBUILD) builds the latest commit on GitHub and installs:

| What | Where |
| --- | --- |
| The bootloader | `/usr/lib/catnip/catnipx64.efi` |
| `catnipctl` | `/usr/bin/catnipctl` |
| The bundled themes | `/usr/share/catnip/themes/` |
| pacman hooks: update Catnip on the ESP, keep the snapshot menu in sync | `/usr/share/libalpm/hooks/` |
| The snapper plugin, the systemd units | `/usr/lib/snapper/plugins/`, `/usr/lib/systemd/system/` |
| The initramfs hooks for [snapshots](snapshots.md) | `/usr/lib/initcpio/`, `/usr/lib/dracut/modules.d/` |
| This documentation | `/usr/share/doc/catnip/` |

```bash
git clone https://github.com/TLia1/Catnip.git
```

```bash
cd Catnip/packaging/aur/catnip-boot-git && makepkg -si
```

The build needs `rustup`; the pinned toolchain and the UEFI targets install themselves.

Up to 1.1.0 the packages were called `catnip` and `catnip-git`. The AUR's `catnip` is another program, so they are now `catnip-boot` and `catnip-boot-git`. When you upgrade from an old one, pacman asks whether to remove it: answer yes. Catnip on the ESP and your configuration stay.

## Trying it, then making it the boot loader

```bash
sudo catnipctl install --bootnext
```

That copies `catnipx64.efi` to `/EFI/catnip/` on the ESP, copies the bundled themes next to it (never over files you changed), adds a "Catnip" boot entry at the end of the firmware's boot order, and sets `BootNext`, so the next boot, and only that one, starts Catnip. Your current boot loader stays installed and first.

Check what Catnip will show before rebooting:

```bash
sudo catnipctl check
```

Once it boots your system as you want, make it the boot loader:

```bash
sudo catnipctl install --set-first
```

The old boot loader stays in the boot order, after Catnip, and the firmware's boot menu still reaches it. `catnipctl status` shows the installed version, Secure Boot, what the last boot recorded and the menu the next boot will show.

| Option | Does |
| --- | --- |
| `--esp DIR` | The ESP's mount point, if it is not at `/efi`, `/boot` or `/boot/efi` |
| `--bootnext` | Boot Catnip on the next boot only |
| `--set-first` | Put Catnip first in the boot order |
| `--removable` | Also install as `/EFI/BOOT/BOOTX64.EFI`, for firmware that forgets boot entries (replaces whatever is there) |
| `--no-nvram` | Copy the files only; make no boot entry |
| `--source FILE` | Install this `catnipx64.efi` instead of the packaged one |

From then on, every package upgrade runs `catnipctl update`, which replaces Catnip on the ESP if the package's is newer.

## Installing from a chroot

You can install Catnip while setting up a system from a live ISO, inside `arch-chroot`:

1. Mount the new system and its ESP before entering the chroot, as for any boot loader:

   ```bash
   mount /dev/nvme0n1p2 /mnt
   ```

   ```bash
   mount /dev/nvme0n1p1 /mnt/boot
   ```

   ```bash
   arch-chroot /mnt
   ```

2. Build the package as a normal user (`makepkg` refuses to run as root), then install it as root. `makepkg -si` works too if that user can use `sudo` in the chroot.

   ```bash
   su - youruser -c 'cd Catnip/packaging/aur/catnip-boot-git && makepkg -s'
   ```

   ```bash
   pacman -U /home/youruser/Catnip/packaging/aur/catnip-boot-git/catnip-boot-git-*.pkg.tar.zst
   ```

   If the ESP is not mounted yet, the package's hook says Catnip is not on any ESP and carries on.

3. Install it on the ESP:

   ```bash
   catnipctl install --set-first
   ```

Inside a chroot, udev's database (`/run/udev`) is empty, so `catnipctl` reads the ESP's partition type and PARTUUID straight from the disk's partition table. `arch-chroot` mounts `efivarfs` when the live system booted in UEFI mode, so the boot entry can be made from there.

Building a disk image, or a chroot with no `efivarfs`: install the files only and let the firmware find Catnip at the fallback path:

```bash
catnipctl install --esp /boot --no-nvram --removable
```

## Without the package

Build the bootloader and `catnipctl` from the repository (see [development.md](development.md) for requirements):

```bash
cargo xtask build --release
```

```bash
sudo cargo run --release -p catnipctl -- install --source target/xtask/x86_64-release/catnipx64.efi --bootnext
```

Without the package there are no pacman hooks: run `catnipctl update --source ...` after rebuilding, and `catnipctl snapshots sync` after kernel updates if you use [snapshots](snapshots.md).

## Writing a `catnip.toml`

With BLS entries (systemd-boot's `/loader/entries/*.conf`) or Unified Kernel Images, Catnip needs no configuration. Otherwise, write `/boot/EFI/catnip/catnip.toml` with an entry for your kernel. For Arch with the ESP at `/boot`:

```toml
[boot]
timeout = 5
default = "@saved"         # the entry booted last

[[entry]]
id = "arch"
title = "Arch Linux"
kernel = "/vmlinuz-linux"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=... rw"

[[entry]]
id = "arch-fallback"
parent = "arch"
title = "Arch Linux (fallback initramfs)"
initrd = ["/intel-ucode.img", "/initramfs-linux-fallback.img"]
```

`options` is your command line without `initrd=` arguments: Catnip passes initrds itself. This prints the running system's:

```bash
sed -E 's/(^| )(initrd|BOOT_IMAGE)=[^ ]*//g' /proc/cmdline
```

Every key is described in [configuration.md](configuration.md).

## Going back

Catnip never removes the boot loader you had. To boot it again, pick it in the firmware's boot menu, or put it first again with `efibootmgr --bootorder`. Removing the package leaves Catnip on the ESP and in the boot order: put another boot loader first before you remove it, then delete `/EFI/catnip` from the ESP and its entry with `efibootmgr --delete-bootnum --bootnum XXXX` if you want it gone.
