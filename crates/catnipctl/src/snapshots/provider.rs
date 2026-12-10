//! Listing a group's snapshots where its provider keeps them, reading
//! their metadata files directly: no snapper binary or D-Bus is needed,
//! so this works from a pacman hook and in a chroot.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::UNIX_EPOCH;

use catnip_core::snapshot::Kind;

use crate::settings::{Group, Provider};

/// When a snapshot was taken.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum When {
    /// Seconds since 1970 (snapper writes UTC): shown in local time.
    Epoch(i64),
    /// Already local, as the manifest writes it (Timeshift's folder names).
    Local(String),
    Unknown,
}

/// A snapshot found on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// Its folder's name in the group's folder.
    pub name: String,
    pub number: u64,
    pub title: String,
    pub when: When,
    pub kind: Kind,
    pub pre: Option<u64>,
    /// Its root directory: what `/` is when it boots.
    pub root: PathBuf,
}

/// The snapshots of `group`, oldest first, and what was skipped.
pub fn list(group: &Group) -> Result<(Vec<Found>, Vec<String>), String> {
    let dir = &group.path;
    let entries = fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut found = Vec::new();
    let mut skipped = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(String::from) else { continue };
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let result = match group.provider {
            Provider::Snapper => snapper(&name, &path),
            Provider::Timeshift => timeshift(&name, &path),
            Provider::Directory => directory(&name, &path),
        };
        match result {
            Ok(Some(f)) => found.push(f),
            Ok(None) => {}
            Err(why) => skipped.push(format!("{}: {why}", path.display())),
        }
    }
    found.sort_by_key(|f| f.number);
    Ok((found, skipped))
}

/// `<number>/info.xml` and `<number>/snapshot`.
fn snapper(name: &str, path: &Path) -> Result<Option<Found>, String> {
    let Ok(number) = name.parse::<u64>() else { return Ok(None) };
    let info = path.join("info.xml");
    let root = path.join("snapshot");
    // Snapper is making or deleting it: the next sync will see it whole.
    if !root.is_dir() || !info.is_file() {
        return Ok(None);
    }
    let xml = fs::read_to_string(&info).map_err(|e| format!("info.xml: {e}"))?;
    let mut found = parse_info(&xml).map_err(|e| format!("info.xml: {e}"))?;
    if found.number != number {
        return Err(format!("info.xml says it is snapshot {}", found.number));
    }
    found.root = root;
    found.name = name.into();
    Ok(Some(found))
}

/// Snapper's `info.xml`.
pub fn parse_info(xml: &str) -> Result<Found, String> {
    let tag = |name: &str| -> Option<String> {
        let open = format!("<{name}>");
        let start = xml.find(&open)? + open.len();
        let end = xml[start..].find(&format!("</{name}>"))? + start;
        Some(unescape_xml(xml[start..end].trim()))
    };
    let number: u64 = tag("num").and_then(|n| n.parse().ok()).ok_or("no <num>")?;
    let kind = match tag("type").as_deref() {
        Some("single") | None => Kind::Single,
        Some("pre") => Kind::Pre,
        Some("post") => Kind::Post,
        Some(other) => return Err(format!("unknown <type> \"{other}\"")),
    };
    let when = tag("date").and_then(|d| epoch_of(&d)).map_or(When::Unknown, When::Epoch);
    let pre = if kind == Kind::Post { tag("pre_num").and_then(|n| n.parse().ok()) } else { None };
    Ok(Found {
        name: number.to_string(),
        number,
        title: tag("description").unwrap_or_default(),
        when,
        kind,
        pre,
        root: PathBuf::new(),
    })
}

fn unescape_xml(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

/// `2026-12-08_21-14-02/@`, with `info.json` beside it.
fn timeshift(name: &str, path: &Path) -> Result<Option<Found>, String> {
    let b = name.as_bytes();
    let digits = |r: std::ops::Range<usize>| b.get(r).is_some_and(|d| d.iter().all(u8::is_ascii_digit));
    let shaped = b.len() == 19
        && digits(0..4)
        && digits(5..7)
        && digits(8..10)
        && digits(11..13)
        && digits(14..16)
        && digits(17..19)
        && (b[4], b[7], b[10], b[13], b[16]) == (b'-', b'-', b'_', b'-', b'-');
    if !shaped {
        return Ok(None);
    }
    let root = path.join("@");
    if !root.is_dir() {
        return Err("no @ subvolume in it".into());
    }
    let number = name.bytes().filter(u8::is_ascii_digit).fold(0u64, |n, d| n * 10 + u64::from(d - b'0'));
    let comments = fs::read_to_string(path.join("info.json")).ok().and_then(|j| json_string(&j, "comments"));
    let when = When::Local(format!("{}T{}:{}:{}", &name[..10], &name[11..13], &name[14..16], &name[17..19]));
    let title = comments.unwrap_or_default();
    Ok(Some(Found { name: name.into(), number, title, when, kind: Kind::Timeshift, pre: None, root }))
}

/// A string member of a flat JSON object, the escapes JSON allows undone.
fn json_string(json: &str, key: &str) -> Option<String> {
    let at = json.find(&format!("\"{key}\""))? + key.len() + 2;
    let rest = json[at..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push(' '),
                't' => out.push(' '),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32).unwrap_or('?'));
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

/// `<number>`: a snapshot named by its number, dated by its folder.
fn directory(name: &str, path: &Path) -> Result<Option<Found>, String> {
    let Ok(number) = name.parse::<u64>() else { return Ok(None) };
    let when = fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(When::Unknown, |d| When::Epoch(d.as_secs() as i64));
    let root = path.to_path_buf();
    Ok(Some(Found { name: name.into(), number, title: String::new(), when, kind: Kind::Manual, pre: None, root }))
}

// --- Dates -------------------------------------------------------------------

/// Days since 1970-01-01 of a date in the proleptic Gregorian calendar.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date of a day count since 1970-01-01.
fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// `2026-12-08 20:14:02`, as snapper writes it (UTC), to seconds since 1970.
pub fn epoch_of(text: &str) -> Option<i64> {
    let b = text.as_bytes();
    let num = |r: std::ops::Range<usize>| -> Option<i64> {
        let s = text.get(r)?;
        s.bytes().all(|c| c.is_ascii_digit()).then(|| s.parse().ok())?
    };
    if b.len() < 19 {
        return None;
    }
    let (y, mo, d, h, mi, s) = (num(0..4)?, num(5..7)?, num(8..10)?, num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

/// `2026-12-08T20:14:02Z`.
#[must_use]
pub fn iso_utc(epoch: i64) -> String {
    let (y, m, d) = civil_from_days(epoch.div_euclid(86_400));
    let s = epoch.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

/// The times in local time with their offset, `2026-12-08T21:14:02+01:00`,
/// through `date` (which knows the time zone rules); in UTC if it fails.
#[must_use]
pub fn localize(epochs: &[i64]) -> Vec<String> {
    if epochs.is_empty() {
        return Vec::new();
    }
    let input: String = epochs.iter().map(|e| format!("@{e}\n")).collect();
    let local = (|| {
        let mut child = Command::new("date")
            .args(["-f", "-", "+%Y-%m-%dT%H:%M:%S%:z"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        use std::io::Write;
        child.stdin.take()?.write_all(input.as_bytes()).ok()?;
        let out = child.wait_with_output().ok()?;
        let lines: Vec<String> = String::from_utf8(out.stdout).ok()?.lines().map(String::from).collect();
        (out.status.success() && lines.len() == epochs.len()).then_some(lines)
    })();
    local.unwrap_or_else(|| epochs.iter().map(|&e| iso_utc(e)).collect())
}

/// Now, in local time.
#[must_use]
pub fn now() -> String {
    let secs = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64);
    localize(&[secs]).pop().unwrap_or_else(|| iso_utc(secs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapper_info() {
        let xml = "<?xml version=\"1.0\"?>\n<snapshot>\n  <type>post</type>\n  <num>143</num>\n  \
                   <date>2026-12-08 20:16:40</date>\n  <pre_num>142</pre_num>\n  \
                   <description>pacman -Syu &amp; more</description>\n  <cleanup>number</cleanup>\n</snapshot>\n";
        let f = parse_info(xml).unwrap();
        assert_eq!((f.number, f.kind, f.pre), (143, Kind::Post, Some(142)));
        assert_eq!(f.title, "pacman -Syu & more");
        assert_eq!(f.when, When::Epoch(epoch_of("2026-12-08 20:16:40").unwrap()));
        let single = parse_info("<snapshot><type>single</type><num>7</num></snapshot>").unwrap();
        assert_eq!((single.kind, single.pre, single.when), (Kind::Single, None, When::Unknown));
        assert!(parse_info("<snapshot><type>odd</type><num>7</num></snapshot>").is_err());
        assert!(parse_info("<snapshot></snapshot>").is_err());
    }

    #[test]
    fn dates() {
        assert_eq!(epoch_of("1970-01-01 00:00:00"), Some(0));
        let e = epoch_of("2026-12-08 20:14:02").unwrap();
        assert_eq!(iso_utc(e), "2026-12-08T20:14:02Z");
        assert_eq!(iso_utc(epoch_of("2024-02-29 23:59:59").unwrap()), "2024-02-29T23:59:59Z");
        assert_eq!(epoch_of("2026-13-01 00:00:00"), None);
        assert_eq!(epoch_of("yesterday"), None);
        // `date` gives local time with an offset, or this falls back to UTC.
        let local = localize(&[e]);
        assert_eq!(local.len(), 1);
        assert!(local[0].starts_with("2026-12-0"), "{local:?}");
    }

    #[test]
    fn timeshift_comments() {
        let json = r#"{ "name" : "2026-12-08_21-14-02", "comments" : "before \"the\" updateé", "tags" : "O" }"#;
        assert_eq!(json_string(json, "comments").as_deref(), Some("before \"the\" updateé"));
        assert_eq!(json_string(json, "missing"), None);
    }

    #[test]
    fn lists_each_layout() {
        let root = std::env::temp_dir().join(format!("catnipctl-provider-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let mk = |p: &str| fs::create_dir_all(root.join(p)).unwrap();
        mk("snapper/1/snapshot");
        fs::write(root.join("snapper/1/info.xml"), "<snapshot><type>single</type><num>1</num></snapshot>").unwrap();
        mk("snapper/2/snapshot");
        fs::write(root.join("snapper/2/info.xml"), "<snapshot><type>pre</type><num>2</num></snapshot>").unwrap();
        mk("snapper/3/snapshot");
        fs::write(root.join("snapper/3/info.xml"), "<snapshot><type>odd</type><num>3</num></snapshot>").unwrap();
        mk("snapper/4/snapshot");
        mk("snapper/.tmp");
        mk("ts/2026-12-08_21-14-02/@");
        mk("ts/not-a-snapshot");
        mk("dir/12");
        mk("dir/x");
        let group = |provider, path: &str| Group {
            id: "g".into(),
            provider,
            path: root.join(path),
            attach: "@default".into(),
            subvolume: None,
        };
        let (found, skipped) = list(&group(Provider::Snapper, "snapper")).unwrap();
        assert_eq!(found.iter().map(|f| (f.number, f.kind)).collect::<Vec<_>>(), [(1, Kind::Single), (2, Kind::Pre)]);
        assert_eq!(found[0].root, root.join("snapper/1/snapshot"));
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        let (found, _) = list(&group(Provider::Timeshift, "ts")).unwrap();
        assert_eq!(found[0].number, 20261208211402);
        assert_eq!(found[0].when, When::Local("2026-12-08T21:14:02".into()));
        assert_eq!(found[0].root, root.join("ts/2026-12-08_21-14-02/@"));
        let (found, _) = list(&group(Provider::Directory, "dir")).unwrap();
        assert_eq!(found.iter().map(|f| f.number).collect::<Vec<_>>(), [12]);
        assert!(list(&group(Provider::Snapper, "missing")).is_err());
        fs::remove_dir_all(&root).unwrap();
    }
}
