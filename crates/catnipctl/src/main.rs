//! `catnipctl`: manage the Catnip bootloader from Linux.
//!
//! Commands (install, check, snapshots, overrides…) arrive with the
//! milestones that need them; see `docs/DESIGN.md`, Tooling.

#![forbid(unsafe_code)]

use std::process::ExitCode;

fn main() -> ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--version" | "-V") => {
            println!("catnipctl {}", catnip_core::VERSION);
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("catnipctl {}: no commands yet (they arrive from M2 on)", catnip_core::VERSION);
            ExitCode::FAILURE
        }
    }
}
