//! Reading a kernel command line the way the kernel does, and the editor's
//! typo assistance (DESIGN.md, Typo assistance): did-you-mean for parameter
//! names and `systemd.unit` targets, repeated parameters, unbalanced
//! quotes, `root=PARTUUID=…` and `resume=PARTUUID=…` against the partitions
//! the firmware sees, and the kernel's 2048-byte limit. None of these
//! blocks booting: each is a warning shown under the editor.
//!
//! Lines are slices of `char`s, as the editor holds them, and every
//! position is a character index.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::ops::Range;

use crate::guid::Guid;
use crate::params::{KNOWN, REPEATABLE, VALUES};
use crate::text::typo_distance;

/// The x86 kernel's default `COMMAND_LINE_SIZE`: it drops what is past it.
pub const MAX_BYTES: usize = 2048;

/// Parameters checked against the partitions the firmware sees.
const PARTUUID_KEYS: &[&str] = &["root", "resume"];
const PARTUUID: &str = "PARTUUID=";

/// A problem with part of a command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Warning {
    /// The characters to underline, in order.
    pub spans: Vec<Range<usize>>,
    pub message: String,
}

impl Warning {
    fn new(span: Range<usize>, message: String) -> Self {
        Self { spans: alloc::vec![span], message }
    }
}

/// What the checks know about the machine.
#[derive(Debug, Clone, Copy, Default)]
pub struct Context<'a> {
    /// The PARTUUIDs of every GPT partition the firmware sees; `None` if
    /// they are not known, and then `PARTUUID=` values are not checked.
    pub partitions: Option<&'a [Guid]>,
}

/// The parameters of `line`, as the kernel splits them: at whitespace
/// outside double quotes.
#[must_use]
pub fn tokens(line: &[char]) -> Vec<Range<usize>> {
    let mut out = Vec::new();
    let mut start = None;
    let mut quoted = false;
    for (i, &c) in line.iter().enumerate() {
        if c.is_whitespace() && !quoted {
            if let Some(start) = start.take() {
                out.push(start..i);
            }
            continue;
        }
        start.get_or_insert(i);
        if c == '"' {
            quoted = !quoted;
        }
    }
    if let Some(start) = start {
        out.push(start..line.len());
    }
    out
}

/// A parameter's name: what comes before the first `=`, without quotes.
#[must_use]
pub fn key(token: &[char]) -> String {
    token.iter().take_while(|&&c| c != '=').filter(|&&c| c != '"').collect()
}

/// A parameter's value: what comes after the first `=`, without the quotes
/// around it; `None` for a flag.
#[must_use]
pub fn value(token: &[char]) -> Option<String> {
    let at = token.iter().position(|&c| c == '=')?;
    let value: String = token[at + 1..].iter().collect();
    let value = value.strip_prefix('"').map_or(value.as_str(), |v| v.strip_suffix('"').unwrap_or(v));
    Some(value.into())
}

/// A parameter name as the kernel and systemd compare them, where `-` and
/// `_` are the same character.
#[must_use]
pub fn normalize(name: &str) -> String {
    name.replace('-', "_")
}

/// Whether `name` (without `=`) is a parameter Catnip knows.
#[must_use]
pub fn is_known(name: &str) -> bool {
    let name = normalize(name);
    KNOWN.iter().any(|known| known.trim_end_matches('=') == name)
}

/// The known parameter `name` is most likely a typo of, if any.
///
/// For `module.param` names whose module Catnip knows, only that module's
/// parameters are candidates and only one edit away: module parameters are
/// endless, and a near miss inside a known module is more often a real
/// parameter Catnip does not list than a typo.
#[must_use]
pub fn suggest(name: &str) -> Option<&'static str> {
    let name = normalize(name);
    if name.is_empty() || is_known(&name) {
        return None;
    }
    let names = KNOWN.iter().map(|known| known.trim_end_matches('='));
    let module = name.split_once('.').map(|(module, _)| module).filter(|module| {
        let prefix = format!("{module}.");
        KNOWN.iter().any(|known| known.starts_with(&prefix))
    });
    let (limit, candidates): (usize, Vec<&'static str>) = match module {
        Some(module) => (1, names.filter(|known| known.split_once('.').is_some_and(|(m, _)| m == module)).collect()),
        None => (2.min(name.chars().count().saturating_sub(1)), names.collect()),
    };
    closest(&name, candidates, limit)
}

fn closest(word: &str, candidates: impl IntoIterator<Item = &'static str>, limit: usize) -> Option<&'static str> {
    let length = word.chars().count();
    candidates
        .into_iter()
        // The distance is at least the difference in length: skip the work.
        .filter(|candidate| candidate.chars().count().abs_diff(length) <= limit)
        .map(|candidate| (typo_distance(word, candidate), candidate))
        .filter(|&(distance, _)| distance <= limit)
        .min_by_key(|&(distance, _)| distance)
        .map(|(_, candidate)| candidate)
}

/// Every warning for `line`, in the order of their first span.
#[must_use]
pub fn check(line: &[char], cx: &Context<'_>) -> Vec<Warning> {
    let mut warnings = Vec::new();
    let all = tokens(line);
    // A bare `--` ends the kernel's parameters: the rest is for init.
    let end = all.iter().position(|t| line[t.clone()] == ['-', '-']).unwrap_or(all.len());
    let params = &all[..end];

    let mut seen: Vec<(String, Vec<Range<usize>>)> = Vec::new();
    for range in params {
        let token = &line[range.clone()];
        let name = key(token);
        let value = value(token);
        let shown = |name: &str| if value.is_some() { format!("{name}=") } else { String::from(name) };
        if let Some(suggestion) = suggest(&name) {
            let key_end = range.start + token.iter().position(|&c| c == '=').unwrap_or(token.len());
            warnings.push(Warning::new(
                range.start..key_end,
                format!("`{}`: did you mean `{}`?", shown(&name), shown(suggestion)),
            ));
        }
        let Some(value) = value else { continue };
        let normal = normalize(&name);
        let value_start = range.start + token.iter().position(|&c| c == '=').map_or(token.len(), |at| at + 1);
        if let Some((_, values)) = VALUES.iter().find(|(key, _)| *key == normal)
            && !values.contains(&value.as_str())
            && let Some(suggestion) = closest(&value, values.iter().copied(), 2)
        {
            warnings.push(Warning::new(
                value_start..range.end,
                format!("`{name}={value}`: did you mean `{name}={suggestion}`?"),
            ));
        }
        if PARTUUID_KEYS.contains(&normal.as_str())
            && let Some(message) = check_partuuid(&name, &value, cx)
        {
            warnings.push(Warning::new(value_start..range.end, message));
        }
        match seen.iter_mut().find(|(key, _)| *key == normal) {
            Some((_, spans)) => spans.push(range.clone()),
            None => seen.push((normal, alloc::vec![range.clone()])),
        }
    }
    for (normal, spans) in seen {
        if spans.len() > 1 && !REPEATABLE.contains(&normal.as_str()) {
            let name = key(&line[spans[0].clone()]);
            let times = match spans.len() {
                2 => String::from("twice"),
                n => format!("{n} times"),
            };
            warnings.push(Warning {
                spans,
                message: format!("`{name}=` is given {times}; usually only the last one counts"),
            });
        }
    }

    if let Some(open) = unclosed_quote(line) {
        warnings.push(Warning::new(
            open..line.len(),
            "unbalanced `\"`: the kernel reads everything after it as one parameter".into(),
        ));
    }
    let bytes: usize = line.iter().map(|c| c.len_utf8()).sum();
    if bytes > MAX_BYTES {
        let mut total = 0;
        let cut = line.iter().position(|c| {
            total += c.len_utf8();
            total > MAX_BYTES
        });
        warnings.push(Warning::new(
            cut.unwrap_or(line.len())..line.len(),
            format!("the line is {bytes} bytes long; the kernel keeps only the first {MAX_BYTES}"),
        ));
    }
    warnings.sort_by_key(|w| w.spans.first().map_or(0, |span| span.start));
    warnings
}

/// Where an unclosed double quote opens, if one does.
fn unclosed_quote(line: &[char]) -> Option<usize> {
    let mut open = None;
    for (i, &c) in line.iter().enumerate() {
        if c == '"' {
            open = if open.is_some() { None } else { Some(i) };
        }
    }
    open
}

/// A problem with `name=value` where the value may name a partition by its
/// PARTUUID, as `root=` and `resume=` do.
fn check_partuuid(name: &str, value: &str, cx: &Context<'_>) -> Option<String> {
    let Some(rest) = value.strip_prefix(PARTUUID) else {
        let looks_like = value.get(..PARTUUID.len()).is_some_and(|p| p.eq_ignore_ascii_case(PARTUUID));
        return looks_like.then(|| format!("`{name}=`: the kernel only understands `PARTUUID=` in capitals"));
    };
    // `PARTUUID=<guid>/PARTNROFF=<n>` names a partition relative to it.
    let id = rest.split_once('/').map_or(rest, |(id, _)| id);
    let Some(guid) = Guid::parse(id) else {
        // An MBR disk's `SSSSSSSS-PP`: nothing to check it against.
        let mbr =
            id.len() == 11 && id.char_indices().all(|(i, c)| if i == 8 { c == '-' } else { c.is_ascii_hexdigit() });
        return (!mbr).then(|| format!("`{name}=PARTUUID={id}`: not a valid partition GUID"));
    };
    let partitions = cx.partitions.filter(|p| !p.is_empty())?;
    if partitions.contains(&guid) {
        return None;
    }
    let mut message = format!("`{name}=`: the firmware sees no partition with PARTUUID {guid}");
    let typed = format!("{guid}");
    let near = partitions
        .iter()
        .map(|p| (typo_distance(&typed, &format!("{p}")), p))
        .filter(|&(distance, _)| distance <= 2)
        .min_by_key(|&(distance, _)| distance);
    if let Some((_, guid)) = near {
        message.push_str(&format!("; did you mean {guid}?"));
    }
    Some(message)
}

/// What Tab does to a partly typed parameter name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completion {
    /// Nothing known starts like this, or it is already complete.
    None,
    /// Insert this text: every candidate continues with it.
    Extend(String),
    /// Several parameters start like this, and they differ at once.
    Ambiguous(Vec<&'static str>),
}

/// Completes `prefix`, the start of a parameter name. Values are not
/// completed: a prefix with `=` or a quote in it gets [`Completion::None`].
#[must_use]
pub fn complete(prefix: &str) -> Completion {
    let typed = normalize(prefix);
    if typed.is_empty() || !typed.is_ascii() || typed.contains(['=', '"']) {
        return Completion::None;
    }
    let candidates: Vec<&'static str> = KNOWN.iter().copied().filter(|k| normalize(k).starts_with(&typed)).collect();
    let Some(first) = candidates.first() else { return Completion::None };
    // Known names are ASCII, so byte offsets are character offsets.
    let common = candidates
        .iter()
        .fold(first.len(), |len, c| first.bytes().zip(c.bytes()).take(len).take_while(|(a, b)| a == b).count());
    if common > typed.len() {
        return Completion::Extend(first[typed.len()..common].into());
    }
    // `earlycon` and `earlycon=`: complete as typed.
    if candidates.iter().all(|c| c.trim_end_matches('=') == typed) {
        return Completion::None;
    }
    Completion::Ambiguous(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec;

    fn chars(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    fn texts(line: &str) -> Vec<String> {
        let line = chars(line);
        tokens(&line).into_iter().map(|r| line[r].iter().collect()).collect()
    }

    fn warnings(line: &str, partitions: Option<&[Guid]>) -> Vec<(String, Vec<String>)> {
        let line = chars(line);
        check(&line, &Context { partitions })
            .into_iter()
            .map(|w| (w.message, w.spans.into_iter().map(|s| line[s].iter().collect()).collect()))
            .collect()
    }

    fn messages(line: &str) -> Vec<String> {
        warnings(line, None).into_iter().map(|(message, _)| message).collect()
    }

    const ROOT: &str = "ca7c0de0-0000-4000-8000-00000000f00d";
    const ESP: &str = "ca7c0de0-0000-4000-8000-000000000e5b";

    fn partitions() -> Vec<Guid> {
        [ROOT, ESP].iter().map(|g| Guid::parse(g).unwrap()).collect()
    }

    #[test]
    fn splits_like_the_kernel() {
        assert_eq!(texts("  root=/dev/sda2   rw\tquiet "), ["root=/dev/sda2", "rw", "quiet"]);
        assert_eq!(texts(r#"a="b c" d"#), [r#"a="b c""#, "d"]);
        assert_eq!(texts(r#""quoted flag" x"#), [r#""quoted flag""#, "x"]);
        assert_eq!(texts(r#"open="never closed x y"#), [r#"open="never closed x y"#]);
        assert!(texts("").is_empty());
        assert!(texts("   ").is_empty());
    }

    #[test]
    fn keys_and_values() {
        assert_eq!(key(&chars("root=PARTUUID=x")), "root");
        assert_eq!(value(&chars("root=PARTUUID=x")).as_deref(), Some("PARTUUID=x"));
        assert_eq!(key(&chars("quiet")), "quiet");
        assert_eq!(value(&chars("quiet")), None);
        assert_eq!(value(&chars("x=")).as_deref(), Some(""));
        assert_eq!(value(&chars(r#"acpi_osi="Windows 2015""#)).as_deref(), Some("Windows 2015"));
        assert_eq!(key(&chars(r#""a=b""#)), "a");
    }

    #[test]
    fn known_names_ignore_dash_versus_underscore() {
        assert!(is_known("nvidia-drm.modeset"));
        assert!(is_known("nvidia_drm.modeset"));
        assert!(is_known("systemd.mount-extra"));
        assert!(is_known("quiet"));
        assert!(!is_known("quiet="));
        assert!(!is_known("nomodset"));
    }

    #[test]
    fn did_you_mean() {
        assert_eq!(suggest("nomodset"), Some("nomodeset"));
        assert_eq!(suggest("quite"), Some("quiet"));
        assert_eq!(suggest("loglvel"), Some("loglevel"));
        assert_eq!(suggest("systmd.unit"), Some("systemd.unit"));
        assert_eq!(suggest("systemd.unti"), Some("systemd.unit"));
        assert_eq!(suggest("nvidia-drm.modset"), Some("nvidia_drm.modeset"));
        assert_eq!(suggest("rd.luks.uud"), Some("rd.luks.uuid"));
        // Known, or nothing close: no suggestion.
        for name in ["quiet", "root", "nvidia-drm.modeset", "catnip.test", "zram", "S", "3", ""] {
            assert_eq!(suggest(name), None, "{name}");
        }
        // Inside a known module, only one edit away.
        assert_eq!(suggest("i915.enable_dpcd_backlight"), None);
        assert_eq!(suggest("amdgpu.abmlevel"), None);
    }

    #[test]
    fn warns_about_typos_in_names_and_targets() {
        assert_eq!(
            warnings("quiet nomodset=1 nomodset rw", None),
            [
                ("`nomodset=`: did you mean `nomodeset=`?".to_string(), vec!["nomodset".to_string()]),
                ("`nomodset`: did you mean `nomodeset`?".to_string(), vec!["nomodset".to_string()]),
            ]
        );
        assert_eq!(
            warnings("systemd.unit=rescue.taget", None),
            [(
                "`systemd.unit=rescue.taget`: did you mean `systemd.unit=rescue.target`?".to_string(),
                vec!["rescue.taget".to_string()]
            )]
        );
        // Custom targets are fine.
        assert!(messages("systemd.unit=my-own.target").is_empty());
        assert!(messages("root=/dev/sda2 rw quiet splash loglevel=3 rd.luks.name=x=root").is_empty());
    }

    #[test]
    fn warns_about_repeats() {
        assert_eq!(
            warnings("root=/dev/sda1 rw root=/dev/sda2", None),
            [(
                "`root=` is given twice; usually only the last one counts".to_string(),
                vec!["root=/dev/sda1".to_string(), "root=/dev/sda2".to_string()]
            )]
        );
        assert_eq!(messages("a=1 a=2 a=3"), ["`a=` is given 3 times; usually only the last one counts"]);
        // Repeatable parameters and flags are fine.
        assert!(messages("console=tty0 console=ttyS0,115200 rd.luks.uuid=a rd.luks.uuid=b quiet quiet").is_empty());
        // `-` and `_` are one character here too.
        assert_eq!(messages("systemd.log-level=info systemd.log_level=debug").len(), 1);
    }

    #[test]
    fn warns_about_unbalanced_quotes() {
        assert_eq!(
            warnings(r#"a="b c" d="e f"#, None),
            [(
                "unbalanced `\"`: the kernel reads everything after it as one parameter".to_string(),
                vec![r#""e f"#.to_string()]
            )]
        );
        assert!(messages(r#"a="b c""#).is_empty());
    }

    #[test]
    fn checks_partuuids_against_the_firmware() {
        let known = partitions();
        let bad = "ca7c0de0-0000-4000-8000-00000000f00f";
        let line = format!("root=PARTUUID={bad} rw");
        assert_eq!(
            warnings(&line, Some(&known)),
            [(
                format!("`root=`: the firmware sees no partition with PARTUUID {bad}; did you mean {ROOT}?"),
                vec![format!("PARTUUID={bad}")]
            )]
        );
        // Far from every partition: no suggestion.
        let far = "01234567-89ab-cdef-0123-456789abcdef";
        assert_eq!(
            messages_with(&format!("resume=PARTUUID={far}"), &known),
            [format!("`resume=`: the firmware sees no partition with PARTUUID {far}")]
        );
        // Found, in either case, with or without PARTNROFF.
        assert!(messages_with(&format!("root=PARTUUID={ROOT}"), &known).is_empty());
        assert!(messages_with(&format!("root=PARTUUID={}", ROOT.to_uppercase()), &known).is_empty());
        assert!(messages_with(&format!("root=PARTUUID={ESP}/PARTNROFF=1"), &known).is_empty());
        // Unknown partitions, or none reported: nothing to compare with.
        assert!(messages(&line).is_empty());
        assert!(messages_with(&line, &[]).is_empty());
        // Malformed, MBR, lower case.
        assert_eq!(
            messages_with("root=PARTUUID=ca7c0de0-zz", &known),
            ["`root=PARTUUID=ca7c0de0-zz`: not a valid partition GUID"]
        );
        assert!(messages_with("root=PARTUUID=0a1b2c3d-02", &known).is_empty());
        assert_eq!(
            messages_with(&format!("root=partuuid={ROOT}"), &known),
            ["`root=`: the kernel only understands `PARTUUID=` in capitals"]
        );
        // Other parameters are not partitions.
        assert!(messages_with(&format!("rd.luks.uuid=PARTUUID={bad}"), &known).is_empty());
    }

    fn messages_with(line: &str, partitions: &[Guid]) -> Vec<String> {
        warnings(line, Some(partitions)).into_iter().map(|(message, _)| message).collect()
    }

    #[test]
    fn stops_at_double_dash() {
        assert!(messages("quiet -- nomodset root=a root=b").is_empty());
        assert_eq!(messages("nomodset -- x").len(), 1);
    }

    #[test]
    fn warns_past_the_kernel_limit() {
        let line = format!("quiet {}", "x".repeat(MAX_BYTES));
        let found = warnings(&line, None);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, format!("the line is {} bytes long; the kernel keeps only the first 2048", line.len()));
        assert_eq!(found[0].1, ["xxxxxx"]);
        // Bytes, not characters.
        let line = "é".repeat(1025);
        assert_eq!(messages(&line).len(), 1);
        assert!(messages(&"é".repeat(1024)).is_empty());
    }

    #[test]
    fn warnings_are_in_line_order() {
        let found = messages("nomodset root=a quite root=b");
        assert_eq!(found.len(), 3, "{found:?}");
        assert!(found[0].starts_with("`nomodset`"));
        assert!(found[1].starts_with("`root=` is given twice"));
        assert!(found[2].starts_with("`quite`"));
    }

    #[test]
    fn completes_names() {
        assert_eq!(complete("nomod"), Completion::Extend("eset".into()));
        assert_eq!(complete("systemd.un"), Completion::Extend("i".into()));
        assert_eq!(
            complete("systemd.uni"),
            Completion::Ambiguous(vec!["systemd.unit=", "systemd.unified_cgroup_hierarchy="])
        );
        assert_eq!(complete("systemd.unit"), Completion::Extend("=".into()));
        assert_eq!(complete("nvidia-drm.mod"), Completion::Extend("eset=".into()));
        assert_eq!(complete("earlyc"), Completion::Extend("on".into()));
        assert_eq!(complete("earlycon"), Completion::None);
        assert_eq!(complete("quiet"), Completion::None);
        assert_eq!(complete("zzz"), Completion::None);
        assert_eq!(complete(""), Completion::None);
        assert_eq!(complete("root="), Completion::None);
        assert_eq!(complete("init=\"/bin"), Completion::None);
        let Completion::Ambiguous(roots) = complete("root") else { panic!("{:?}", complete("root")) };
        assert!(roots.contains(&"root=") && roots.contains(&"rootwait") && roots.contains(&"rootflags="), "{roots:?}");
    }
}
