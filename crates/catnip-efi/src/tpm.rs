//! TPM measurements through `EFI_TCG2_PROTOCOL` (DESIGN.md, Security, TPM
//! measurements). What goes into which PCR, and in what form, is decided
//! in [`catnip_core::measure`]; this module only extends and logs.
//!
//! Without a TPM 2.0 (no protocol, or the TPM is absent or disabled)
//! nothing is measured, and `LoaderTpm2ActivePcrBanks` says `0`.

use alloc::boxed::Box;

use catnip_core::{bli, measure, sha256};
use log::{info, warn};
use uefi::boot;
use uefi::proto::tcg::v2::{HashLogExtendEventFlags, PcrEventInputs, Tcg};
use uefi::proto::tcg::{EventType, PcrIndex};

use crate::{logger, vars};

/// Whether a TPM 2.0 is there to measure into, found once at startup.
static PRESENT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn open() -> Option<boot::ScopedProtocol<Tcg>> {
    let handle = boot::get_handle_for_protocol::<Tcg>().ok()?;
    boot::open_protocol_exclusive::<Tcg>(handle).ok()
}

/// Looks for the TPM and publishes `LoaderTpm2ActivePcrBanks`.
pub fn init() {
    let banks = match open().map(|mut tcg| tcg.get_capability()) {
        None => {
            info!("tpm: no TCG2 protocol; nothing is measured");
            0
        }
        Some(Err(e)) => {
            warn!("tpm: cannot read the TCG2 capabilities: {}", e.status());
            0
        }
        Some(Ok(capability)) if !capability.tpm_present() => {
            info!("tpm: the TCG2 protocol reports no TPM; nothing is measured");
            0
        }
        Some(Ok(capability)) => {
            let bits = capability.active_pcr_banks.bits();
            info!("tpm: TPM 2.0 present, active PCR banks: {}", measure::bank_names(bits).join(", "));
            PRESENT.store(bits != 0, core::sync::atomic::Ordering::Relaxed);
            bits
        }
    };
    vars::set_volatile_str(bli::LOADER_TPM2_ACTIVE_PCR_BANKS, &measure::banks_value(banks));
    logger::test_event(&alloc::format!("tpm banks={}", measure::banks_value(banks)));
}

/// Extends `pcr` with `data` and logs an `EV_IPL` event whose data is
/// `description`. Does nothing without a TPM; a failure is logged, and the
/// boot goes on.
pub fn measure(pcr: u32, data: &[u8], description: &[u8], what: &str) {
    if !PRESENT.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let Some(mut tcg) = open() else { return };
    let event: Box<PcrEventInputs> =
        match PcrEventInputs::new_in_box(PcrIndex(pcr), EventType(measure::EV_IPL), description) {
            Ok(event) => event,
            Err(e) => {
                warn!("tpm: cannot describe the measurement of {what}: {}", e.status());
                return;
            }
        };
    match tcg.hash_log_extend_event(HashLogExtendEventFlags::empty(), data, &event) {
        Ok(()) => {
            let digest = sha256::hex(&sha256::digest(data));
            info!("tpm: measured {what} into PCR {pcr} ({} bytes, SHA-256 {digest})", data.len());
            logger::test_event(&alloc::format!("measured pcr={pcr} what={what} sha256={digest}"));
        }
        Err(e) => warn!("tpm: measuring {what} into PCR {pcr} failed: {}", e.status()),
    }
}

/// Measures the command line about to go into `LoadOptions`, as the
/// UTF-16 string the image receives (DESIGN.md, TPM measurements).
pub fn measure_cmdline(cmdline: &str) {
    let data = measure::utf16z(cmdline);
    measure(measure::PCR_KERNEL_CONFIG, &data, &data, "cmdline");
}
