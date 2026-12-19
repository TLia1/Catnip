//! Catnip's portable core.
//!
//! Everything here decides *what* to show and *what* to boot, and none of it
//! touches the firmware: it builds for `x86_64-unknown-uefi` and for the host,
//! so it is unit-tested and fuzzed on a normal Linux desktop.
//!
//! Planned contents (see `docs/DESIGN.md`): the TOML subset and BLS parsers,
//! the entry model and discovery, the snapshot manifest, the menu state
//! machine, the line editor and the `Platform` trait. It holds all of these
//! but the `Platform` trait, whose file half is [`discover::Storage`], plus
//! what Secure Boot and the TPM need decided: the editor's password and
//! lockdown ([`password`], [`lockdown`]), the Authenticode hash of a PE
//! image ([`pe`]) and what gets measured into which PCR ([`measure`]).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

extern crate alloc;

pub mod bli;
pub mod bls;
pub mod cmdline;
pub mod config;
pub mod diag;
pub mod discover;
pub mod editor;
pub mod entry;
pub mod glob;
pub mod guid;
pub mod handoff;
pub mod initrd;
pub mod key;
pub mod lockdown;
pub mod logring;
pub mod measure;
pub mod menu;
pub mod osrel;
pub mod overrides;
pub mod params;
pub mod password;
pub mod pe;
pub mod present;
pub mod sha256;
pub mod snapshot;
pub mod text;
pub mod toml;
pub mod version;

/// Catnip's version, shown in the UI and the log.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");
