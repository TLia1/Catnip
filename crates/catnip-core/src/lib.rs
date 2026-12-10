//! Catnip's portable core.
//!
//! Everything here decides *what* to show and *what* to boot, and none of it
//! touches the firmware: it builds for `x86_64-unknown-uefi` and for the host,
//! so it is unit-tested and fuzzed on a normal Linux desktop.
//!
//! Planned contents (see `docs/DESIGN.md`): the TOML subset and BLS parsers,
//! the entry model and discovery, the snapshot manifest, the menu state
//! machine, the line editor and the `Platform` trait. As of M1 it holds the
//! entry model, the menu state machine, the log ring buffer, and M1's
//! command-line file.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod bls;
pub mod config;
pub mod diag;
pub mod discover;
pub mod entry;
pub mod glob;
pub mod guid;
pub mod initrd;
pub mod key;
pub mod logring;
pub mod menu;
pub mod osrel;
pub mod pe;
pub mod text;
pub mod toml;
pub mod version;

/// Catnip's version, shown in the UI and the log.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
