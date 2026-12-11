//! Saved command-line overrides (DESIGN.md, Saved overrides): Ctrl+S in
//! the editor keeps an edited command line for later boots, in the EFI
//! variable `CatnipOverrides` under Catnip's vendor GUID. `catnipctl
//! overrides` lists, clears and promotes them from Linux with this code.
//!
//! The variable holds UTF-8 text: a header line, then one line per entry,
//! its id and its command line separated by a tab. Ids hold no
//! whitespace, and command lines no newline or tab (the editor turns
//! control characters into spaces).

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::fmt;

use crate::entry::Entry;

/// The variable's name, under [`crate::bli::CATNIP_GUID`].
pub const VAR: &str = "CatnipOverrides";
/// NVRAM is small and wears: every override together stays under this.
pub const MAX_BYTES: usize = 4096;
const HEADER: &str = "catnip-overrides 1";

/// The overrides, by entry id, in the order they were saved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Overrides {
    items: Vec<(String, String)>,
}

/// Saving would take the variable over [`MAX_BYTES`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooBig {
    pub bytes: usize,
}

impl fmt::Display for TooBig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "saved command lines would take {} bytes, over the {MAX_BYTES}-byte budget; clear some with `catnipctl overrides clear`",
            self.bytes
        )
    }
}

impl Overrides {
    /// Reads the variable's contents. Lines that make no sense are
    /// skipped: a damaged variable loses those overrides, nothing more.
    /// Command lines are cleaned as [`Overrides::set`] cleans them, so no
    /// control character written by the OS reaches a kernel, and what is
    /// read writes back the same (`lines` drops a line's last `\r`).
    #[must_use]
    pub fn parse(data: &[u8]) -> Self {
        let text = String::from_utf8_lossy(data);
        let mut lines = text.lines();
        if lines.next() != Some(HEADER) {
            return Self::default();
        }
        let mut out = Self::default();
        for line in lines {
            if let Some((id, cmdline)) = line.split_once('\t')
                && valid_id(id)
            {
                out.put(id, &clean(cmdline));
            }
        }
        out
    }

    /// What the variable holds; empty when there are no overrides, which
    /// means the variable should be deleted.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        if self.items.is_empty() {
            return Vec::new();
        }
        let mut out = String::from(HEADER);
        for (id, cmdline) in &self.items {
            out.push_str(&format!("\n{id}\t{cmdline}"));
        }
        out.push('\n');
        out.into_bytes()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// The overrides, as (entry id, command line).
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.items.iter().map(|(id, line)| (id.as_str(), line.as_str()))
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&str> {
        self.items.iter().find(|(i, _)| i == id).map(|(_, line)| line.as_str())
    }

    /// Saves `cmdline` for `id`, unless that would break the budget.
    /// Returns whether anything changed.
    pub fn set(&mut self, id: &str, cmdline: &str) -> Result<bool, TooBig> {
        let cmdline = clean(cmdline);
        if self.get(id) == Some(cmdline.as_str()) {
            return Ok(false);
        }
        let mut next = self.clone();
        next.put(id, &cmdline);
        let bytes = next.to_bytes().len();
        if bytes > MAX_BYTES {
            return Err(TooBig { bytes });
        }
        *self = next;
        Ok(true)
    }

    /// Forgets the override of `id`. Returns whether there was one.
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|(i, _)| i != id);
        self.items.len() != before
    }

    /// Drops the overrides whose entry is gone (say, a kernel update
    /// renamed its BLS file), and returns their ids.
    pub fn prune(&mut self, entries: &[Entry]) -> Vec<String> {
        let mut gone = Vec::new();
        self.items.retain(|(id, _)| {
            let keep = entries.iter().any(|e| e.id.as_str() == id && e.cmdline().is_some());
            if !keep {
                gone.push(id.clone());
            }
            keep
        });
        gone
    }

    /// Puts each override in place of its entry's command line, keeping
    /// the original in [`Entry::original_cmdline`].
    pub fn apply(&self, entries: &mut [Entry]) {
        for entry in entries {
            let Some(line) = self.get(entry.id.as_str()) else { continue };
            let Some(original) = entry.cmdline().map(ToString::to_string) else { continue };
            if entry.set_cmdline(line) {
                entry.original_cmdline = Some(original);
            }
        }
    }

    fn put(&mut self, id: &str, cmdline: &str) {
        match self.items.iter_mut().find(|(i, _)| i == id) {
            Some(item) => item.1 = cmdline.into(),
            None => self.items.push((id.into(), cmdline.into())),
        }
    }
}

/// What an id must look like to be stored: what `bli` ids look like.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && !id.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// A command line with control characters (newlines, tabs) as spaces, and
/// no space at either end.
fn clean(cmdline: &str) -> String {
    cmdline.chars().map(|c| if c.is_control() { ' ' } else { c }).collect::<String>().trim().into()
}

/// What saving an edit changes, as the menu decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub id: String,
    /// The line to keep; `None` removes the override, because the line
    /// saved is the entry's original one.
    pub cmdline: Option<String>,
}

impl Change {
    /// Applies the change. Returns whether anything changed.
    pub fn apply_to(&self, overrides: &mut Overrides) -> Result<bool, TooBig> {
        match &self.cmdline {
            Some(line) => overrides.set(&self.id, line),
            None => Ok(overrides.remove(&self.id)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EfiPath, EntryKind, Origin, VolumeRef};
    use alloc::vec;

    fn linux(id: &str, cmdline: &str) -> Entry {
        let kind = EntryKind::Linux {
            volume: VolumeRef::Esp,
            kernel: EfiPath::from_bls("/k"),
            initrds: vec![],
            cmdline: cmdline.into(),
            legacy_initrd: false,
        };
        Entry::new(id, id, kind, Origin::Config)
    }

    #[test]
    fn round_trip() {
        let mut o = Overrides::default();
        assert!(o.to_bytes().is_empty());
        assert_eq!(o.set("arch", "root=/dev/sda2 rw\tquiet\n"), Ok(true));
        assert_eq!(o.set("arch", "root=/dev/sda2 rw quiet"), Ok(false));
        assert_eq!(o.set("lts", ""), Ok(true));
        let bytes = o.to_bytes();
        assert_eq!(core::str::from_utf8(&bytes).unwrap(), "catnip-overrides 1\narch\troot=/dev/sda2 rw quiet\nlts\t\n");
        let back = Overrides::parse(&bytes);
        assert_eq!(back, o);
        assert_eq!(back.get("lts"), Some(""));
        assert!(Overrides::parse(b"something else\narch\tx").is_empty());
        assert_eq!(Overrides::parse(b"catnip-overrides 1\nno tab\n\tempty id\nok\tline").len(), 1);
    }

    #[test]
    fn parse_cleans_what_the_os_wrote() {
        // Found by fuzzing: `lines` drops a line's last `\r`, so a command
        // line ending in `\r` lost one on every write and read.
        let o = Overrides::parse(b"catnip-overrides 1\nlts\t\r\r\r\narch\t\0root=/x\x7fquiet\r\n");
        assert_eq!(o.get("lts"), Some(""));
        assert_eq!(o.get("arch"), Some("root=/x quiet"));
        assert_eq!(Overrides::parse(&o.to_bytes()), o);
    }

    #[test]
    fn budget() {
        let mut o = Overrides::default();
        let long: String = core::iter::repeat_n('x', 2000).collect();
        assert_eq!(o.set("a", &long), Ok(true));
        assert_eq!(o.set("b", &long), Ok(true));
        let err = o.set("c", &long).unwrap_err();
        assert!(err.bytes > MAX_BYTES);
        assert_eq!(o.len(), 2);
        // Replacing one with something shorter still fits.
        assert_eq!(o.set("a", "short"), Ok(true));
    }

    #[test]
    fn apply_and_prune() {
        let mut o = Overrides::default();
        o.set("arch", "edited").unwrap();
        o.set("gone", "x").unwrap();
        let mut entries = vec![linux("arch", "original"), linux("lts", "lts line")];
        assert_eq!(o.prune(&entries), ["gone"]);
        o.apply(&mut entries);
        assert_eq!(entries[0].cmdline(), Some("edited"));
        assert_eq!(entries[0].original_cmdline.as_deref(), Some("original"));
        assert_eq!(entries[1].original_cmdline, None);
        let change = Change { id: "arch".into(), cmdline: None };
        assert_eq!(change.apply_to(&mut o), Ok(true));
        assert!(o.is_empty());
    }
}
