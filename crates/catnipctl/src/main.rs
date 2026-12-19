//! `catnipctl`: manage the Catnip bootloader from Linux.
//!
//! `install`, `update`, `status`, `check`, `entries`, `overrides`,
//! `snapshots`, `rollback`, `password` and `handoff`. See `docs/DESIGN.md`, Tooling.

#![forbid(unsafe_code)]

mod boot_menu;
mod check;
mod efivars;
mod entries;
mod handoff;
mod install;
mod overrides;
mod password;
mod rollback;
mod settings;
mod sha256;
mod sign;
mod snapshots;
mod status;
mod volumes;

use std::process::ExitCode;

const USAGE: &str = "\
usage: catnipctl COMMAND [ARGS]

commands:
  install    put Catnip on the ESP and give it a boot entry
  update     replace Catnip on the ESP with the packaged one, if newer
  status     the installed Catnip, the last boot, the next boot's menu
  check      check catnip.toml and the boot entries
  entries    list the entries; set the default or the next boot's entry
  overrides  list, clear or promote command lines saved from the editor
  snapshots  sync, capture, list or gc the snapshots Catnip boots
  rollback   make a snapshot the system again
  password   hash a password for the editor's lockdown (editor.password)
  handoff    the frame Catnip leaves for the OS, and its pictures

Each command has --help.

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
        Some("install") => {
            simple(&args, install::INSTALL_USAGE, "install", |a| install::install(&install::Options::parse(a, false)?))
        }
        Some("update") => {
            simple(&args, install::UPDATE_USAGE, "update", |a| install::update(&install::Options::parse(a, true)?))
        }
        Some("status") => simple(&args, status::USAGE, "status", |a| status::run(&status::parse(a)?)),
        Some("entries") => simple(&args, entries::USAGE, "entries", |a| entries::run(&entries::Options::parse(a)?)),
        Some("overrides") => {
            simple(&args, overrides::USAGE, "overrides", |a| overrides::run(&overrides::Options::parse(a)?))
        }
        Some("password") => {
            simple(&args, password::USAGE, "password", |a| password::run(&password::Options::parse(a)?))
        }
        Some("handoff") => simple(&args, handoff::USAGE, "handoff", |a| handoff::run(&handoff::parse(a)?)),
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

/// A command whose arguments `run` parses: `--help` prints `usage`.
fn simple(args: &[String], usage: &str, command: &str, run: impl FnOnce(&[String]) -> Result<(), String>) -> ExitCode {
    if args[1..].iter().any(|a| a == "--help" || a == "-h") {
        print!("{usage}");
        return ExitCode::SUCCESS;
    }
    done(command, run(&args[1..]))
}
