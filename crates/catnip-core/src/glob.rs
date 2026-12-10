//! Shell-style globs on entry ids, for `discovery.hide` and `boot.default`:
//! `*` matches any run of characters (even none), `?` exactly one. Every
//! other character matches itself, case included.

/// Whether `text` matches `pattern` as a whole.
///
/// Runs in O(pattern × text) at worst: on a mismatch it only ever backs up
/// to the most recent `*`, which is enough for this pattern language.
#[must_use]
pub fn matches(pattern: &str, text: &str) -> bool {
    let pattern: alloc::vec::Vec<char> = pattern.chars().collect();
    let text: alloc::vec::Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    // Where to resume after the last `*`: (pattern index after it, text index it covers up to).
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        match pattern.get(p) {
            Some('*') => {
                star = Some((p + 1, t));
                p += 1;
            }
            Some(&c) if c == '?' || c == text[t] => {
                p += 1;
                t += 1;
            }
            _ => match star {
                // Let the last `*` swallow one more character and retry.
                Some((after, covered)) => {
                    star = Some((after, covered + 1));
                    p = after;
                    t = covered + 1;
                }
                None => return false,
            },
        }
    }
    pattern[p..].iter().all(|&c| c == '*')
}

/// Whether `pattern` has any wildcard, i.e. is more than an exact id.
#[must_use]
pub fn is_pattern(pattern: &str) -> bool {
    pattern.contains(['*', '?'])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literal() {
        assert!(matches("arch", "arch"));
        assert!(!matches("arch", "arch-lts"));
        assert!(!matches("arch", "Arch"));
        assert!(matches("", ""));
        assert!(!matches("", "x"));
    }

    #[test]
    fn star() {
        assert!(matches("auto-efi-*shell*", "auto-efi-tools-shellx64"));
        assert!(matches("auto-efi-*shell*", "auto-efi-shell"));
        assert!(!matches("auto-efi-*shell*", "auto-windows"));
        assert!(matches("*", ""));
        assert!(matches("*", "anything"));
        assert!(matches("a*b*c", "aXXbYYc"));
        assert!(matches("a*b*c", "abcbc"));
        assert!(!matches("a*b*c", "aXXbYY"));
        assert!(matches("**", "x"));
        assert!(matches("*-lts", "arch-linux-lts"));
    }

    #[test]
    fn question_mark() {
        assert!(matches("snap-root-?", "snap-root-7"));
        assert!(!matches("snap-root-?", "snap-root-17"));
        assert!(matches("?*", "é"));
        assert!(!matches("?", ""));
    }

    #[test]
    fn pathological_patterns_stay_fast() {
        let text = "a".repeat(2000);
        let pattern = "*a".repeat(50) + "b";
        assert!(!matches(&pattern, &text));
    }

    #[test]
    fn detects_wildcards() {
        assert!(is_pattern("arch-*"));
        assert!(is_pattern("a?"));
        assert!(!is_pattern("arch"));
    }
}
