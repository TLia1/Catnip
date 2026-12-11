//! What Secure Boot and `catnip.toml` allow (DESIGN.md, Security, Policy
//! under Secure Boot; and Kernel command-line editor, Lockdown).
//!
//! - [`editor_access`]: whether `e` opens the editor, asks for a password
//!   first, or does nothing. Without `editor.mode`, the editor is on
//!   without Secure Boot and off with it; `secure_boot.policy = "strict"`
//!   turns it off under Secure Boot whatever the mode.
//! - [`apply_policy`]: under Secure Boot with the strict policy, only
//!   entries whose every byte the firmware verifies may boot: UKIs and EFI
//!   applications. A Linux kernel booted through its EFI stub is signed,
//!   but its initrd and command line are not, so those entries and the
//!   snapshots (which boot that way too) are taken out of the menu.

use alloc::format;
use alloc::vec::Vec;

use crate::config::{self, EditorMode, Policy};
use crate::diag::Problem;
use crate::entry::{Entry, EntryKind};
use crate::password;

/// What the `e` key does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EditorAccess {
    /// Opens the editor.
    Open,
    /// Asks for the password first; once it is given, the editor opens
    /// without asking again until the next boot.
    Password(password::Hash),
    /// Nothing; the hint is hidden.
    Off(Off),
}

/// Why the editor is off, for the log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Off {
    /// `editor.mode = "disabled"`.
    Disabled,
    /// `editor.mode = "password"` without a usable `editor.password`.
    NoPassword,
    /// Secure Boot is on and `editor.mode` is not set.
    SecureBootDefault,
    /// Secure Boot is on and `secure_boot.policy = "strict"`.
    Strict,
}

impl core::fmt::Display for Off {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Disabled => "editor.mode = \"disabled\"",
            Self::NoPassword => "editor.mode = \"password\" without a valid editor.password",
            Self::SecureBootDefault => "Secure Boot is on and editor.mode is not set",
            Self::Strict => "Secure Boot is on and secure_boot.policy = \"strict\"",
        })
    }
}

impl EditorAccess {
    /// Whether `e` can open the editor at all, with or without a password.
    #[must_use]
    pub fn allowed(&self) -> bool {
        !matches!(self, Self::Off(_))
    }
}

/// What `e` does with this configuration, Secure Boot on or not.
#[must_use]
pub fn editor_access(config: &config::Config, secure_boot: bool) -> EditorAccess {
    if secure_boot && config.secure_boot.policy == Policy::Strict {
        return EditorAccess::Off(Off::Strict);
    }
    match config.editor.mode {
        None if secure_boot => EditorAccess::Off(Off::SecureBootDefault),
        None | Some(EditorMode::Enabled) => EditorAccess::Open,
        Some(EditorMode::Disabled) => EditorAccess::Off(Off::Disabled),
        Some(EditorMode::Password) => match &config.editor.password {
            Some(hash) => EditorAccess::Password(hash.clone()),
            None => EditorAccess::Off(Off::NoPassword),
        },
    }
}

/// Whether the strict policy lets an entry boot: everything the firmware
/// verifies whole. Linux entries carry an unsigned initrd and command line.
#[must_use]
pub fn strict_allows(entry: &Entry) -> bool {
    !matches!(entry.kind, EntryKind::Linux { .. })
}

/// Applies `secure_boot.policy` when Secure Boot is on: with `strict`,
/// removes the entries and snapshots it does not allow and returns a
/// problem saying how many, for the banner.
pub fn apply_policy(entries: &mut Vec<Entry>, policy: Policy, secure_boot: bool) -> Option<Problem> {
    if !secure_boot || policy != Policy::Strict {
        return None;
    }
    let before = entries.len();
    entries.retain(strict_allows);
    let mut snapshots = 0;
    for entry in entries.iter_mut() {
        snapshots += entry.snapshots.len();
        entry.snapshots.clear();
    }
    let hidden = before - entries.len();
    if hidden == 0 && snapshots == 0 {
        return None;
    }
    let mut what = Vec::new();
    if hidden > 0 {
        what.push(format!("{hidden} {}", if hidden == 1 { "entry" } else { "entries" }));
    }
    if snapshots > 0 {
        what.push(format!("{snapshots} {}", if snapshots == 1 { "snapshot" } else { "snapshots" }));
    }
    Some(Problem::warning(
        config::FILE,
        None,
        format!(
            "secure_boot.policy = \"strict\" hides {}: {} initrd and command line are not signed (boot a UKI instead)",
            what.join(" and "),
            if hidden + snapshots == 1 { "its" } else { "their" }
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EfiPath, Origin, VolumeRef};
    use alloc::string::ToString;
    use alloc::vec;

    fn config(text: &str) -> config::Config {
        config::load(text).config
    }

    fn hash() -> password::Hash {
        password::Hash::new(b"pw", b"saltsalt", 1000)
    }

    #[test]
    fn editor_follows_mode_and_secure_boot() {
        let unset = config("");
        assert_eq!(editor_access(&unset, false), EditorAccess::Open);
        assert_eq!(editor_access(&unset, true), EditorAccess::Off(Off::SecureBootDefault));
        let enabled = config("[editor]\nmode = \"enabled\"\n");
        assert_eq!(editor_access(&enabled, true), EditorAccess::Open, "set explicitly, it stays on");
        let disabled = config("[editor]\nmode = \"disabled\"\n");
        assert_eq!(editor_access(&disabled, false), EditorAccess::Off(Off::Disabled));
        let text = format!("[editor]\nmode = \"password\"\npassword = \"{}\"\n", hash());
        let locked = config(&text);
        assert_eq!(editor_access(&locked, false), EditorAccess::Password(hash()));
        assert_eq!(editor_access(&locked, true), EditorAccess::Password(hash()));
        let no_hash = config("[editor]\nmode = \"password\"\n");
        assert_eq!(editor_access(&no_hash, false), EditorAccess::Off(Off::NoPassword));
        assert!(!editor_access(&no_hash, false).allowed());
    }

    #[test]
    fn strict_policy_turns_the_editor_off_under_secure_boot_only() {
        let strict = config("[editor]\nmode = \"enabled\"\n[secure_boot]\npolicy = \"strict\"\n");
        assert_eq!(editor_access(&strict, true), EditorAccess::Off(Off::Strict));
        assert_eq!(editor_access(&strict, false), EditorAccess::Open);
        assert_eq!(Off::Strict.to_string(), "Secure Boot is on and secure_boot.policy = \"strict\"");
    }

    fn sample() -> Vec<Entry> {
        let linux = |id: &str| {
            let kind = EntryKind::Linux {
                volume: VolumeRef::Esp,
                kernel: EfiPath::from_bls("/vmlinuz"),
                initrds: vec![],
                cmdline: "quiet".into(),
                legacy_initrd: false,
            };
            Entry::new(id, id, kind, Origin::Config)
        };
        let uki = Entry::new(
            "uki",
            "UKI",
            EntryKind::Uki {
                volume: VolumeRef::Esp,
                path: EfiPath::from_bls("/EFI/Linux/arch.efi"),
                cmdline: None,
                embedded_cmdline: None,
            },
            Origin::Config,
        );
        let windows = Entry::new(
            "windows",
            "Windows",
            EntryKind::Efi { volume: VolumeRef::Auto, path: EfiPath::from_bls("/EFI/Microsoft/x.efi"), args: None },
            Origin::Auto,
        );
        vec![
            linux("arch"),
            linux("arch-fallback"),
            uki,
            windows,
            Entry::new("reboot", "R", EntryKind::Reboot, Origin::Builtin),
        ]
    }

    #[test]
    fn strict_policy_hides_what_the_firmware_cannot_verify() {
        let mut entries = sample();
        assert_eq!(apply_policy(&mut entries, Policy::Relaxed, true), None);
        assert_eq!(apply_policy(&mut entries, Policy::Strict, false), None);
        assert_eq!(entries.len(), 5);
        let problem = apply_policy(&mut entries, Policy::Strict, true).unwrap();
        let ids: Vec<&str> = entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["uki", "windows", "reboot"]);
        assert_eq!(
            problem.to_string(),
            "catnip.toml: secure_boot.policy = \"strict\" hides 2 entries: their initrd and command line are not \
             signed (boot a UKI instead)"
        );
        assert_eq!(apply_policy(&mut entries, Policy::Strict, true), None, "nothing left to hide");
        let mut one: Vec<Entry> = sample().into_iter().take(1).collect();
        let problem = apply_policy(&mut one, Policy::Strict, true).unwrap();
        assert!(problem.to_string().contains("hides 1 entry: its initrd"), "{problem}");
    }
}
