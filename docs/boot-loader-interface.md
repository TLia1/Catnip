# The Boot Loader Interface

Catnip implements systemd's [Boot Loader Interface](https://systemd.io/BOOT_LOADER_INTERFACE/): it tells the OS which loader booted it, from which ESP, which entry and how long each step took (`systemd-analyze` reads that), and it reads the variables the OS sets. So `bootctl`, `systemctl reboot --boot-loader-entry=` and `systemd-bless-boot` work with it.

## The default entry

The entry the countdown boots is, first match wins:

1. `LoaderEntryOneShot`, for the next boot only: `systemctl reboot --boot-loader-entry=ID`, `bootctl set-oneshot ID`, or `catnipctl entries oneshot ID`;
2. `LoaderEntryDefault`: `bootctl set-default ID`, `catnipctl entries set-default ID`, or `D` in the menu on the selected entry;
3. `boot.default` in `catnip.toml`, where `"@saved"` is the entry booted last;
4. the first entry not out of boot tries.

Ids are those `catnipctl entries` lists; a BLS entry's file name (`arch.conf`) works too.

```text
$ sudo catnipctl entries
* arch          Arch Linux (6.12.4-arch1-1)  \vmlinuz-linux  [edited]
  arch-lts      Arch Linux LTS               \vmlinuz-linux-lts
  auto-windows  Windows Boot Manager         \EFI\Microsoft\Boot\bootmgfw.efi
  ...

Default: arch (LoaderEntryDefault)
```

## The timeout

`systemctl reboot --boot-loader-menu=SECS` shows the menu on the next boot with that countdown (0 waits). `bootctl set-timeout` overrides `boot.timeout`: a number of seconds, `menu-force` waits, `menu-hidden` or 0 hides the menu, `menu-disabled` hides it with no key to open it.

## Boot counting

With `boot.counting = true`, Catnip does systemd's [Automatic Boot Assessment](https://systemd.io/AUTOMATIC_BOOT_ASSESSMENT/):

```toml
[boot]
counting = true
```

A BLS entry or UKI named `arch+3-0.conf` has three tries. Catnip renames it to `arch+2-1.conf` before booting it (the only file it ever writes), and `systemd-bless-boot` removes the counter once the system reaches `boot-complete.target`. An entry out of tries goes last and is never the default on its own, so a broken update falls back to the previous kernel, and the [snapshot](snapshots.md) from before the update is one key away. `kernel-install` adds the counter when `/etc/kernel/tries` holds a number.

## Catnip's own variables

| Variable | Holds | Set by |
| --- | --- | --- |
| `CatnipOverrides` | Command lines saved with Ctrl+S in the [editor](editor.md) | The editor; `catnipctl overrides` |
| `LoaderEntryLastBooted` | The entry booted last, for `boot.default = "@saved"` | Catnip |

## Secure Boot and TPM

| Variable | Holds |
| --- | --- |
| `LoaderTpm2ActivePcrBanks` | The TPM 2.0's active PCR banks, as a hex bitmask of `EFI_TCG2_BOOT_HASH_ALG_*` (`6` is SHA-256 and SHA-384); `0` without a TPM. Catnip measures `catnip.toml` into PCR 5 and each command line it hands over into PCR 12 ([more](secure-boot.md#tpm-measurements)). |
| `ShimRetainProtocol` | Set (to `1`, volatile, under shim's GUID) when an older shim started Catnip, so that shim keeps its protocol installed for the UKI stub Catnip starts. |

`LoaderFeatures` says both: bit 12 (`ShimRetainProtocol`) and bit 18 (the active PCR banks are reported).
