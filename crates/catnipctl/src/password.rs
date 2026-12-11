//! `catnipctl password`: the hash `editor.password` takes (DESIGN.md,
//! Lockdown).
//!
//! The password is read without echo (through `stty`, so this crate stays
//! free of `unsafe`), hashed with PBKDF2-HMAC-SHA256 and a salt from
//! `/dev/urandom`, and only the hash is printed. The menu checks it the
//! same way, in `catnip_core::password`.

use std::fs::File;
use std::io::{self, BufRead, IsTerminal, Read, Write};
use std::process::{Command, Stdio};

use catnip_core::password::{self, Hash};

pub const USAGE: &str = "\
usage: catnipctl password [--stdin] [--iterations N]

Asks for a password twice, without echoing it, and prints the lines that
lock the boot menu's command-line editor behind it, for catnip.toml:

  [editor]
  mode = \"password\"
  password = \"$pbkdf2-sha256$600000$...\"

The hash is PBKDF2-HMAC-SHA256 with a random salt, in passlib's format; the
password itself is written nowhere. Firmware keyboards are often US QWERTY
whatever your layout, so prefer letters, digits and common punctuation.

  --stdin         read the password from the first line of standard input,
                  once (for scripts)
  --iterations N  PBKDF2 iterations (default 600000, at least 1000): more is
                  slower to guess, and slower to check at the boot menu
";

#[derive(Debug, PartialEq, Eq)]
pub struct Options {
    pub stdin: bool,
    pub iterations: u32,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self { stdin: false, iterations: password::DEFAULT_ITERATIONS };
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
                _ => (arg.as_str(), None),
            };
            match name {
                "--stdin" if inline.is_none() => options.stdin = true,
                "--iterations" => {
                    let value = inline.or_else(|| args.next().cloned()).ok_or("--iterations needs a value")?;
                    let n: u32 = value.parse().map_err(|_| format!("--iterations: `{value}` is not a number"))?;
                    if !(password::MIN_ITERATIONS..=password::MAX_ITERATIONS).contains(&n) {
                        return Err(format!(
                            "--iterations: {n} is outside {}..={}",
                            password::MIN_ITERATIONS,
                            password::MAX_ITERATIONS
                        ));
                    }
                    options.iterations = n;
                }
                _ => return Err(format!("unknown argument `{arg}`")),
            }
        }
        Ok(options)
    }
}

pub fn run(options: &Options) -> Result<(), String> {
    let password = if options.stdin { read_stdin()? } else { ask_twice()? };
    let checked = check(&password);
    let result = checked.and_then(|warning| {
        if let Some(warning) = warning {
            eprintln!("warning: {warning}");
        }
        Ok(Hash::new(password.as_bytes(), &salt()?, options.iterations).to_string())
    });
    wipe(password);
    let hash = result?;
    println!("[editor]\nmode = \"password\"\npassword = \"{hash}\"");
    Ok(())
}

/// Whether the menu can take `password`: an error if not, a warning if it
/// may be hard to type there.
fn check(password: &str) -> Result<Option<String>, String> {
    if password.is_empty() {
        return Err("the password is empty".into());
    }
    if password.chars().count() > password::MAX_LEN {
        return Err(format!("the menu takes at most {} characters", password::MAX_LEN));
    }
    if password.chars().any(char::is_control) {
        return Err("the password holds a control character, which the menu cannot take".into());
    }
    if password.chars().any(|c| c as u32 > 0xffff) {
        return Err("the password holds a character outside UCS-2, which UEFI keyboards cannot type".into());
    }
    if !password.is_ascii() {
        return Ok(Some(
            "the password holds non-ASCII characters: the firmware's keyboard may not be able to type them".into(),
        ));
    }
    Ok(None)
}

/// 16 random bytes.
fn salt() -> Result<[u8; 16], String> {
    let mut salt = [0u8; 16];
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut salt))
        .map_err(|e| format!("cannot read /dev/urandom: {e}"))?;
    Ok(salt)
}

fn read_stdin() -> Result<String, String> {
    let mut line = String::new();
    io::stdin().lock().read_line(&mut line).map_err(|e| format!("cannot read standard input: {e}"))?;
    Ok(strip_newline(line))
}

fn ask_twice() -> Result<String, String> {
    if !io::stdin().is_terminal() {
        return Err("standard input is not a terminal: pass --stdin to read the password from it".into());
    }
    let first = ask("Password: ")?;
    let second = match ask("Again: ") {
        Ok(second) => second,
        Err(e) => {
            wipe(first);
            return Err(e);
        }
    };
    let same = first == second;
    wipe(second);
    if same {
        Ok(first)
    } else {
        wipe(first);
        Err("the two passwords differ".into())
    }
}

/// One line from the terminal, not echoed. Ctrl+C and Ctrl+D cancel.
fn ask(prompt: &str) -> Result<String, String> {
    eprint!("{prompt}");
    let _ = io::stderr().flush();
    let quiet = Quiet::new()?;
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line);
    drop(quiet);
    eprintln!();
    match read {
        Ok(0) => Err("cancelled".into()),
        Ok(_) if line.contains('\u{3}') => {
            wipe(line);
            Err("cancelled".into())
        }
        Ok(_) => Ok(strip_newline(line)),
        Err(e) => Err(format!("cannot read the terminal: {e}")),
    }
}

fn strip_newline(mut line: String) -> String {
    if line.ends_with('\n') {
        line.pop();
        if line.ends_with('\r') {
            line.pop();
        }
    }
    line
}

/// Overwrites a string's bytes before freeing them (as far as safe Rust
/// can: copies made by the terminal driver or the allocator are out of
/// reach).
fn wipe(text: String) {
    let mut bytes = text.into_bytes();
    bytes.fill(0);
    std::hint::black_box(&bytes);
}

/// The terminal with echo and signals off; restored on drop. With `isig`
/// off, Ctrl+C arrives as a character, so the terminal is put back even
/// then.
struct Quiet {
    saved: String,
}

impl Quiet {
    fn new() -> Result<Self, String> {
        let stty = |args: &[&str]| Command::new("stty").args(args).stdin(Stdio::inherit()).output();
        let saved = stty(&["-g"]).map_err(|e| format!("cannot run stty: {e}"))?;
        if !saved.status.success() {
            return Err("stty cannot read the terminal's settings".into());
        }
        let saved = String::from_utf8_lossy(&saved.stdout).trim().to_string();
        match stty(&["-echo", "-isig"]) {
            Ok(out) if out.status.success() => Ok(Self { saved }),
            _ => Err("stty cannot turn echo off".into()),
        }
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        let _ = Command::new("stty").arg(&self.saved).stdin(Stdio::inherit()).status();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Options, String> {
        Options::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn arguments() {
        assert_eq!(parse(&[]).unwrap(), Options { stdin: false, iterations: 600_000 });
        assert_eq!(parse(&["--stdin", "--iterations=2000"]).unwrap(), Options { stdin: true, iterations: 2000 });
        assert_eq!(parse(&["--iterations", "5000"]).unwrap().iterations, 5000);
        assert!(parse(&["--iterations", "999"]).unwrap_err().contains("outside"));
        assert!(parse(&["--iterations", "lots"]).unwrap_err().contains("not a number"));
        assert!(parse(&["--iterations"]).is_err());
        assert!(parse(&["--stdin=yes"]).is_err());
        assert!(parse(&["hunter2"]).is_err());
    }

    #[test]
    fn what_the_menu_takes() {
        assert_eq!(check("correct horse"), Ok(None));
        assert!(check("").is_err());
        assert!(check(&"x".repeat(129)).is_err());
        assert_eq!(check(&"x".repeat(128)), Ok(None));
        assert!(check("tab\there").is_err());
        assert!(check("cat🐈").unwrap_err().contains("UCS-2"));
        assert!(check("café").unwrap().unwrap().contains("non-ASCII"));
    }

    #[test]
    fn newlines() {
        assert_eq!(strip_newline("pw\n".into()), "pw");
        assert_eq!(strip_newline("pw\r\n".into()), "pw");
        assert_eq!(strip_newline("pw".into()), "pw");
        assert_eq!(strip_newline("pw \n".into()), "pw ", "spaces are part of the password");
    }

    #[test]
    fn salts_differ() {
        assert_ne!(salt().unwrap(), salt().unwrap());
    }
}
