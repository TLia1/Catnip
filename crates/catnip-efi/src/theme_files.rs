//! What the theme engine needs from the firmware: the theme's files on
//! the ESP, and the firmware clock for `{time}` and `{date}`.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use catnip_core::entry::EfiPath;
use catnip_ui::{FileError, Files, Time};
use uefi::{Handle, Status};

use crate::clock;
use crate::volume;

/// The volume Catnip was loaded from, as [`Files`].
pub struct EspFiles(pub Option<Handle>);

impl Files for EspFiles {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, FileError> {
        let Some(esp) = self.0 else { return Err(FileError::NotFound) };
        let mut out = Vec::new();
        match volume::read_into(esp, &EfiPath::from_bls(path), max, &mut out) {
            Ok(_) => Ok(out),
            Err(volume::FileError::TooLarge { .. }) => Err(FileError::TooLarge),
            Err(e) if e.status() == Status::NOT_FOUND => Err(FileError::NotFound),
            Err(e) => Err(FileError::Other(alloc::format!("{e}"))),
        }
    }
}

/// The time last read, packed, and when (microseconds since start).
static LAST: AtomicU64 = AtomicU64::new(0);
static LAST_AT: AtomicU64 = AtomicU64::new(u64::MAX);

/// The firmware clock, read at most once a second: some firmware reads
/// the RTC slowly, and the UI asks on every frame.
pub fn now() -> Option<Time> {
    let at = clock::now_us();
    let last_at = LAST_AT.load(Ordering::Relaxed);
    let packed = if last_at != u64::MAX && at.saturating_sub(last_at) < 1_000_000 {
        LAST.load(Ordering::Relaxed)
    } else {
        let packed = match uefi::runtime::get_time() {
            Ok(t) => {
                u64::from(t.year()) << 32
                    | u64::from(t.month()) << 24
                    | u64::from(t.day()) << 16
                    | u64::from(t.hour()) << 8
                    | u64::from(t.minute())
            }
            // Zero: no clock.
            Err(_) => 0,
        };
        LAST.store(packed, Ordering::Relaxed);
        LAST_AT.store(at, Ordering::Relaxed);
        packed
    };
    (packed != 0).then_some(Time {
        year: (packed >> 32) as u16,
        month: (packed >> 24) as u8,
        day: (packed >> 16) as u8,
        hour: (packed >> 8) as u8,
        minute: packed as u8,
    })
}
