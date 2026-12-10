//! A monotonic microsecond clock (`Platform::now_us`).
//!
//! UEFI has no portable fine-grained clock, so Catnip reads the CPU's counter:
//! the TSC on x86_64, calibrated once against `Stall`, and the generic timer
//! on aarch64, whose frequency the CPU reports.

use core::sync::atomic::{AtomicU64, Ordering};

static START: AtomicU64 = AtomicU64::new(0);
static TICKS_PER_US: AtomicU64 = AtomicU64::new(0);

/// Starts the clock at zero. Call once, first thing in `efi_main`.
pub fn init() {
    let start = counter();
    START.store(start, Ordering::Relaxed);
    TICKS_PER_US.store(calibrate(start).max(1), Ordering::Relaxed);
}

/// Microseconds since `init`, or 0 before it.
pub fn now_us() -> u64 {
    let ticks_per_us = TICKS_PER_US.load(Ordering::Relaxed);
    if ticks_per_us == 0 {
        return 0;
    }
    counter().wrapping_sub(START.load(Ordering::Relaxed)) / ticks_per_us
}

/// Microseconds since the CPU's counter started, at reset: what the Boot
/// Loader Interface's `LoaderTime*USec` report, so that `systemd-analyze`
/// can show the firmware's share too. 0 before `init`.
pub fn since_reset_us() -> u64 {
    match TICKS_PER_US.load(Ordering::Relaxed) {
        0 => 0,
        ticks_per_us => counter() / ticks_per_us,
    }
}

pub fn ticks_per_us() -> u64 {
    TICKS_PER_US.load(Ordering::Relaxed)
}

#[cfg(target_arch = "x86_64")]
fn counter() -> u64 {
    // SAFETY: RDTSC has no memory effects; every x86_64 CPU implements it.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Counts TSC ticks across a 1 ms `Stall`. Costs 1 ms of boot time.
#[cfg(target_arch = "x86_64")]
fn calibrate(start: u64) -> u64 {
    uefi::boot::stall(core::time::Duration::from_millis(1));
    counter().wrapping_sub(start) / 1000
}

#[cfg(target_arch = "aarch64")]
fn counter() -> u64 {
    let ticks: u64;
    // SAFETY: reading CNTVCT_EL0 has no side effects; UEFI firmware leaves
    // EL0/EL1 access to the virtual counter enabled.
    unsafe { core::arch::asm!("mrs {}, cntvct_el0", out(reg) ticks, options(nomem, nostack)) };
    ticks
}

#[cfg(target_arch = "aarch64")]
fn calibrate(_start: u64) -> u64 {
    let hz: u64;
    // SAFETY: reading CNTFRQ_EL0 has no side effects.
    unsafe { core::arch::asm!("mrs {}, cntfrq_el0", out(reg) hz, options(nomem, nostack)) };
    hz / 1_000_000
}
