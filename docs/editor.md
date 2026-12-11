# The command-line editor

`E` on a Linux entry or a Unified Kernel Image opens its kernel command line for editing. Enter boots the edited line once; nothing is written anywhere, so the next boot uses the original line again. Esc goes back to the menu (with edits, press it twice: the first only warns).

```text
Edit Arch Linux
\vmlinuz-linux

Command line
console=ttyS0 quiet root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00f rw

[ ] nomodeset   [ ] systemd.unit=rescue.target   [ ] systemd.unit=emergency.target

! `root=`: the firmware sees no partition with PARTUUID ca7c0de0-0000-4000-8000-00000000f00f; did you mean ca7c0de0-0000-4000-8000-00000000f00d?
```

## Keys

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

Over a serial console, Ctrl+letter arrives as control codes and always works, but whether the firmware decodes a terminal's Home, End, F-key and Ctrl+arrow sequences depends on the firmware: use Ctrl+A, Ctrl+E, Ctrl+P and Enter.

## Warnings

Warnings appear under the line as you type, and none of them stops you booting:

- a parameter name within two typos of a known one (`nomodset` → `nomodeset`), out of some 370 kernel, systemd, dracut and mkinitcpio parameters;
- an unknown `systemd.unit=` target;
- a parameter given twice;
- an unbalanced `"`;
- a line over the kernel's 2048 bytes;
- `root=PARTUUID=` or `resume=PARTUUID=` naming a partition the firmware cannot see, with the closest one it can.

## Presets

The chips under the line come from `editor.presets` in `catnip.toml`, one parameter each:

```toml
[editor]
mode = "enabled"           # "disabled" turns `E` off, "password" asks for one
presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]
```

Whoever can edit the command line can boot `init=/bin/sh`, so the editor can be locked: `mode = "password"` with a hash from `catnipctl password` asks for the password before the editor opens, and waits longer after each wrong one. Without `mode`, the editor is on without Secure Boot and off with it. See [locking the editor](secure-boot.md#locking-the-editor).

## Saved command lines

Ctrl+S saves the edited command line for later boots, then boots it. Saved lines live in an EFI variable (`CatnipOverrides`, 4 KiB at most), never in `catnip.toml` or a BLS file. An entry using one shows an `edited` note, and in its editor Ctrl+O brings back the entry's own line (saving that forgets the saved one). A saved line whose entry disappears, say after a kernel update renamed its BLS file, is dropped.

From Linux, `catnipctl overrides` lists them, `clear [ID]` forgets them, and `promote ID` writes one into `catnip.toml` or the entry's BLS file:

```text
$ sudo catnipctl overrides
arch
  saved: root=PARTUUID=... rw quiet nomodeset
  own:   root=PARTUUID=... rw quiet
$ sudo catnipctl overrides promote arch
Wrote the command line of arch into /boot/EFI/catnip/catnip.toml, and forgot the saved one.
```

## Unified Kernel Images and Secure Boot

A UKI embeds its command line. Without Secure Boot, Catnip passes the edited line and the kernel uses it. Under Secure Boot a UKI ignores any command line it is given, so there `E` on a UKI explains that and shows the line it embeds.
