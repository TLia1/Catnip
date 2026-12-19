# Configuring Catnip: `catnip.toml`

Catnip reads one file, `/EFI/catnip/catnip.toml` on the ESP it was started from. Every key is optional: with no file at all, Catnip runs with the defaults below and shows what it discovers. Looks are not configured here but in a [theme](themes.md); `display.theme` picks one and `[theme_overrides]` adjusts it.

- [The file at a glance](#the-file-at-a-glance)
- [When something is wrong](#when-something-is-wrong)
- [`[boot]`](#boot): timeout, default entry, hidden menu, boot counting
- [`[display]`](#display): theme, resolution, scale, the frame left for the OS
- [`[theme_overrides]`](#theme_overrides)
- [`[editor]`](#editor)
- [`[discovery]`](#discovery): what the menu finds on its own
- [`[keys]`](#keys)
- [`[[entry]]`](#entry): manual entries and sub-entries
- [`[input]`, `[debug]`, `[secure_boot]`](#input-debug-secure_boot)
- [Ids and globs](#ids-and-globs)
- [Paths and volumes](#paths-and-volumes)
- [Files on the ESP](#files-on-the-esp)

## The file at a glance

Every section with its default values. A real file holds only what it changes.

```toml
version = 1

[boot]
timeout = 5                # seconds; 0 boots at once; -1 waits for a key
default = "@first"         # "@first", "@saved", an entry id, or a glob such as "arch*"
menu = "visible"           # "hidden": only shown if a key is pressed in time
hidden_grace_ms = 300      # with a hidden menu, how long a key press still opens it
counting = false           # Automatic Boot Assessment (renames arch+3-0.conf)

[display]
# theme = "default-list"   # a folder in /EFI/catnip/themes, or a built-in theme
resolution = "native"      # "native", "keep" or "1920x1080"
scale = "auto"             # "auto" or 0.5 to 8
handoff = "firmware"       # the last frame before the OS: "firmware", "color", "image" or "black"
animations = false         # reserved

[theme_overrides]          # merged over the theme, see themes.md
# palette.accent = "#f5c2e7"

[editor]
# mode = "enabled"         # "enabled", "disabled" or "password"; unset: enabled, off under Secure Boot
# password = "$pbkdf2-sha256$…"   # from `catnipctl password`, for mode = "password"
presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]

[discovery]
bls = true
uki = true
windows = true
efi_apps = true
firmware_setup = true
snapshots = true
hide = []                  # globs on entry ids

[keys]
boot = ["Enter"]
edit = ["e"]
snapshots = ["s", "Tab"]
set_default = ["d"]
log = ["l", "F12"]
help = ["F1", "h"]
problems = ["p"]

[input]
connect_all = false        # reserved

[debug]
serial = false
log_file = false           # reserved
test_events = false

[secure_boot]
policy = "relaxed"         # "relaxed" or "strict", under Secure Boot

[[entry]]
id = "arch"
title = "Arch Linux"
kernel = "/vmlinuz-linux"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=... rw"
```

Keys marked *reserved* are read and checked, so a file written for a later Catnip gives no warnings, but they do nothing yet.

## When something is wrong

A mistake in `catnip.toml` never leaves you without a menu.

| Mistake | What happens |
| --- | --- |
| An unknown key | A warning, with the closest known key: ``unknown key `boot.timout`; did you mean `timeout`?`` |
| A wrong type or value | An error for that key only; it keeps its default and the rest of the file applies |
| A broken `[[entry]]` | That entry is left out, with the reason |
| A syntax error | **Safe mode**: built-in defaults and discovered entries only (a `[debug]` table that comes before the error still applies) |
| A newer `version` | A warning; the keys this Catnip knows still apply |

Problems are listed with file, line and column in a banner above the menu, and in full behind `P`. On Linux, `catnipctl check` runs the same parser, discovery and theme loader, so you can catch them before rebooting:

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
```

`catnipctl check --config my.toml` checks a file before you copy it to the ESP. The command exits with 1 if there are errors.

The file must be under 256 KiB. TOML datetimes are not supported; write dates as strings.

## `[boot]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `timeout` | integer | `5` | Seconds before the default entry boots. `0` boots at once; `-1` waits until a key is pressed. Any key press stops the countdown. |
| `default` | string | `"@first"` | The entry the countdown boots: `"@first"`, the first entry that is not a tool and has tries left; `"@saved"`, the entry booted last; an entry id; or a [glob](#ids-and-globs) over ids, such as `"arch*"`, where the first match in menu order wins. |
| `menu` | string | `"visible"` | `"hidden"` boots the default without drawing anything, unless a key is pressed within `hidden_grace_ms`, which opens the menu. |
| `hidden_grace_ms` | integer | `300` | 0 to 10000 milliseconds. With a hidden menu, or with `timeout = 0`, how long a key press still opens the menu. |
| `counting` | boolean | `false` | systemd's [Automatic Boot Assessment](boot-loader-interface.md#boot-counting): a BLS entry or UKI with a counter in its file name (`arch+3-0.conf`) has its counter decremented before it boots. |

The OS can override `default` and `timeout` for one or every boot through the [Boot Loader Interface](boot-loader-interface.md), for example `systemctl reboot --boot-loader-entry=arch-lts` or `bootctl set-default`. `D` in the menu makes the selected entry the default, which wins over `boot.default` until it is cleared.

## `[display]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `theme` | string | `"default-list"` | A folder name in `/EFI/catnip/themes/`, or a built-in theme: `default-list` or `default-grid`. A folder on the ESP with a built-in's name replaces it. See [themes.md](themes.md). |
| `resolution` | string | `"native"` | `"native"`: the display's preferred mode (from EDID), else the firmware's current one. `"keep"`: the mode the firmware left. `"1920x1080"`: that mode, if the adapter offers it. |
| `scale` | `"auto"` or number | `"auto"` | How large one logical pixel of the theme is. `"auto"` is 1 up to 1200 pixels tall, 1.5 up to 1800, 2 above. A number from 0.5 to 8 fixes it. |
| `handoff` | string | `"firmware"` | What Catnip leaves on the screen when it starts the OS, for a boot splash such as Mlem to take over. `"firmware"`: black, with the firmware's logo where the firmware drew it (from the ACPI BGRT), or centred if the mode has changed. `"color"`: the theme's [`[handoff]`](themes.md#handoff) colour. `"image"`: that colour and the theme's handoff picture, unscaled, centred. `"black"`: black. Catnip also writes what it drew into a volatile EFI variable, `CatnipHandoff`; see [DESIGN.md](DESIGN.md#handoff). |
| `animations` | boolean | `false` | Reserved. |

Without a Graphics Output Protocol (`-vga none` in QEMU, a serial console, some servers), Catnip draws a text menu instead, and `[display]` does not apply: it clears the console before the OS, and leaves no handoff variable.

The handoff frame is drawn with a hidden menu too, so `"firmware"`, the default, keeps the machine's own logo on screen from power-on into the OS. With `"image"`, the picture is the size it is to have on that screen; `sudo catnipctl handoff` shows what the next boot will draw.

## `[theme_overrides]`

A table merged over the active theme, last, with the same keys as `theme.toml`. It recolours or retunes a theme without copying it:

```toml
[display]
theme = "default-grid"

[theme_overrides]
palette.accent = "#f5c2e7"
background.image = "wallpaper.png"   # relative to the theme's folder
fonts.body = { file = "@sans", size = 19 }
```

Problems in it are reported against `catnip.toml`. See [Inheritance and overrides](themes.md#inheritance-and-overrides).

## `[editor]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `mode` | string | unset | `"enabled"` lets `E` open the command-line editor, `"disabled"` turns it off, `"password"` asks for `password` first. Unset, the editor is enabled without Secure Boot and off with it. |
| `password` | string | none | The hash `catnipctl password` prints (PBKDF2-HMAC-SHA256, `$pbkdf2-sha256$ITERATIONS$SALT$HASH`), never the password itself. Only read with `mode = "password"`; without a valid one there, the editor stays off, with an error. |
| `presets` | array of strings | `["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]` | The chips under the command line, each one parameter that Space adds or removes. A preset with a space in it (two parameters) is an error. |

See [the command-line editor](editor.md) and [locking the editor](secure-boot.md#locking-the-editor).

## `[discovery]`

The menu is built from your manual entries, then what Catnip finds on its own, in this order:

| Entries | From | Turned off by |
| --- | --- | --- |
| Manual entries, with their sub-entries | `[[entry]]` tables in this file | (remove them) |
| BLS Type #1 entries | `/loader/entries/*.conf` on the ESP and on an XBOOTLDR partition | `bls = false` |
| Unified Kernel Images | `/EFI/Linux/*.efi` on the ESP and XBOOTLDR, titled from their `.osrel` section, with the version from `.uname` | `uki = false` |
| Windows Boot Manager | `/EFI/Microsoft/Boot/bootmgfw.efi` on any FAT volume | `windows = false` |
| Other EFI loaders and tools | `/EFI/*/*.efi` on any FAT volume, such as other distributions' shims or an EFI shell | `efi_apps = false` |
| Snapshots | `/EFI/catnip/snapshots.toml`, written by `catnipctl` | `snapshots = false` |
| Firmware setup, Reboot, Shut down | built in; firmware setup only when the firmware supports it | `firmware_setup = false` (firmware setup only) |

BLS entries and UKIs sort by `sort-key`, then newest version first. An entry out of boot tries (`+0-3` in its file name) goes last. A discovered entry that boots the same file as a manual one is dropped. Discovered entries get ids from where they come from: a BLS entry its file name without `.conf` and the counter (`arch+3-0.conf` is `arch`), a UKI its file name (`arch-linux.efi`), Windows `auto-windows`, other loaders `auto-efi-<folder>-<file>` (`auto-efi-ubuntu-shimx64`). `catnipctl entries` lists them.

`hide` is a list of [globs](#ids-and-globs) over entry ids; matching entries are not shown:

```toml
[discovery]
hide = ["auto-efi-*shell*", "*-fallback"]
```

## `[keys]`

Each action takes a key or a list of keys. Binding an action replaces its default keys; the actions you leave out keep theirs.

| Action | Default | Does |
| --- | --- | --- |
| `boot` | `Enter` | Boot the selected entry |
| `edit` | `e` | Open the [command-line editor](editor.md) |
| `snapshots` | `s`, `Tab` | Open the selected entry's [snapshots](snapshots.md) |
| `set_default` | `d` | Make the selected entry the default (`LoaderEntryDefault`) |
| `log` | `l`, `F12` | Open the log |
| `help` | `F1`, `h` | The help overlay |
| `problems` | `p` | The list of problems in the configuration, entries and theme |

Key names: one character (`"e"`; letters match in either case, so Caps Lock never breaks a binding), `"F1"` to `"F12"`, `"Tab"`, `"Space"`, `"Enter"` (or `"Return"`), `"Backspace"`, `"Delete"` (or `"Del"`). Names ignore case. A key can do only one thing: binding it to a second action is an error for that key.

The keys that move and go back cannot be bound: the arrows, `Home`, `End`, `PageUp`, `PageDown` and `Esc`.

```toml
[keys]
edit = ["e", "F2"]
snapshots = "s"            # Tab is free again
```

## `[[entry]]`

A manual entry. Each `[[entry]]` needs an `id` and exactly one of `kernel`, `uki` or `efi`, unless it is a sub-entry that inherits one.

| Key | Type | Meaning |
| --- | --- | --- |
| `id` | string | Required. Unique; see [ids](#ids-and-globs). |
| `title` | string | What the menu shows. Default: the id. |
| `kernel` | path | A Linux kernel, booted through its EFI stub. |
| `initrd` | path or array of paths | For `kernel` entries: initramfs images (microcode first), handed to the kernel over LoadFile2 in this order. |
| `options` | string | The kernel command line, without `initrd=` arguments: Catnip passes initrds itself. For a `uki`, a command line that replaces the embedded one (ignored under Secure Boot). For an `efi` application, its arguments. |
| `uki` | path | A Unified Kernel Image. |
| `efi` | path | Any EFI application, chainloaded. |
| `volume` | string | Where the files are: `"esp"` (default), `"auto"` (every FAT volume, first hit), `"PARTUUID=<guid>"` or `"LABEL=<label>"`. See [paths and volumes](#paths-and-volumes). |
| `icon` | string | An icon name, such as `"arch"`: lower-case letters, digits, `-`, `_` and `.`. See [icons](themes.md#icons). |
| `parent` | string | Makes this a sub-entry of that entry: shown under it, indented, inheriting every key it does not set. One level only. |
| `hotkey` | string | A key that boots this entry straight from the menu. It cannot be a key bound in `[keys]`, a navigation key or `Enter`, or another entry's hotkey. |
| `snapshots` | string | Attaches the snapshot group with this id to the entry. Usually not needed: `catnipctl` attaches groups through its own settings. See [snapshots.md](snapshots.md). |
| `legacy_initrd` | boolean | Also pass each initrd as an `initrd=` argument, for kernels older than 5.8 that do not ask for LoadFile2. Works only for initrds on the kernel's own volume. |

```toml
[[entry]]
id = "arch"
title = "Arch Linux"
icon = "arch"
kernel = "/vmlinuz-linux"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw rootflags=subvol=@ quiet"
hotkey = "a"

[[entry]]
id = "arch-fallback"
parent = "arch"                      # inherits the kernel, options and icon
title = "Arch Linux (fallback initramfs)"
initrd = ["/intel-ucode.img", "/initramfs-linux-fallback.img"]

[[entry]]
id = "arch-rescue"
parent = "arch"
title = "Arch Linux (rescue)"
options = "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw systemd.unit=rescue.target"

[[entry]]
id = "windows"
title = "Windows 11"
efi = "/EFI/Microsoft/Boot/bootmgfw.efi"
volume = "auto"

[[entry]]
id = "uki"
title = "Arch Linux (UKI)"
uki = "/EFI/Linux/arch-linux.efi"
```

Inheritance follows one rule for the kind keys: a sub-entry that names its own `kernel`, `uki` or `efi` inherits none of its parent's, so a sub-entry can boot something else entirely. `title`, `volume`, `options`, `initrd`, `icon` and `legacy_initrd` are inherited one by one.

To get your running system's command line without `initrd=` and `BOOT_IMAGE=`:

```bash
sed -E 's/(^| )(initrd|BOOT_IMAGE)=[^ ]*//g' /proc/cmdline
```

## `[input]`, `[debug]`, `[secure_boot]`

| Key | Type | Default | Meaning |
| --- | --- | --- | --- |
| `input.connect_all` | boolean | `false` | Reserved: connect every driver at startup, for firmware whose fast boot leaves USB keyboards unconnected. |
| `debug.serial` | boolean | `false` | Mirror the log to the serial port. |
| `debug.log_file` | boolean | `false` | Reserved: write the log to `/EFI/catnip/catnip.log`. |
| `debug.test_events` | boolean | `false` | Print `CATNIP:EVENT …` lines on serial, for the QEMU tests. |
| `secure_boot.policy` | string | `"relaxed"` | With Secure Boot on: `"relaxed"` boots whatever the firmware or shim accepts; `"strict"` hides Linux entries and snapshots (their initramfs and command line are not signed) and turns the editor off. Without Secure Boot it changes nothing. See [Secure Boot](secure-boot.md#what-catnip-allows-under-secure-boot). |

The log is always kept in memory: `L` or `F12` opens it. Put `[debug]` first in the file, so it still applies in safe mode.

## Ids and globs

An entry id is what `boot.default`, `discovery.hide`, `[[entry]] parent`, `catnipctl entries` and the Boot Loader Interface variables name. An id cannot be empty, start with `@`, contain spaces, `*` or `?`, or be longer than 128 bytes.

A glob matches whole ids: `*` is any run of characters (even none), `?` is exactly one; everything else matches itself, case included. `"arch*"` matches `arch`, `arch-lts` and `arch-zen`, not `Arch`.

## Paths and volumes

Paths are absolute on their volume. Both `/` and `\` work, and case does not matter (FAT ignores it): `/vmlinuz-linux`, `\EFI\Linux\arch.efi`.

With the ESP at `/boot` (Arch's default layout), `/boot/vmlinuz-linux` on Linux is `/vmlinuz-linux` for Catnip. Kernels must be on a FAT volume: the ESP, an XBOOTLDR partition, or another FAT partition named by `volume`. Catnip reads no other file systems yet.

| `volume` | Meaning |
| --- | --- |
| `"esp"` | The ESP Catnip was started from (default) |
| `"auto"` | The first FAT volume that has the file, the ESP first; for loaders that may be on another disk, such as Windows |
| `"PARTUUID=<guid>"` | The partition with that GPT unique GUID (`lsblk -o NAME,PARTUUID`) |
| `"LABEL=<label>"` | The FAT volume with that label, compared ignoring case |

## Files on the ESP

| Path | Contents | Written by |
| --- | --- | --- |
| `/EFI/catnip/catnipx64.efi` | The bootloader | `catnipctl install`, `catnipctl update` |
| `/EFI/catnip/catnip.toml` | This file | You |
| `/EFI/catnip/themes/<name>/` | Themes: `theme.toml`, images, fonts, icons | You, or `catnipctl install` for the bundled ones |
| `/EFI/catnip/icons/` | Icons shared by every theme | You |
| `/EFI/catnip/snapshots.toml` | The snapshot manifest | `catnipctl snapshots sync` only |
| `/EFI/catnip/store/` | Kernels and initramfs images kept for snapshots | `catnipctl` only |
| `/loader/entries/*.conf` | BLS Type #1 entries | `kernel-install`, distribution hooks |
| `/EFI/Linux/*.efi` | Unified Kernel Images | `ukify`, mkinitcpio, dracut |

Catnip writes nothing on the ESP itself, except the rename that [boot counting](boot-loader-interface.md#boot-counting) needs. Saved command lines, the last booted entry and the default set with `D` live in EFI variables.
