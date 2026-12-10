//! Access to the firmware text console (ConOut).
//!
//! All ConOut access goes through [`with`], which the panic handler checks so
//! it never opens a second `&mut` to the console while one is live.

use core::sync::atomic::{AtomicBool, Ordering};

use uefi::proto::console::text::Output;
use uefi::system;

static BUSY: AtomicBool = AtomicBool::new(false);
/// Set by every console write; see [`take_dirty`].
static DIRTY: AtomicBool = AtomicBool::new(false);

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
