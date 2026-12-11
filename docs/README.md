# Catnip documentation

| Page | For |
| --- | --- |
| [Installing](installing.md) | Putting Catnip on the ESP, trying it, making it the boot loader, installing from a chroot |
| [Configuration](configuration.md) | Every key of `catnip.toml`: timeout, default entry, discovery, keys, manual entries |
| [Themes](themes.md) | Writing and previewing a theme: palette, background, fonts, every widget and its keys |
| [The command-line editor](editor.md) | Editing a kernel command line at boot, its keys and warnings, saving a line |
| [Snapshots](snapshots.md) | Booting btrfs snapshots with their own kernel, the overlay, rolling back |
| [Secure Boot, lockdown and TPM](secure-boot.md) | Signing with sbctl or booting through shim, the Secure Boot policy, locking the editor, TPM measurements |
| [The Boot Loader Interface](boot-loader-interface.md) | `bootctl` and `systemctl` with Catnip, the default entry, boot counting |
| [`catnipctl`](catnipctl.md) | Every command of the Linux tool |
| [Hardware tests](hardware.md) | The machines Catnip is tested on before a release, and their quirks |
| [Developing](development.md) | Building, running in QEMU, tests, fuzzing, the repository's layout |
| [Design](DESIGN.md) | Why Catnip is built the way it is, and what comes next |
