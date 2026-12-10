//! Catnip's portable core.
//!
//! Everything here decides *what* to show and *what* to boot, and none of it
//! touches the firmware: it builds for `x86_64-unknown-uefi` and for the host,
//! so it is unit-tested and fuzzed on a normal Linux desktop.
//!
//! Planned contents (see `docs/DESIGN.md`): the TOML subset and BLS parsers,
//! the entry model and discovery, the snapshot manifest, the menu state
//! machine, the line editor and the `Platform` trait. M0 ships only the log
//! ring buffer that every later milestone logs into.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod logring;

/// Catnip's version, shown in the UI and the log.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
