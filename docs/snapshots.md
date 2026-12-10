# Booting snapshots

Catnip boots btrfs snapshots (snapper, Timeshift, or plain numbered folders) as children of the entry they belong to, which shows a "12 snapshots" badge. `S` or Tab opens the list, newest first; Enter boots the selected one, `E` edits its command line first, Esc goes back. A snapper pre/post pair shares a row, and Left and Right pick the snapshot taken before or after the change.

- [How it works](#how-it-works)
- [Setting it up](#setting-it-up)
- [`/etc/catnip/catnipctl.toml`](#etccatnipcatnipctltoml)
- [Read-only snapshots and the overlay](#read-only-snapshots-and-the-overlay)
- [Rolling back](#rolling-back)
- [Styling the list](#styling-the-list)

## How it works

A snapshot from two weeks ago holds the kernel modules of two weeks ago, so it must boot the kernel of two weeks ago. With the ESP at `/boot`, kernels and initramfs images are not in any snapshot. So `catnipctl` copies them into a store on the ESP (`/EFI/catnip/store/<sha256>-<name>`, so snapshots sharing a kernel share its files) before each snapshot and each kernel update, and writes `/EFI/catnip/snapshots.toml`, which the bootloader reads. A snapshot whose kernel was never captured is listed with the reason and cannot boot.

Snapshots boot with the parent entry's command line, with `rootflags=subvol=` pointing at the snapshot and `catnip.overlay=1` added.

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

The package's hooks keep this up to date:

| Hook | When | Runs |
| --- | --- | --- |
| `00-catnip-capture.hook` | Before pacman changes a kernel or initramfs generator (before snap-pac's pre snapshot) | `catnipctl snapshots capture` |
| `95-catnip-sync.hook` | After the initramfs is rebuilt | `catnipctl snapshots sync` |
| The snapper plugin (`/usr/lib/snapper/plugins/50-catnip`) | Before snapper snapshots `/`; after a create, delete or rollback | `catnipctl snapshots capture`; then `catnip-snapshots-sync.service`, which runs `catnipctl snapshots sync` |
| `catnip-snapshots-sync.path` | When `/.snapshots` changes, as a fallback | `catnip-snapshots-sync.service` |

## Setting it up

1. Install the [package](installing.md), which brings the hooks.
2. Add the overlay hook to your initramfs. With mkinitcpio, add `catnip-overlay` to `HOOKS` in `/etc/mkinitcpio.conf`, after `filesystems` (with the `systemd` hook, use `sd-catnip-overlay` instead). Dracut picks up its module, `90catnip-overlay`, by itself. Rebuild the images:

   ```bash
   sudo mkinitcpio -P
   ```

3. Build the menu:

   ```bash
   sudo catnipctl snapshots sync
   ```

`catnipctl snapshots capture` warns when the initramfs it captures has no overlay hook. Snapper snapshots of `/` in `/.snapshots` need no settings; anything else goes in `/etc/catnip/catnipctl.toml`.

## `/etc/catnip/catnipctl.toml`

`catnipctl`'s own settings. Without the file, snapper's `/.snapshots` is used if it exists.

```toml
[snapshots]
store_max_mb = 1024          # the store's budget on the ESP

[[snapshots.group]]
id = "root"
provider = "snapper"         # snapper | timeshift | directory
path = "/.snapshots"
attach = "@default"          # the entry they belong to: an id, a glob, or @default
# subvolume = "/@snapshots/{name}/snapshot"
```

| Key | Default | Meaning |
| --- | --- | --- |
| `snapshots.store_max_mb` | `1024` | 16 to 1048576 MiB. Past it, the oldest snapshots leave the menu, and `catnipctl` says so. |
| `group.id` | required | Names the group; part of each snapshot's entry id. Letters, digits, `-`, `_` and `.`. |
| `group.provider` | `"snapper"` | `"snapper"`: `<path>/<number>/info.xml` and `<path>/<number>/snapshot`. `"timeshift"`: `<path>/<YYYY-MM-DD_hh-mm-ss>/@`. `"directory"`: `<path>/<number>`, any subvolumes named by number. |
| `group.path` | `/.snapshots` for snapper | Where the provider's snapshots are |
| `group.attach` | `"@default"` | The entry the snapshots belong to: an entry id, a glob over ids, or `"@default"`, the default entry |
| `group.subvolume` | from the mount table | Each snapshot's btrfs subvolume, `{name}` being its folder's name. Needed only when the mount table cannot tell, such as in a chroot or when building an image. |

A mistake in this file is an error with its line and column; `catnipctl` does not guess.

## Read-only snapshots and the overlay

Snapper snapshots are read-only, and systemd does not boot well on a read-only root. Catnip boots them with `catnip.overlay=1`, which the initramfs hook turns into an overlay: the snapshot underneath, read-only, and a tmpfs on top, so the system runs normally and every change is gone at reboot.

## Rolling back

To keep a snapshot, make it the system again:

```bash
sudo catnipctl rollback 142 --dry-run   # say what would change
```

```bash
sudo catnipctl rollback 142             # then reboot
```

On a flat layout (`rootflags=subvol=@`), `@` is kept as `@.pre-rollback-<date>` and replaced by a writable snapshot of 142; an entry that boots the default subvolume gets `snapper rollback` instead. If 142 had another kernel, its kernel and initramfs are copied back onto the ESP, then the snapshots are synced again. `--group ID` picks the group when there are several; `--yes` does not ask first.

## Styling the list

A theme styles the list with a [`snapshots` widget](themes.md#snapshots): by default a card over the dimmed menu, or with `style = "panel"` a panel placed like any widget, with its own date format, fonts, colours and row styles. `discovery.snapshots = false` in `catnip.toml` hides snapshots from the menu.
