//! The M0 screen, drawn through the firmware text console (ConOut).
//!
//! All ConOut access goes through [`with`], which the panic handler checks so
//! it never opens a second `&mut` to the console while one is live.

use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};

use log::warn;
use uefi::proto::console::text::{Color, Output};
use uefi::system;

use crate::app::Facts;

static BUSY: AtomicBool = AtomicBool::new(false);
/// Set by every console write; see [`take_dirty`].
static DIRTY: AtomicBool = AtomicBool::new(false);

/// Row of the countdown line, so it can be redrawn in place.
const COUNTDOWN_ROW: usize = 9;

/// Runs `f` with the text console, unless the console is already in use
/// (re-entry from a panic inside `f`), in which case it returns `None`.
pub fn with<R>(f: impl FnOnce(&mut Output) -> R) -> Option<R> {
    if BUSY.swap(true, Ordering::Acquire) {
        return None;
    }
    let mut f = Some(f);
    let result = system::with_stdout(|out| f.take().map(|f| f(out)));
    DIRTY.store(true, Ordering::Relaxed);
    BUSY.store(false, Ordering::Release);
    result
}

/// Whether the console was written since the last call (and resets that).
pub fn take_dirty() -> bool {
    DIRTY.swap(false, Ordering::Relaxed)
}

pub fn show_banner(facts: &Facts, countdown_secs: u64) {
    let result = with(|out| -> core::fmt::Result {
        let _ = out.enable_cursor(false);
        let _ = out.set_color(Color::LightGray, Color::Black);
        let _ = out.clear();
        let (cols, rows) = out.current_mode().ok().flatten().map_or((0, 0), |m| (m.columns(), m.rows()));

        let _ = out.set_color(Color::White, Color::Black);
        writeln!(out)?;
        writeln!(out, "  Catnip {}", catnip_core::VERSION)?;
        let _ = out.set_color(Color::DarkGray, Color::Black);
        writeln!(out, "  M0 - foundations: no menu yet")?;
        writeln!(out)?;
        let _ = out.set_color(Color::LightGray, Color::Black);
        writeln!(out, "  Firmware      {} (rev {:#x})", system::firmware_vendor(), facts.fw_revision)?;
        writeln!(out, "  UEFI          {}", facts.uefi)?;
        writeln!(out, "  Secure Boot   {}", facts.secure_boot)?;
        writeln!(out, "  Text console  {cols}x{rows}")?;
        Ok(())
    });
    if !matches!(result, Some(Ok(()))) {
        warn!("drawing the first screen failed");
    }
    update_countdown(countdown_secs);
}

pub fn update_countdown(secs: u64) {
    with(|out| {
        let _ = out.set_cursor_position(0, COUNTDOWN_ROW);
        let _ = out.set_color(Color::Yellow, Color::Black);
        // Trailing spaces erase the previous, longer number.
        let _ = write!(out, "  Powering off in {secs} s. Press any key to power off now.   ");
        let _ = out.set_color(Color::LightGray, Color::Black);
    });
}
