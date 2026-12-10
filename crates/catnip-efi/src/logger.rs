//! The `log` backend: every line goes into the in-memory ring and, with
//! `debug.serial = true` in `catnip.toml`, out of the serial port too.
//!
//! The configuration is read after the first lines are logged, so serial
//! starts off; [`configure`] turns it on and replays what the ring already
//! holds. Test events (`CATNIP:EVENT …`, with `debug.test_events = true`) go
//! to serial only. A panic writes to serial whatever the configuration.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt::Write;

use catnip_core::logring::{DEFAULT_CAPACITY, LogLine, LogRing};
use log::{Level, LevelFilter, Log, Metadata, Record};
use uefi::boot::{self, OpenProtocolAttributes, OpenProtocolParams, ScopedProtocol};
use uefi::proto::console::serial::Serial;

use crate::clock;
use crate::sync::TryLock;

struct State {
    ring: LogRing,
    serial: Option<SerialPort>,
    /// Log lines go to serial.
    mirror: bool,
    /// Test events go to serial.
    events: bool,
}

static STATE: TryLock<State> =
    TryLock::new(State { ring: LogRing::new(DEFAULT_CAPACITY), serial: None, mirror: false, events: false });

static LOGGER: Logger = Logger;

/// Finds the serial port and installs the logger. Call once, early.
pub fn init() {
    if let Some(mut state) = STATE.try_lock() {
        state.serial = SerialPort::open();
    }
    // Fails only if a logger is already set, which would be our own.
    let _ = log::set_logger(&LOGGER);
    log::set_max_level(if cfg!(debug_assertions) { LevelFilter::Debug } else { LevelFilter::Info });
}

pub fn has_serial() -> bool {
    STATE.try_lock().is_some_and(|s| s.serial.is_some())
}

/// Applies `[debug]`: mirror the log to serial (starting with the lines
/// logged so far), and print test events.
pub fn configure(serial: bool, test_events: bool) {
    let Some(mut state) = STATE.try_lock() else { return };
    let state = &mut *state;
    if serial
        && !state.mirror
        && let Some(port) = &mut state.serial
    {
        let _ = write!(port.0, "{}", line_break_after_console());
        for line in state.ring.lines() {
            let _ = write!(port.0, "{line}\r\n");
        }
    }
    state.mirror = serial;
    state.events = test_events;
}

/// Prints a machine-readable `CATNIP:EVENT <what>` line on serial, for the
/// QEMU integration tests (DESIGN.md, Testing strategy).
pub fn test_event(what: &str) {
    if let Some(mut state) = STATE.try_lock()
        && state.events
        && let Some(serial) = &mut state.serial
    {
        let _ = write!(serial.0, "{}CATNIP:EVENT {what}\r\n", line_break_after_console());
    }
}

/// Firmware often mirrors the text console onto the same serial port, and a
/// console write may stop mid-line (the countdown does). Start our line on a
/// fresh one in that case, so serial readers see one record per line.
fn line_break_after_console() -> &'static str {
    if crate::screen::take_dirty() { "\r\n" } else { "" }
}

/// A copy of the lines in the ring, formatted as on serial, for the log
/// viewer. Empty if the logger is busy (which only a panic mid-log causes).
pub fn lines() -> Vec<(Level, String)> {
    STATE.try_lock().map_or_else(Vec::new, |state| state.ring.lines().map(|l| (l.level, l.to_string())).collect())
}

/// Writes `text` to serial without going through the ring. For the panic
/// handler, which must not allocate. Returns false if serial was unavailable.
pub fn write_serial_raw(args: core::fmt::Arguments<'_>) -> bool {
    match STATE.try_lock() {
        Some(mut state) => match &mut state.serial {
            Some(serial) => serial.0.write_fmt(args).is_ok(),
            None => false,
        },
        None => false,
    }
}

struct Logger;

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        // Format before taking the lock: formatting may log, and allocation
        // failure must not leave the lock held.
        // This crate's lines need no origin; catnip_core's say which
        // module (`discover: …`), other crates' (uefi) their full path.
        let target = record.target();
        let text = if target == "catnip_efi" || target.starts_with("catnip_efi::") {
            format!("{}", record.args())
        } else if let Some(module) = target.strip_prefix("catnip_core::") {
            format!("{module}: {}", record.args())
        } else {
            format!("{target}: {}", record.args())
        };
        let time_us = clock::now_us();
        let Some(mut state) = STATE.try_lock() else { return };
        if state.mirror
            && let Some(serial) = &mut state.serial
        {
            let line = LogLine { time_us, level: record.level(), text: text.as_str().into() };
            let _ = write!(serial.0, "{}{line}\r\n", line_break_after_console());
        }
        state.ring.push(time_us, record.level(), &text);
    }

    fn flush(&self) {}
}

/// The firmware's serial port, opened without disturbing the console driver
/// that already mirrors the text console onto it.
struct SerialPort(ScopedProtocol<Serial>);

// SAFETY: boot services run on a single processor and Catnip never starts
// the others, so the protocol is never touched from two CPUs at once.
unsafe impl Send for SerialPort {}

impl SerialPort {
    fn open() -> Option<Self> {
        let handle = *boot::find_handles::<Serial>().ok()?.first()?;
        let params = OpenProtocolParams { handle, agent: boot::image_handle(), controller: None };
        // SAFETY: GetProtocol leaves the firmware's console driver attached
        // (an exclusive open would disconnect it). Catnip runs before
        // ExitBootServices and never uninstalls serial drivers, so the
        // interface stays valid for as long as we hold it.
        let serial = unsafe { boot::open_protocol::<Serial>(params, OpenProtocolAttributes::GetProtocol) };
        serial.ok().map(Self)
    }
}
