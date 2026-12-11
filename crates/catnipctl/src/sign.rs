//! Signing Catnip for Secure Boot (DESIGN.md, Security, Secure Boot paths).
//!
//! With your own keys, `sbctl` holds them: `install` and `update` sign
//! the copy they put on the ESP with `sbctl sign` when sbctl has keys (or
//! when `--sign` asks), before it replaces the old one, so a machine with
//! Secure Boot on never finds an unsigned Catnip. The same keys serve with
//! shim, once their certificate is enrolled as a Machine Owner Key.
//!
//! `CATNIPCTL_SBCTL` names another sbctl binary, for the tests.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

use catnip_core::pe;

/// What `--sign` and `--no-sign` ask for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    /// Sign when sbctl is installed and has keys.
    #[default]
    Auto,
    /// Sign, or fail.
    Always,
    /// Never sign.
    Never,
}

fn sbctl() -> OsString {
    std::env::var_os("CATNIPCTL_SBCTL").unwrap_or_else(|| "sbctl".into())
}

/// What `sbctl status --json` says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sbctl {
    /// sbctl has made its keys (`sbctl create-keys`).
    pub keys: bool,
}

impl Sbctl {
    /// `None` if sbctl is not installed or does not answer.
    pub fn status() -> Option<Self> {
        let out = Command::new(sbctl()).args(["status", "--json"]).output().ok()?;
        out.status.success().then(|| Self::from_json(&String::from_utf8_lossy(&out.stdout)))
    }

    /// `{"installed":true,…}`: sbctl calls having keys "installed".
    fn from_json(json: &str) -> Self {
        let compact: String = json.chars().filter(|c| !c.is_whitespace()).collect();
        Self { keys: compact.contains("\"installed\":true") }
    }
}

/// Whether to sign, for `mode`: an error if `--sign` cannot be honoured.
pub fn wanted(mode: Mode) -> Result<bool, String> {
    match (mode, Sbctl::status()) {
        (Mode::Never, _) => Ok(false),
        (Mode::Auto, status) => Ok(status.is_some_and(|s| s.keys)),
        (Mode::Always, Some(Sbctl { keys: true })) => Ok(true),
        (Mode::Always, Some(_)) => Err("--sign: sbctl has no keys yet (sbctl create-keys)".into()),
        (Mode::Always, None) => Err("--sign: sbctl is not installed".into()),
    }
}

/// Whether `image` carries an Authenticode signature.
pub fn is_signed(image: &[u8]) -> bool {
    matches!(pe::certificate_table(image), Ok(Some(_)))
}

/// Whether two images are the same program, signed or not: their
/// Authenticode hashes, which leave the signature out, match.
pub fn same_program(a: &[u8], b: &[u8]) -> bool {
    a == b || matches!((pe::authenticode_hash(a), pe::authenticode_hash(b)), (Ok(x), Ok(y)) if x == y)
}

/// Signs `path` in place with sbctl's keys, and checks that it worked.
pub fn sign(path: &Path) -> Result<(), String> {
    let out = Command::new(sbctl()).arg("sign").arg(path).output().map_err(|e| format!("cannot run sbctl: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        let why = [stderr.trim(), stdout.trim()].into_iter().find(|s| !s.is_empty()).unwrap_or("no message");
        return Err(format!("sbctl sign {} failed: {why}", path.display()));
    }
    let data = std::fs::read(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !is_signed(&data) {
        return Err(format!("sbctl sign left {} without a signature", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sbctl_status() {
        let json = r#"{"installed":true,"guid":"a9fbbdb7-a05f-48d5-b63a-08c5df45ee70","setup_mode":false,"secure_boot":true,"vendors":["microsoft"]}"#;
        assert_eq!(Sbctl::from_json(json), Sbctl { keys: true });
        assert_eq!(Sbctl::from_json("{\n  \"installed\": false\n}"), Sbctl { keys: false });
        assert_eq!(Sbctl::from_json("{\n  \"installed\": true\n}"), Sbctl { keys: true });
        assert_eq!(Sbctl::from_json("garbage"), Sbctl { keys: false });
    }

    #[test]
    fn never_asks_sbctl() {
        assert_eq!(wanted(Mode::Never), Ok(false));
    }
}
