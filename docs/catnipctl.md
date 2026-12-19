# `catnipctl`

`catnipctl` installs Catnip and manages it from Linux. It reads the ESP with the bootloader's own parsers, so what it shows is what the next boot will show. Most commands need root, to read the ESP and the EFI variables. Each command has `--help`.

Commands that look at the ESP find it among `/efi`, `/boot` and `/boot/efi`, or take `--esp DIR`; an Extended Boot Loader partition is found the same way, or given with `--xbootldr DIR`.

| Command | Does |
| --- | --- |
| [`install`](#install-and-update) | Put Catnip on the ESP and give it a boot entry |
| [`update`](#install-and-update) | Replace Catnip on the ESP with the packaged one, if newer |
| [`status`](#status) | The installed Catnip, the last boot, the next boot's menu |
| [`check`](#check) | Check `catnip.toml`, the boot entries and the theme |
| [`entries`](#entries) | List the entries; set the default or the next boot's entry |
| [`overrides`](#overrides) | List, clear or promote command lines saved from the editor |
| [`snapshots`](#snapshots) | Sync, capture, list or clean up the snapshots Catnip boots |
| [`rollback`](#rollback) | Make a snapshot the system again |
| [`password`](#password) | Hash a password for the editor's lockdown |
| [`handoff`](#handoff) | The frame Catnip leaves for the OS, and its pictures |

## `install` and `update`

```text
catnipctl install [--esp DIR] [--source FILE] [--removable] [--set-first | --bootnext] [--no-nvram]
                  [--sign | --no-sign] [--shim FILE]
catnipctl update  [--esp DIR] [--source FILE] [--force] [--sign | --no-sign]
```

`install` copies the bootloader to `ESP/EFI/catnip/catnipx64.efi` and the bundled themes to `ESP/EFI/catnip/themes` (only files that are missing), then creates or updates the "Catnip" boot entry, at the end of the boot order. See [installing.md](installing.md) for the options.

`update` replaces `catnipx64.efi` on the ESP when the packaged one is newer, and `EFI/BOOT/BOOTX64.EFI` (or `EFI/BOOT/grubx64.efi` behind shim) too if that is a copy of Catnip. It does nothing when Catnip is not on the ESP, or when no ESP is mounted. The package's pacman hook runs it after every upgrade. `--force` also installs an older or equal version. Catnip is compared by its Authenticode hash, which leaves the signature out, so a signed copy of the packaged version counts as up to date.

On aarch64 the names are `catnipaa64.efi` and `BOOTAA64.EFI`.

When [sbctl](https://github.com/Foxboron/sbctl) is installed and has keys, both sign the copy they write with `sbctl sign` before it replaces the old one, and `update` signs an installed copy of the packaged version that is not signed yet. `--sign` fails if sbctl has no keys; `--no-sign` never signs. With Secure Boot on and nothing signed, they warn: the firmware would refuse Catnip at the next boot.

`--shim FILE` installs a signed shim (and MokManager, from the same folder) as `ESP/EFI/catnip/shimx64.efi`, and points the boot entry at it, with Catnip's path as its load option. See [Secure Boot](secure-boot.md).

## `status`

```text
catnipctl status [--esp DIR] [--xbootldr DIR]
```

The ESP and the Catnip installed on it (its version, whether it is signed, its SBAT generation, and shim in front of it), Secure Boot and setup mode, the Boot Loader Interface variables from the last boot (which entry, from where, how long each step took, the TPM's active PCR banks), saved command lines, and the menu the next boot will show.

## `check`

```text
catnipctl check [--esp DIR] [--xbootldr DIR] [--config FILE]
```

Checks `catnip.toml`, the boot entries and the theme with the bootloader's own parsers, prints each problem as `FILE:LINE:COLUMN: SEVERITY: MESSAGE`, then the menu as Catnip will show it. Exits with 1 if there are errors. `--config FILE` checks that file instead of the ESP's `catnip.toml`, before you copy it there.

## `entries`

```text
catnipctl entries [list] [--esp DIR] [--xbootldr DIR]
catnipctl entries set-default ID | --clear
catnipctl entries oneshot ID | --clear
```

`list` prints the menu, `*` on the default, and where that default comes from. `set-default` makes `ID` the default from now on (`LoaderEntryDefault`, which `D` in the menu also sets); `--clear` goes back to `boot.default`. `oneshot` boots `ID` on the next boot only (`LoaderEntryOneShot`). See [the Boot Loader Interface](boot-loader-interface.md).

## `overrides`

```text
catnipctl overrides [list] [--esp DIR] [--xbootldr DIR]
catnipctl overrides clear [ID]
catnipctl overrides promote ID
```

`list` shows each command line saved with Ctrl+S in the [editor](editor.md), next to the entry's own. `clear` forgets the saved line of `ID`, or every one. `promote` writes `ID`'s saved line into `catnip.toml` (for an `[[entry]]`) or its BLS entry file, then forgets it.

## `snapshots`

```text
catnipctl snapshots sync|capture|list|gc [--esp DIR] [--xbootldr DIR] [--settings FILE] [--quiet]
```

| Subcommand | Does |
| --- | --- |
| `sync` | Capture the current kernels, list the snapshots, write `/EFI/catnip/snapshots.toml` and the kernel store, remove what nothing needs any more |
| `capture` | Copy each parent entry's current kernel and initramfs into the store; run before a snapshot is taken or a kernel is updated |
| `list` | Print the snapshots in the manifest, as the menu will show them |
| `gc` | Remove store files that neither the manifest nor a current kernel needs |

`--settings FILE` reads another file than `/etc/catnip/catnipctl.toml`; `--quiet` prints only warnings and errors, for hooks. See [snapshots.md](snapshots.md).

## `rollback`

```text
catnipctl rollback NUMBER [--group ID] [--dry-run] [--yes] [--esp DIR] [--xbootldr DIR] [--settings FILE]
```

Makes snapshot `NUMBER` the system its entry boots, and copies the kernel and initramfs captured for it over the entry's own. Reboot to use it. See [Rolling back](snapshots.md#rolling-back).

## Environment

| Variable | Does |
| --- | --- |
| `CATNIP_EFIVARS` | Read and write EFI variables in this folder instead of `/sys/firmware/efi/efivars`, for tests |

## `password`

```text
catnipctl password [--stdin] [--iterations N]
```

Asks for a password twice, without echoing it, and prints the lines for `catnip.toml` that put the command-line editor behind it:

```toml
[editor]
mode = "password"
password = "$pbkdf2-sha256$600000$…"
```

The hash is PBKDF2-HMAC-SHA256 with 16 random bytes of salt, in passlib's format; the password is written nowhere. `--stdin` reads it from the first line of standard input, once, for scripts. `--iterations` sets the work factor (default 600 000, at least 1 000): more is slower to guess, and slower to check at the menu. It warns about characters a firmware keyboard may not be able to type. See [locking the editor](secure-boot.md#locking-the-editor).

## `handoff`

```bash
catnipctl handoff [--esp DIR]
```

Prints, as TOML, the frame the next boot leaves on the screen when it starts the OS ([`display.handoff`](configuration.md#display)): `display.handoff`, the theme, the colour, `display.scale` when it is fixed, and for `"image"` each file of the theme's [handoff picture](themes.md#handoff), one for each scale, with its size and SHA-256. A file Catnip would refuse is a comment, with the reason. Then, as `[last_boot]`, what Catnip wrote into `CatnipHandoff` at the last boot, if it can be read.

```toml
handoff = "image"
theme = "mine"
color = "#1e1e2e"

[[picture]]
scale = 1
file = "/efi/EFI/catnip/themes/mine/logo.png"
size = [160, 160]
sha256 = "79658ff4…"
```

A boot splash uses it to put the same pictures into the initramfs: Mlem's `mlem bundle` does.
