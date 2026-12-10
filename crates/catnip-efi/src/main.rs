//! `catnipx64.efi`: the only crate that talks to the firmware.
//!
//! M0 brings the plumbing every later milestone stands on: a monotonic clock,
//! a logger that keeps every line in memory and mirrors it to the serial port,
//! a panic handler that reports on screen and serial, and a first screen
//! drawn through the firmware text console. There is no menu yet; the program
//! shows what it found, counts down and powers the machine off.
//!
//! On the host this crate compiles to a stub, so workspace-wide `cargo test`
//! and `cargo clippy` keep working. Build the real thing with
//! `cargo xtask build`.

#![cfg_attr(target_os = "uefi", no_std, no_main)]

#[cfg(target_os = "uefi")]
extern crate alloc;

#[cfg(target_os = "uefi")]
mod clock;
#[cfg(target_os = "uefi")]
mod logger;
#[cfg(target_os = "uefi")]
mod panic;
#[cfg(target_os = "uefi")]
mod screen;
#[cfg(target_os = "uefi")]
mod sync;

#[cfg(not(target_os = "uefi"))]
fn main() -> std::process::ExitCode {
    eprintln!("catnip-efi only runs under UEFI firmware; build it with `cargo xtask build`.");
    std::process::ExitCode::FAILURE
}

#[cfg(target_os = "uefi")]
mod app {
    use core::time::Duration;

    use log::{info, warn};
    use uefi::boot::{self, EventType, TimerTrigger, Tpl};
    use uefi::proto::console::text::Key;
    use uefi::runtime::{self, ResetType, VariableVendor};
    use uefi::{Status, cstr16, system};

    use crate::{clock, logger, screen};

    /// How long the M0 screen stays up before Catnip powers off by itself, so
    /// that a headless run always ends.
    const COUNTDOWN: Duration = Duration::from_secs(30);

    /// Watchdog code for `SetWatchdogTimer`; 0x0000–0xFFFF are the firmware's.
    const WATCHDOG_CODE: u64 = 0x1_0000;

    #[uefi::entry]
    fn efi_main() -> Status {
        clock::init();
        logger::init();
        info!("Catnip {} starting", catnip_core::VERSION);

        // UEFI arms a 5-minute watchdog before starting us. Disable it while
        // we wait for the user; it is re-armed just before StartImage (M1).
        if let Err(e) = boot::set_watchdog_timer(0, WATCHDOG_CODE, None) {
            warn!("could not disable the watchdog: {e}");
        }

        let facts = Facts::collect();
        info!("firmware: {} rev {:#x}, UEFI {}", system::firmware_vendor(), facts.fw_revision, facts.uefi);
        info!("secure boot: {}", facts.secure_boot);
        info!("serial log: {}", if logger::has_serial() { "on" } else { "no serial port found" });
        info!("clock: {} ticks/us", clock::ticks_per_us());

        screen::show_banner(&facts, COUNTDOWN.as_secs());
        info!("first screen drawn at {} us", clock::now_us());
        logger::test_event("ready");

        match wait_for_key(COUNTDOWN) {
            Some(key) => info!("key pressed: {key:?}"),
            None => info!("countdown elapsed"),
        }

        info!("powering off");
        logger::test_event("poweroff");
        runtime::reset(ResetType::SHUTDOWN, Status::SUCCESS, None);
        // Only reached if the firmware ignores ResetSystem.
        Status::ABORTED
    }

    /// What the first screen reports about the machine.
    pub struct Facts {
        pub fw_revision: u32,
        pub uefi: uefi::table::Revision,
        pub secure_boot: &'static str,
    }

    impl Facts {
        fn collect() -> Self {
            Self {
                fw_revision: system::firmware_revision(),
                uefi: system::uefi_revision(),
                secure_boot: secure_boot_state(),
            }
        }
    }

    fn secure_boot_state() -> &'static str {
        let mut buf = [0u8; 1];
        match runtime::get_variable(cstr16!("SecureBoot"), &VariableVendor::GLOBAL_VARIABLE, &mut buf) {
            Ok(([1], _)) => "enabled",
            Ok(_) => "disabled",
            Err(e) if e.status() == Status::NOT_FOUND => "unsupported",
            Err(_) => "unknown",
        }
    }

    /// Waits for a key press, redrawing the countdown once a second.
    /// Returns `None` when the countdown runs out (or the timer cannot be
    /// created, in which case there is nothing sensible left to wait for).
    fn wait_for_key(timeout: Duration) -> Option<Key> {
        let key_event = match system::with_stdin(|input| input.wait_for_key_event()) {
            Ok(event) => event,
            Err(e) => {
                warn!("no keyboard event: {e}");
                return None;
            }
        };
        // SAFETY: a plain TIMER event with no notification function, so there
        // is no callback that could run after boot services end.
        let tick = match unsafe { boot::create_event(EventType::TIMER, Tpl::APPLICATION, None, None) } {
            Ok(event) => event,
            Err(e) => {
                warn!("no timer event: {e}");
                return None;
            }
        };
        if let Err(e) = boot::set_timer(&tick, TimerTrigger::Periodic(Duration::from_secs(1))) {
            warn!("could not start the countdown timer: {e}");
            let _ = boot::close_event(tick);
            return None;
        }

        // WaitForEvent takes the events by value in an array, while we still
        // need `tick` afterwards to close it.
        // SAFETY: the copy is only used by the loop below, before `tick` is closed.
        let tick_copy = unsafe { tick.unsafe_clone() };
        let events = [key_event, tick_copy];
        let mut remaining = timeout.as_secs();
        let pressed = loop {
            match boot::wait_for_event(&events) {
                Ok(0) => match system::with_stdin(|input| input.read_key()) {
                    Ok(Some(key)) => break Some(key),
                    // The event fired but the key was already consumed.
                    Ok(None) => continue,
                    Err(e) => {
                        warn!("reading the key failed: {e}");
                        break None;
                    }
                },
                Ok(_) => {
                    remaining = remaining.saturating_sub(1);
                    if remaining == 0 {
                        break None;
                    }
                    screen::update_countdown(remaining);
                }
                Err(e) => {
                    warn!("WaitForEvent failed: {}", e.status());
                    break None;
                }
            }
        };
        let _ = boot::close_event(tick);
        pressed
    }
}
