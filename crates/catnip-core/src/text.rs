//! Fitting text into a fixed number of columns, for the text-mode UI.
//!
//! Widths count `char`s: the firmware text console draws one cell per
//! character and has no wide or combining glyphs worth planning for.

use alloc::string::String;
use alloc::vec::Vec;

/// `text` cut or padded with spaces to exactly `width` columns. Cut text
/// ends in `...` when there is room for it.
#[must_use]
pub fn fit(text: &str, width: usize) -> String {
    let len = text.chars().count();
    let mut out = String::with_capacity(width);
    if len <= width {
        out.push_str(text);
        out.extend(core::iter::repeat_n(' ', width - len));
    } else if width > 3 {
        out.extend(text.chars().take(width - 3));
        out.push_str("...");
    } else {
        out.extend(text.chars().take(width));
    }
    out
}

/// `text` broken into lines of at most `width` columns, at spaces where
/// possible. Always returns at least one line.
#[must_use]
pub fn wrap(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut lines = Vec::new();
    let mut rest: Vec<char> = text.chars().collect();
    while rest.len() > width {
        // Break after the last space that fits, or hard at the width.
        let cut = rest[..=width].iter().rposition(|&c| c == ' ').filter(|&at| at > 0).unwrap_or(width);
        lines.push(rest[..cut].iter().collect::<String>().trim_end().into());
        let skip = rest[cut..].iter().take_while(|&&c| c == ' ').count();
        rest.drain(..cut + skip);
    }
    lines.push(rest.into_iter().collect());
    lines
}

/// The Levenshtein distance between `a` and `b`, in characters.
#[must_use]
pub fn edit_distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = (above + 1).min(row[j] + 1).min(diagonal + usize::from(ca != cb));
            diagonal = above;
        }
    }
    row[b.len()]
}

/// Like [`edit_distance`], but swapping two neighbouring characters counts
/// as one edit (the optimal string alignment distance): `quite` is one
/// edit from `quiet`. Typos in typed text are mostly of these four kinds.
#[must_use]
pub fn typo_distance(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    // Three rows: two back, one back, and the one being filled.
    let mut before: Vec<usize> = Vec::new();
    let mut previous: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = Vec::with_capacity(b.len() + 1);
        row.push(i);
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut best = (previous[j] + 1).min(row[j - 1] + 1).min(previous[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                best = best.min(before[j - 2] + 1);
            }
            row.push(best);
        }
        before = core::mem::replace(&mut previous, row);
    }
    previous[b.len()]
}

/// The candidate closest to `word`, if one is close enough to be a likely
/// typo: within two edits, and fewer edits than `word` has characters.
#[must_use]
pub fn closest<'a>(word: &str, candidates: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let limit = 2.min(word.chars().count().saturating_sub(1));
    candidates
        .into_iter()
        .map(|candidate| (edit_distance(word, candidate), candidate))
        .filter(|&(distance, _)| distance <= limit)
        .min_by_key(|&(distance, _)| distance)
        .map(|(_, candidate)| candidate)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_pads_and_cuts() {
        assert_eq!(fit("Arch", 6), "Arch  ");
        assert_eq!(fit("Arch Linux", 10), "Arch Linux");
        assert_eq!(fit("Arch Linux (fallback)", 10), "Arch Li...");
        assert_eq!(fit("Arch", 2), "Ar");
        assert_eq!(fit("é", 2), "é ");
        assert_eq!(fit("", 0), "");
    }

    #[test]
    fn wrap_breaks_at_spaces() {
        assert_eq!(wrap("root=PARTUUID=abc rw quiet", 12), ["root=PARTUUI", "D=abc rw", "quiet"]);
        assert_eq!(wrap("one two three", 7), ["one two", "three"]);
        assert_eq!(wrap("short", 80), ["short"]);
        assert_eq!(wrap("", 10), [""]);
    }

    #[test]
    fn wrap_cuts_long_words() {
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("x", 0), ["x"]);
    }

    #[test]
    fn edit_distances() {
        assert_eq!(edit_distance("", ""), 0);
        assert_eq!(edit_distance("timeout", "timeout"), 0);
        assert_eq!(edit_distance("timout", "timeout"), 1);
        assert_eq!(edit_distance("nomodset", "nomodeset"), 1);
        assert_eq!(edit_distance("kitten", "sitting"), 3);
        assert_eq!(edit_distance("", "abc"), 3);
        assert_eq!(edit_distance("é", "e"), 1);
    }

    #[test]
    fn typo_distances_count_swaps_once() {
        assert_eq!(typo_distance("quite", "quiet"), 1);
        assert_eq!(edit_distance("quite", "quiet"), 2);
        assert_eq!(typo_distance("nomodset", "nomodeset"), 1);
        assert_eq!(typo_distance("", "abc"), 3);
        assert_eq!(typo_distance("abc", ""), 3);
        assert_eq!(typo_distance("same", "same"), 0);
        assert_eq!(typo_distance("ca", "abc"), 3);
        assert_eq!(typo_distance("kitten", "sitting"), 3);
        for (a, b) in [("rescue.taget", "rescue.target"), ("f00f", "f00d"), ("ab", "ba")] {
            assert!(typo_distance(a, b) <= edit_distance(a, b));
            assert_eq!(typo_distance(a, b), typo_distance(b, a));
        }
    }

    #[test]
    fn closest_suggests_likely_typos() {
        let keys = ["timeout", "default", "menu"];
        assert_eq!(closest("timout", keys), Some("timeout"));
        assert_eq!(closest("defualt", keys), Some("default"));
        assert_eq!(closest("colour", keys), None);
        assert_eq!(closest("m", keys), None);
    }

    #[test]
    fn wrap_lines_never_exceed_the_width() {
        let text =
            "Could not load \\EFI\\Microsoft\\Boot\\bootmgfw.efi:  SECURITY_VIOLATION   (the firmware refused it)";
        for width in 1..40 {
            for line in wrap(text, width) {
                assert!(line.chars().count() <= width, "{line:?} wider than {width}");
            }
        }
    }
}
