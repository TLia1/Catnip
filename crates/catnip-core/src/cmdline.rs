//! `\EFI\catnip\cmdline`: M1's stand-in for configuration.
//!
//! M1 has no config parser, and a kernel command line cannot be hard-coded:
//! `root=` differs on every machine. So the built-in Linux entries take their
//! command line from this one file, written like `/etc/kernel/cmdline`. M2
//! replaces it with `options` in `catnip.toml` and in BLS entries.

use alloc::string::String;

/// Where the file lives on the ESP.
pub const PATH: &str = "/EFI/catnip/cmdline";

/// The command line held in the file's text: lines are trimmed and joined
/// with single spaces; empty lines and lines starting with `#` are skipped.
#[must_use]
pub fn parse(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut cmdline = String::with_capacity(text.len());
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty() && !line.starts_with('#')) {
        if !cmdline.is_empty() {
            cmdline.push(' ');
        }
        cmdline.push_str(line);
    }
    cmdline
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line() {
        assert_eq!(parse("root=PARTUUID=abc rw quiet\n"), "root=PARTUUID=abc rw quiet");
    }

    #[test]
    fn joins_lines_and_skips_comments() {
        let text =
            "\u{feff}# Catnip M1 command line\r\nroot=PARTUUID=abc rw\n\n   rootflags=subvol=@  \n#quiet\nsplash";
        assert_eq!(parse(text), "root=PARTUUID=abc rw rootflags=subvol=@ splash");
    }

    #[test]
    fn keeps_spaces_inside_a_line() {
        assert_eq!(parse(r#"  dyndbg="file foo.c  +p"  "#), r#"dyndbg="file foo.c  +p""#);
    }

    #[test]
    fn empty() {
        assert_eq!(parse(""), "");
        assert_eq!(parse("\n# nothing\n  \n"), "");
    }
}
