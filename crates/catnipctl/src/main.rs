//! `catnipctl`: manage the Catnip bootloader from Linux.
//!
//! M2 brought `check`, M6 `snapshots` and `rollback`; the other commands
//! (install, overrides…) arrive with the milestones that need them. See
//! `docs/DESIGN.md`, Tooling.

#![forbid(unsafe_code)]

mod check;
mod rollback;
mod settings;
mod sha256;
mod snapshots;
mod volumes;

use std::process::ExitCode;

const USAGE: &str = "\
usage: catnipctl COMMAND [ARGS]

commands:
  check      check catnip.toml and the boot entries (catnipctl check --help)
  snapshots  sync, capture, list or gc the snapshots Catnip boots
             (catnipctl snapshots --help)
  rollback   make a snapshot the system again (catnipctl rollback --help)

  --version  print the version
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("--version" | "-V") => {
            println!("catnipctl {}", catnip_core::VERSION);
            ExitCode::SUCCESS
        }
        Some("--help" | "-h" | "help") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("check") if args[1..].iter().any(|a| a == "--help" || a == "-h") => {
            print!("{}", check::USAGE);
            ExitCode::SUCCESS
        }
        Some("check") => {
            let options = match check::Options::parse(&args[1..]) {
                Ok(options) => options,
                Err(e) => {
                    eprint!("catnipctl check: {e}\n\n{}", check::USAGE);
                    return ExitCode::from(2);
                }
            };
            match check::run(&options, &mut std::io::stdout().lock()) {
                Ok(true) => ExitCode::SUCCESS,
                Ok(false) => ExitCode::FAILURE,
                Err(e) => {
                    eprintln!("catnipctl check: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("snapshots") => {
            if args[1..].iter().any(|a| a == "--help" || a == "-h") {
                print!("{}", snapshots::USAGE);
                return ExitCode::SUCCESS;
            }
            let options = match snapshots::Options::parse(&args[1..]) {
                Ok(options) => options,
                Err(e) => {
                    eprint!("catnipctl snapshots: {e}\n\n{}", snapshots::USAGE);
                    return ExitCode::from(2);
                }
            };
            done("snapshots", snapshots::run(&options))
        }
        Some("rollback") => {
            if args[1..].iter().any(|a| a == "--help" || a == "-h") {
                print!("{}", rollback::USAGE);
                return ExitCode::SUCCESS;
            }
            let options = match rollback::Options::parse(&args[1..]) {
                Ok(options) => options,
                Err(e) => {
                    eprint!("catnipctl rollback: {e}\n\n{}", rollback::USAGE);
                    return ExitCode::from(2);
                }
            };
            done("rollback", rollback::run(&options))
        }
        Some(other) => {
            eprint!("catnipctl: unknown command `{other}`\n\n{USAGE}");
            ExitCode::from(2)
        }
        None => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn done(command: &str, result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("catnipctl {command}: {e}");
            ExitCode::FAILURE
        }
    }
}
