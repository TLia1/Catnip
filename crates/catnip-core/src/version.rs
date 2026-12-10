//! Comparing version strings the UAPI way (the UAPI Version Format
//! specification, `systemd-analyze compare-versions`), so that BLS entries
//! and UKIs sort as they do in systemd-boot: `6.12.10` after `6.12.9`,
//! `6.13~rc1` before `6.13`.
//!
//! Strings are compared segment by segment. Characters other than ASCII
//! letters, digits and `~-^.` only separate segments. A numeric segment
//! beats an alphabetic one; numbers compare by value; `~` sorts before
//! everything, even the end of the string; `-`, `^` and `.` sort before any
//! other segment; otherwise the string with more segments is newer.

use core::cmp::Ordering;

/// Compares two versions; `Greater` means `a` is newer.
#[must_use]
pub fn compare(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.as_bytes(), b.as_bytes());
    loop {
        a = skip_invalid(a);
        b = skip_invalid(b);

        // `~` marks a pre-release: older than anything, even the end.
        if a.first() == Some(&b'~') || b.first() == Some(&b'~') {
            let order = (a.first() != Some(&b'~')).cmp(&(b.first() != Some(&b'~')));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[1..];
            b = &b[1..];
        }

        // Past `~`, the string with more left is newer.
        if a.is_empty() || b.is_empty() {
            return a.cmp(b);
        }

        // `-` (version from release), `^` (patched) and `.`: the string
        // that has one where the other has a segment is older.
        for sep in *b"-^." {
            let (in_a, in_b) = (a.first() == Some(&sep), b.first() == Some(&sep));
            if in_a || in_b {
                let order = (!in_a).cmp(&!in_b);
                if order != Ordering::Equal {
                    return order;
                }
                a = &a[1..];
                b = &b[1..];
            }
        }

        if a.first().is_some_and(u8::is_ascii_digit) || b.first().is_some_and(u8::is_ascii_digit) {
            let a_len = a.iter().take_while(|c| c.is_ascii_digit()).count();
            let b_len = b.iter().take_while(|c| c.is_ascii_digit()).count();
            // A number beats letters.
            let order = (a_len != 0).cmp(&(b_len != 0));
            if order != Ordering::Equal {
                return order;
            }
            let a_num = trim_zeros(&a[..a_len]);
            let b_num = trim_zeros(&b[..b_len]);
            // More digits is a bigger number; same length compares digit by digit.
            let order = a_num.len().cmp(&b_num.len()).then_with(|| a_num.cmp(b_num));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[a_len..];
            b = &b[b_len..];
        } else {
            let a_len = a.iter().take_while(|c| c.is_ascii_alphabetic()).count();
            let b_len = b.iter().take_while(|c| c.is_ascii_alphabetic()).count();
            let common = a_len.min(b_len);
            let order = a[..common].cmp(&b[..common]).then(a_len.cmp(&b_len));
            if order != Ordering::Equal {
                return order;
            }
            a = &a[a_len..];
            b = &b[b_len..];
        }
    }
}

fn is_valid(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'~' | b'-' | b'^' | b'.')
}

fn skip_invalid(s: &[u8]) -> &[u8] {
    let skip = s.iter().take_while(|&&c| !is_valid(c)).count();
    &s[skip..]
}

fn trim_zeros(digits: &[u8]) -> &[u8] {
    let zeros = digits.iter().take_while(|&&c| c == b'0').count();
    &digits[zeros..]
}

#[cfg(test)]
mod tests {
    use super::*;
    use Ordering::{Equal, Greater, Less};

    /// Each pair was checked with `systemd-analyze compare-versions A B`.
    #[test]
    fn matches_systemd() {
        let cases: &[(&str, &str, Ordering)] = &[
            ("1.0", "1.0~rc1", Greater),
            ("6.12.10-arch1-1", "6.12.9-arch1-1", Greater),
            ("6.12.4-arch1-1", "6.12.4-arch2-1", Less),
            ("6.13~rc1", "6.12", Greater),
            ("6.13~rc1", "6.13", Less),
            ("123", "123", Equal),
            ("00123", "123", Equal),
            ("1.0a", "1.0ab", Less),
            ("1.0a", "1.0", Greater),
            ("1.0", "1.0.1", Less),
            ("123-9", "123.1-1", Less),
            ("1.0^1", "1.0", Greater),
            ("1.0^1", "1.0.1", Less),
            ("1_0", "1.0", Greater),
            ("a", "1", Less),
            ("", "1", Less),
            ("1", "", Greater),
            ("", "", Equal),
            ("1.", "1", Greater),
            ("1~", "1", Less),
            ("~", "", Less),
            ("1-", "1-^1", Greater),
            ("1--", "1-a", Less),
            ("6.12.4-lts", "6.12.4-arch1", Greater),
            ("1.0~rc1", "1.0~rc2", Less),
            ("2.0.0-1.fc41.x86_64", "2.0.0-1.fc40.x86_64", Greater),
        ];
        for &(a, b, want) in cases {
            assert_eq!(compare(a, b), want, "{a} vs {b}");
            assert_eq!(compare(b, a), want.reverse(), "{b} vs {a}");
        }
    }

    #[test]
    fn huge_numbers_do_not_overflow() {
        let big = "9".repeat(100);
        let bigger = alloc::format!("1{}", "0".repeat(100));
        assert_eq!(compare(&big, &bigger), Less);
    }
}
