//! `os-release` files (`KEY=value` lines, values optionally quoted), as
//! embedded in a UKI's `.osrel` section.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OsRelease {
    pairs: Vec<(String, String)>,
}

impl OsRelease {
    #[must_use]
    pub fn parse(text: &str) -> Self {
        let mut pairs = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else { continue };
            if key.is_empty() || !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                continue;
            }
            pairs.push((key.into(), unquote(value.trim())));
        }
        Self { pairs }
    }

    /// The last value of `key`, if not empty.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str()).filter(|v| !v.is_empty())
    }

    /// What to call the system: `PRETTY_NAME`, else `NAME`, else `ID`.
    #[must_use]
    pub fn title(&self) -> Option<&str> {
        self.get("PRETTY_NAME").or_else(|| self.get("NAME")).or_else(|| self.get("ID"))
    }

    /// `ID`, then each `ID_LIKE` value, skipping any that is not a valid
    /// id: the icon names to try for this system (DESIGN.md, Icons).
    #[must_use]
    pub fn os_ids(&self) -> Vec<String> {
        let like = self.get("ID_LIKE").unwrap_or_default().split_ascii_whitespace();
        let mut ids: Vec<String> = Vec::new();
        for id in self.get("ID").into_iter().chain(like) {
            if crate::entry::is_os_id(id) && !ids.iter().any(|known| known == id) {
                ids.push(id.into());
            }
        }
        ids
    }
}

/// A shell-style value: `"…"` with `\"`, `\\`, `` \` `` and `\$` escapes,
/// `'…'` taken as is, or a bare word.
fn unquote(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(quote @ ('"' | '\'')) => {
            let mut out = String::new();
            while let Some(c) = chars.next() {
                match c {
                    c if c == quote => break,
                    '\\' if quote == '"' => match chars.next() {
                        Some(next @ ('"' | '\\' | '`' | '$')) => out.push(next),
                        Some(next) => {
                            out.push('\\');
                            out.push(next);
                        }
                        None => out.push('\\'),
                    },
                    c => out.push(c),
                }
            }
            out
        }
        _ => value.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_arch() {
        let text = "NAME=\"Arch Linux\"\nPRETTY_NAME=\"Arch Linux\"\nID=arch\nBUILD_ID=rolling\nANSI_COLOR=\"38;2;23;147;209\"\n# comment\nLOGO=archlinux-logo\n";
        let os = OsRelease::parse(text);
        assert_eq!(os.title(), Some("Arch Linux"));
        assert_eq!(os.get("ID"), Some("arch"));
        assert_eq!(os.get("VERSION_ID"), None);
    }

    #[test]
    fn quoting() {
        let os =
            OsRelease::parse("A='it''s'\nB=\"say \\\"hi\\\" \\$HOME \\n\"\nC=plain\nD=\"\"\n bad line\n=x\nK-1=no");
        assert_eq!(os.get("A"), Some("it"));
        assert_eq!(os.get("B"), Some("say \"hi\" $HOME \\n"));
        assert_eq!(os.get("C"), Some("plain"));
        assert_eq!(os.get("D"), None);
        assert_eq!(os.get("K-1"), None);
    }

    #[test]
    fn os_ids_are_id_then_id_like() {
        let os = OsRelease::parse("ID=endeavouros\nID_LIKE=\"arch  Arch ../x arch\"\n");
        assert_eq!(os.os_ids(), ["endeavouros", "arch"]);
        assert_eq!(OsRelease::parse("ID_LIKE=debian").os_ids(), ["debian"]);
        assert!(OsRelease::parse("ID=\"Not An Id\"").os_ids().is_empty());
    }

    #[test]
    fn title_falls_back() {
        assert_eq!(OsRelease::parse("NAME=Fedora\nID=fedora").title(), Some("Fedora"));
        assert_eq!(OsRelease::parse("ID=fedora").title(), Some("fedora"));
        assert_eq!(OsRelease::parse("").title(), None);
    }
}
