//! `catnipctl`: manage the Catnip bootloader from Linux.
//!
//! M2 brings `check`; the other commands (install, snapshots, overrides…)
//! arrive with the milestones that need them. See `docs/DESIGN.md`, Tooling.

#![forbid(unsafe_code)]

mod check;
mod volumes;

use std::process::ExitCode;

const USAGE: &str = "\
usage: catnipctl COMMAND [ARGS]

commands:
  check    check catnip.toml and the boot entries (catnipctl check --help)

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
