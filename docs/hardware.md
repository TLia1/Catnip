# Hardware tests

Catnip's gate for 1.0 is that every machine in the list below boots. QEMU catches most problems on every commit; what only real firmware shows (keyboards, graphics modes, NVRAM, timers, Secure Boot key handling) is checked here, on real machines, before each release.

## Firmware in CI

`cargo xtask test` runs these on every commit (DESIGN.md, Testing strategy):

| Firmware | Machine | What runs |
| --- | --- | --- |
| OVMF (edk2), x86_64 | QEMU `q35`, graphics and `-vga none` | Menu, editor, chainloading, safe mode, persistence, themes, Linux with command line and initrds, snapshots, lockdown, TPM (with `swtpm`) |
| OVMF Secure Boot build (SMM), x86_64 | QEMU `q35,smm=on`, test key enrolled | Signed Catnip, an unsigned image refused, a signed kernel and a signed UKI, `secure_boot.policy = "strict"` |
| AAVMF (edk2), aarch64 | QEMU `virt`, `-cpu max` | Startup, the text menu, chainloading, shutdown |

## Testing a machine

Before a release, on each machine of the list:

1. Note the firmware vendor and version (`catnipctl status`, line "Firmware") and the display's native resolution.
2. Install the release candidate as an extra entry, keeping the current boot loader first:

   ```bash
   sudo catnipctl install --bootnext
   ```

3. Check, at the menu:
   - The first frame is in graphics at the native resolution, within 500 ms of the firmware handing over (`catnipctl status`, line "Times", after booting).
   - Up, Down, Enter, `E`, Esc, Ctrl+S and the hotkeys work on the built-in keyboard and on a USB keyboard.
   - The editor opens, an edited line boots, and Ctrl+S keeps it for the next boot.
   - Linux boots (BLS entry or UKI), and Windows if the machine has it (check BitLocker does not ask for its recovery key).
   - `d` sets the default and it is still the default after a cold boot (NVRAM writes stick).
   - Firmware setup, Reboot and Shut down do what they say.
4. With Secure Boot: enroll keys with sbctl ([secure boot](secure-boot.md)), and check Catnip boots signed, an unsigned kernel is refused with the error dialog, and `catnipctl status` shows the TPM banks.
5. Record the result below, and any quirk under [Quirks](#quirks).

## Tested machines

| Machine | Firmware | Display | Secure Boot | Result | Release |
| --- | --- | --- | --- | --- | --- |
| *(none recorded yet)* | | | | | |

Cover at least a recent laptop, an older UEFI desktop and a HiDPI panel. Add a row per machine and firmware version; keep old rows when a firmware update changes the result.

## Quirks

What a machine needed, so that the next one with the same firmware is quick to diagnose. Each entry: the machine and firmware version, the symptom, and what fixed it (a setting in `catnip.toml`, a firmware setting, or a change in Catnip with its commit).

The quirks Catnip already handles everywhere, from the design:

- **No `SimpleTextInputEx`** (some older firmware): Ctrl+letter arrives as control codes, which Catnip maps; Alt combinations are not available.
- **Slow `Blt`** on some GOP drivers: Catnip redraws only what changed, and only the field while a key is typed.
- **Broken or missing GOP modes**: `display.resolution = "keep"` keeps the mode the firmware set; without a GOP at all, the menu is in text.
- **USB keyboards not connected by fast boot**: turn fast boot off in the firmware setup (`input.connect_all` is reserved for this).
- **Serial terminals**: whether Home, End, F-keys and Ctrl+arrows are decoded depends on the firmware; Ctrl+letter always works ([editor](editor.md)).

*(No machine-specific quirks recorded yet.)*
