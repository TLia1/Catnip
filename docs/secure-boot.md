# Secure Boot, lockdown and TPM

With Secure Boot on, the firmware starts only EFI binaries signed with a key in its `db` (and not listed in `dbx`). Catnip is one of those binaries, and every kernel, UKI or EFI application it starts goes through the same check: Catnip loads them with the firmware's `LoadImage`, which refuses an unsigned one. Catnip shows the error dialog ("Secure Boot refused …") and stays in the menu.

There are two ways to get Catnip signed:

1. [**Your own keys, with sbctl.**](#your-own-keys-with-sbctl) You replace the firmware's keys with yours and sign everything you boot. The simplest, and the one this guide recommends.
2. [**shim and a Machine Owner Key.**](#shim-and-a-machine-owner-key) The firmware keeps Microsoft's keys and starts a shim signed by them; shim starts Catnip, signed with a key you enrol in shim's own list. For machines whose firmware keys you cannot or will not replace.

`catnipctl status` shows where you are: Secure Boot's state (and setup mode), whether the installed Catnip is signed, its SBAT generation, and shim when it is in front.

## Your own keys, with sbctl

[sbctl](https://github.com/Foxboron/sbctl) makes a set of keys, enrolls them in the firmware and signs files. `catnipctl install` and `catnipctl update` (which the pacman hook runs) sign Catnip with sbctl's keys whenever sbctl has some, before replacing the copy on the ESP, so a machine with Secure Boot on never finds an unsigned Catnip.

1. In the firmware setup, put Secure Boot in **setup mode** (often "Reset to setup mode" or "Clear keys"). `catnipctl status` says `setup mode` when it is.
2. Make and enroll the keys. `-m` keeps Microsoft's keys too, which many machines need for the firmware of their graphics card or disk controller (option ROMs): leave it out only if you know yours needs none.

   ```bash
   sudo sbctl create-keys
   ```

   ```bash
   sudo sbctl enroll-keys -m
   ```

3. Install or update Catnip; either signs it:

   ```bash
   sudo catnipctl install --sign
   ```

   `--sign` fails if sbctl has no keys; without it, catnipctl signs when it can and warns when Secure Boot is on and the copy it wrote is not signed. `--no-sign` never signs.

4. Sign what Catnip boots: your kernels (or better, your UKIs) and any EFI application. sbctl remembers them with `-s` and its own pacman hook re-signs them after each update:

   ```bash
   sudo sbctl sign -s /boot/vmlinuz-linux
   ```

5. Turn Secure Boot on in the firmware setup, and boot. `sbctl status` and `catnipctl status` should both say it is on.

Kernels need signing, initramfs images cannot be: see [the policy](#what-catnip-allows-under-secure-boot) below, and prefer UKIs, which sign the kernel, initramfs and command line together.

## shim and a Machine Owner Key

shim is a small first-stage loader signed by Microsoft's third-party key, which almost every PC trusts. It keeps a second list of trusted keys, the **MOK** list, that you manage from the running system with `mokutil`. Catnip is not signed by Microsoft, so you sign it with your own key and enrol that key as a MOK.

1. Get a signed shim from your distribution (Arch: the AUR's `shim-signed`; Debian and Ubuntu: `shim-signed`; Fedora: `shim-x64`). It comes with MokManager (`mmx64.efi`) next to it.
2. Make a key and sign Catnip with it. sbctl's keys work for this without being enrolled in the firmware:

   ```bash
   sudo sbctl create-keys
   ```

3. Install Catnip behind shim. This copies shim and MokManager to `ESP/EFI/catnip/` and points the boot entry at shim, which then starts Catnip:

   ```bash
   sudo catnipctl install --sign --shim /usr/share/shim-signed/shimx64.efi
   ```

   With `--removable` too, shim becomes `EFI/BOOT/BOOTX64.EFI` and Catnip `EFI/BOOT/grubx64.efi`, the name shim starts when nothing else tells it.

4. Enrol the key's certificate as a MOK. mokutil takes it in DER; sbctl keeps it in PEM (`/var/lib/sbctl/keys/db/db.pem`, or under `/usr/share/secureboot/keys` with older sbctl):

   ```bash
   sudo openssl x509 -in /var/lib/sbctl/keys/db/db.pem -outform DER -out /root/catnip-mok.der
   ```

   ```bash
   sudo mokutil --import /root/catnip-mok.der
   ```

   mokutil asks for a one-time password, which MokManager asks for at the next boot ("Enroll MOK" → "Continue" → "Yes").

5. Reboot, enrol the key in MokManager, and Catnip comes up. Sign your kernels with the same key.

Shim checks what Catnip boots, too. With shim 16 and later, its `LoadImage` replaces the firmware's and trusts the MOKs on its own. With older shims, Catnip asks the firmware first and, when the firmware refuses an image, asks shim's `Verify`, which accepts images signed with a MOK or the key shim was built with (systemd-boot does the same). Catnip also sets `ShimRetainProtocol`, so that a UKI's stub can reach shim too.

shim refuses any binary without SBAT metadata. Catnip carries a `.sbat` section:

```text
sbat,1,SBAT Version,sbat,1,https://github.com/rhboot/shim/blob/main/SBAT.md
catnip,1,Catnip,catnip,1.0.0,https://github.com/TLia1/Catnip
```

When a security hole is found in Catnip, the release that fixes it raises the generation (the `1` after `catnip,`), and a revocation can then make shim refuse every older build. A distribution that patches Catnip adds its own line at build time with `CATNIP_SBAT_VENDOR` (see `crates/catnip-efi/src/sbat.rs`).

## What Catnip allows under Secure Boot

Secure Boot covers binaries: a signed kernel proves nothing about the initramfs and command line Catnip hands it, which are files on the unsigned ESP (or typed in the editor). `secure_boot.policy` in `catnip.toml` chooses how much of that gap to accept. Without Secure Boot it changes nothing.

| `secure_boot.policy` | Entries | Command-line editor |
| --- | --- | --- |
| `"relaxed"` (default) | Everything the firmware (or shim) accepts: signed kernels with any initramfs and command line, UKIs, signed EFI applications | As `editor.mode` says, and **off** when `editor.mode` is not set |
| `"strict"` | UKIs and EFI applications only: Linux entries and snapshots are hidden, with a warning | Off |

```toml
[secure_boot]
policy = "strict"
```

With `strict`, use UKIs: a UKI signs its kernel, initramfs and command line together, and its stub ignores any command line it is given while Secure Boot is on.

## Locking the editor

Whoever can edit the kernel command line can boot `init=/bin/sh` and get a root shell, so `editor.mode` decides who may:

| `editor.mode` | `E` |
| --- | --- |
| `"enabled"` | Opens the editor. The default without Secure Boot. |
| `"disabled"` | Does nothing, and the hint is hidden. |
| `"password"` | Asks for the password in `editor.password` first. |
| not set | `"enabled"` without Secure Boot, off with it. |

Make the hash with `catnipctl password`, which asks for the password twice without echoing it:

```text
$ catnipctl password
Password:
Again:
[editor]
mode = "password"
password = "$pbkdf2-sha256$600000$9Vq1…$Jr0w…"
```

Paste the lines into `catnip.toml`. The hash is PBKDF2-HMAC-SHA256 with a random salt, in the format passlib writes (`passlib.hash.pbkdf2_sha256`), so other tools can make one too; Catnip takes 1 000 to 10 000 000 iterations. Checking takes about half a second at the default 600 000 on a recent machine.

At the menu, `E` shows the password prompt, which shows a mark per character typed and never the characters. A wrong password makes the prompt wait, 1 s after the first failure, then 2, 4, 8, 16 and at most 30 s; keys typed while it waits are dropped. The right one opens the editor, and the editor stays open to `E` until the next boot. The password and what is typed are never logged. The same prompt guards booting a snapshot's edited line (`E` in the snapshot list).

Firmware keyboards are often US QWERTY whatever the layout printed on the keys, so prefer letters, digits and common punctuation.

A password on an unencrypted ESP only stops casual users: anyone who can boot another system can edit `catnip.toml`. Real protection needs Secure Boot with the `strict` policy (or the editor off), UKIs, and disk encryption sealed to the TPM (below).

## TPM measurements

On a machine with a TPM 2.0, Catnip extends two PCRs through the firmware's `EFI_TCG2_PROTOCOL`, as systemd-boot does, following the [Linux TPM PCR Registry](https://uapi-group.org/specifications/specs/linux_tpm_pcr_registry/):

| PCR | What Catnip measures | Event |
| --- | --- | --- |
| 5 | `catnip.toml`, as read, before anything acts on it | `EV_IPL`, described by its path |
| 12 | The command line handed to a Linux kernel or an EFI application, exactly as it goes into `LoadOptions` (UTF-16, with its terminating NUL), edited or not | `EV_IPL`, described by the same string |

The firmware itself measures every image it loads into PCR 4. A UKI's stub measures its own command line and sections (PCRs 11 and 12), and the kernel's stub measures the initramfs Catnip hands it (PCR 9), so Catnip does not measure them again.

A disk sealed to PCR 12 (`systemd-cryptenroll --tpm2-pcrs=…+12`) then unlocks by itself only when the command line is the expected one: an edited line, `init=/bin/sh` say, gets the recovery prompt instead.

`LoaderTpm2ActivePcrBanks` tells the OS which hash banks are active (`catnipctl status` shows them as "TPM2 banks"); without a TPM it is `0`, and nothing is measured.

## Testing it in QEMU

`cargo xtask run --secureboot` boots Catnip on OVMF's Secure Boot build, with a test key (made in `target/xtask/secureboot`) enrolled as PK, KEK and db and Catnip signed with it. Anything else unsigned on the disk is refused, which shows the error dialog. `cargo xtask test secureboot lockdown tpm` runs the automated checks; see [development](development.md).
