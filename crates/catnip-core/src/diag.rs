//! Problems found in the files Catnip reads: `catnip.toml`, BLS entries,
//! Unified Kernel Images.
//!
//! Every parser reports what it rejects as a [`Problem`] with the file and,
//! when it has one, the line and column, and carries on with what it could
//! read (DESIGN.md, Configuration system). The menu shows the first problem
//! in a banner and all of them in a list; `catnipctl check` prints them.

use alloc::format;
use alloc::string::{String, ToString};
use core::fmt;

/// A position in a text file. Both start at 1; the column counts
/// characters, not bytes, so it matches what an editor shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Pos {
    pub line: u32,
    pub col: u32,
}

impl Pos {
    #[must_use]
    pub const fn new(line: u32, col: u32) -> Self {
        Self { line, col }
    }
}

impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.line, self.col)
    }
}

/// How bad a problem is. An error means a setting or an entry was dropped
/// (it fell back to its default); a warning means something was ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Warning,
    Error,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Warning => "warning",
            Self::Error => "error",
        })
    }
}

/// One problem in one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub severity: Severity,
    /// The file as the user knows it: `catnip.toml`, `/loader/entries/arch.conf`.
    pub file: String,
    pub pos: Option<Pos>,
    pub message: String,
}

impl Problem {
    pub fn error(file: &str, pos: Option<Pos>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Error, file: file.to_string(), pos, message: message.into() }
    }

    pub fn warning(file: &str, pos: Option<Pos>, message: impl Into<String>) -> Self {
        Self { severity: Severity::Warning, file: file.to_string(), pos, message: message.into() }
    }
}

/// `catnip.toml:42:9: expected a string, found an integer`, the form the
/// banner, the log and `catnipctl check` all use.
impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.pos {
            Some(pos) => write!(f, "{}:{pos}: {}", self.file, self.message),
            None => write!(f, "{}: {}", self.file, self.message),
        }
    }
}

/// The one-line banner the menu shows over the entries: the first error (or,
/// with no error, the first warning) and how many more there are.
#[must_use]
pub fn banner(problems: &[Problem], safe_mode: bool) -> Option<(Severity, String)> {
    let first = problems.iter().find(|p| p.severity == Severity::Error).or_else(|| problems.first())?;
    let mut text = if safe_mode { format!("Safe mode: {first}") } else { first.to_string() };
    let more = problems.len() - 1;
    if more > 0 {
        text.push_str(&format!(" (+{more} more)"));
    }
    let severity = if safe_mode { Severity::Error } else { first.severity };
    Some((severity, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_like_a_compiler() {
        let p = Problem::error("catnip.toml", Some(Pos::new(42, 9)), "expected a string, found an integer");
        assert_eq!(p.to_string(), "catnip.toml:42:9: expected a string, found an integer");
        let p = Problem::warning("/loader/entries/a.conf", None, "no `linux` or `efi` line");
        assert_eq!(p.to_string(), "/loader/entries/a.conf: no `linux` or `efi` line");
    }

    #[test]
    fn banner_prefers_errors_and_counts_the_rest() {
        assert_eq!(banner(&[], false), None);
        let warn = Problem::warning("catnip.toml", Some(Pos::new(1, 1)), "unknown key `x`");
        let err = Problem::error("catnip.toml", Some(Pos::new(3, 9)), "expected a value");
        assert_eq!(
            banner(core::slice::from_ref(&warn), false),
            Some((Severity::Warning, "catnip.toml:1:1: unknown key `x`".into()))
        );
        let (severity, text) = banner(&[warn, err], false).unwrap();
        assert_eq!(severity, Severity::Error);
        assert_eq!(text, "catnip.toml:3:9: expected a value (+1 more)");
        let err = Problem::error("catnip.toml", Some(Pos::new(3, 9)), "expected a value");
        assert_eq!(banner(&[err], true).unwrap().1, "Safe mode: catnip.toml:3:9: expected a value");
    }
}
