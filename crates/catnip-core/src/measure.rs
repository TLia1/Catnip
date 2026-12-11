//! TPM measurements (DESIGN.md, Security, TPM measurements): what Catnip
//! extends into which PCR, and in what form.
//!
//! The PCRs follow the UAPI Linux TPM PCR Registry, as systemd-boot does,
//! so disks sealed with `systemd-cryptenroll --tpm2-pcrs=…` behave the
//! same with either loader:
//!
//! | PCR | What Catnip measures |
//! | --- | --- |
//! | 5   | `catnip.toml`, as read (the boot loader's configuration) |
//! | 12  | The command line passed to a Linux kernel or an EFI application |
//!
//! A command line is measured as the bytes `LoadOptions` carries:
//! UTF-16LE with its NUL terminator; its event is an `EV_IPL` whose data
//! is the same string, as systemd-boot logs it. A UKI's command line is
//! left to its stub, which measures what it uses into PCR 12 itself; the
//! firmware measures every image Catnip loads into PCR 4, and the Linux
//! EFI stub the initrds it gets over LoadFile2 into PCR 9.

use alloc::string::String;
use alloc::vec::Vec;

use crate::entry::{Entry, EntryKind};

/// The boot loader's configuration.
pub const PCR_LOADER_CONFIG: u32 = 5;
/// The kernel command line, and other kernel configuration.
pub const PCR_KERNEL_CONFIG: u32 = 12;
/// `EV_IPL`: an event of the initial program loader.
pub const EV_IPL: u32 = 0x0000_000d;

/// `EFI_TCG2_BOOT_HASH_ALG_*`: the PCR banks a TPM may have active.
pub const BANKS: &[(u32, &str)] =
    &[(0x1, "SHA-1"), (0x2, "SHA-256"), (0x4, "SHA-384"), (0x8, "SHA-512"), (0x10, "SM3")];

/// `text` as UEFI passes it in `LoadOptions`: UTF-16LE, NUL-terminated.
#[must_use]
pub fn utf16z(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

/// The value of `LoaderTpm2ActivePcrBanks`: the active banks' bitmask in
/// hexadecimal, `0` without a TPM 2.0 (Boot Loader Interface).
#[must_use]
pub fn banks_value(bits: u32) -> String {
    alloc::format!("{bits:x}")
}

/// The names of the banks in `bits`, for the log and `catnipctl status`.
#[must_use]
pub fn bank_names(bits: u32) -> Vec<&'static str> {
    BANKS.iter().filter(|(bit, _)| bits & bit != 0).map(|&(_, name)| name).collect()
}

/// The command line Catnip measures before booting `entry` with
/// `load_options` (the text it puts in `LoadOptions`, if any): a Linux
/// kernel's, or an EFI application's arguments. A UKI's stub measures its
/// own; the tools pass none.
#[must_use]
pub fn measured_cmdline<'a>(entry: &Entry, load_options: Option<&'a str>) -> Option<&'a str> {
    match entry.kind {
        EntryKind::Linux { .. } | EntryKind::Efi { .. } => load_options,
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EfiPath, Origin, VolumeRef};

    #[test]
    fn command_lines_are_utf16_with_their_nul() {
        assert_eq!(utf16z("ro"), [b'r', 0, b'o', 0, 0, 0]);
        assert_eq!(utf16z(""), [0, 0]);
        assert_eq!(utf16z("é").len(), 4);
    }

    #[test]
    fn banks() {
        assert_eq!(banks_value(0), "0");
        assert_eq!(banks_value(0x6), "6");
        assert_eq!(banks_value(0x1f), "1f");
        assert_eq!(bank_names(0x6), ["SHA-256", "SHA-384"]);
        assert!(bank_names(0).is_empty());
    }

    #[test]
    fn which_command_lines_catnip_measures() {
        let efi = Entry::new(
            "shell",
            "Shell",
            EntryKind::Efi {
                volume: VolumeRef::Esp,
                path: EfiPath::from_bls("/x.efi"),
                args: Some("-nostartup".into()),
            },
            Origin::Auto,
        );
        assert_eq!(measured_cmdline(&efi, Some("-nostartup")), Some("-nostartup"));
        assert_eq!(measured_cmdline(&efi, None), None);
        let uki = Entry::new(
            "uki",
            "UKI",
            EntryKind::Uki {
                volume: VolumeRef::Esp,
                path: EfiPath::from_bls("/EFI/Linux/a.efi"),
                cmdline: Some("quiet".into()),
                embedded_cmdline: None,
            },
            Origin::Uki,
        );
        assert_eq!(measured_cmdline(&uki, Some("quiet")), None, "the stub measures it");
    }
}
