//! The entries and state a preview shows, from a small TOML file
//! (`fixtures/default.toml` is the reference). Snapshots are written as
//! in `/EFI/catnip/snapshots.toml`: `[[group]]` and `[[snapshot]]` tables.

use catnip_core::diag::Problem;
use catnip_core::entry::{EfiPath, Entry, EntryId, EntryKind, Origin, Tries, VolumeRef};
use catnip_core::menu::{EditorOptions, Menu, Options};
use catnip_core::snapshot;
use catnip_core::toml::{self, Kind, Table, Value};
use catnip_ui::Env;

/// The built-in fixtures.
pub const DEFAULT: &str = include_str!("../fixtures/default.toml");

/// A menu to preview.
#[derive(Debug, Clone, Default)]
pub struct Fixtures {
    pub entries: Vec<Entry>,
    pub default: Option<String>,
    pub timeout_s: u64,
    pub problems: Vec<String>,
    pub env: Env,
}

fn at(value: &Value) -> String {
    format!("{}:{}", value.pos.line, value.pos.col)
}

fn string(value: &Value, what: &str) -> Result<String, String> {
    match &value.kind {
        Kind::String(s) => Ok(s.clone()),
        other => Err(format!("{}: {what}: expected a string, found {}", at(value), other.type_name())),
    }
}

fn strings(value: &Value, what: &str) -> Result<Vec<String>, String> {
    match &value.kind {
        Kind::Array(array) => array.items.iter().map(|v| string(v, what)).collect(),
        other => Err(format!("{}: {what}: expected an array of strings, found {}", at(value), other.type_name())),
    }
}

fn integer(value: &Value, what: &str) -> Result<i64, String> {
    match &value.kind {
        Kind::Integer(n) => Ok(*n),
        other => Err(format!("{}: {what}: expected an integer, found {}", at(value), other.type_name())),
    }
}

impl Fixtures {
    /// Reads fixtures; an error names the line and column.
    pub fn parse(text: &str) -> Result<Self, String> {
        let root =
            toml::parse(text).map_err(|f| format!("{}:{}: {}", f.error.pos.line, f.error.pos.col, f.error.message))?;
        let mut fixtures = Fixtures { timeout_s: 5, ..Fixtures::default() };
        for item in &root.items {
            let v = &item.value;
            match item.key.as_str() {
                "default" => fixtures.default = Some(string(v, "default")?),
                "timeout" => fixtures.timeout_s = integer(v, "timeout")?.clamp(0, 3600) as u64,
                "problems" => fixtures.problems = strings(v, "problems")?,
                "firmware_vendor" => fixtures.env.firmware_vendor = string(v, "firmware_vendor")?,
                "secure_boot" => fixtures.env.secure_boot = string(v, "secure_boot")?,
                "entry" => {
                    let Kind::Array(array) = &v.kind else {
                        return Err(format!("{}: entry: expected [[entry]] tables", at(v)));
                    };
                    for table in &array.items {
                        let Kind::Table(t) = &table.kind else {
                            return Err(format!("{}: entry: expected a table", at(table)));
                        };
                        fixtures.entries.push(entry(t)?);
                    }
                }
                // The manifest's: read below, as Catnip reads the manifest.
                "version" | "generated" | "group" | "snapshot" => {}
                other => return Err(format!("{}:{}: unknown key `{other}`", item.key_pos.line, item.key_pos.col)),
            }
        }
        if root.get("group").is_some() {
            fixtures.attach_snapshots(text)?;
        }
        Ok(fixtures)
    }

    /// Reads the `[[group]]` and `[[snapshot]]` tables and attaches each
    /// group to its entry, as discovery does with the manifest.
    fn attach_snapshots(&mut self, text: &str) -> Result<(), String> {
        const OWN: [&str; 6] = ["default", "timeout", "problems", "firmware_vendor", "secure_boot", "entry"];
        let parsed = snapshot::parse(text, "fixtures").map_err(|p| p.to_string())?;
        let mut problems: Vec<String> = parsed
            .problems
            .iter()
            .filter(|p| !OWN.iter().any(|key| p.message == format!("unknown key `{key}`")))
            .map(ToString::to_string)
            .collect();
        let default = self.default.as_deref().and_then(|id| self.entries.iter().position(|e| e.id.as_str() == id));
        let mut attached = Vec::new();
        snapshot::attach(&mut self.entries, &parsed.manifest, &[], default, |_| false, &mut attached);
        problems.extend(attached.iter().map(ToString::to_string));
        if problems.is_empty() { Ok(()) } else { Err(problems.join("\n")) }
    }

    /// The menu, its countdown running.
    #[must_use]
    pub fn menu(&self) -> Menu {
        let default = self.default.as_deref().and_then(|id| self.entries.iter().position(|e| e.id.as_str() == id));
        let problems = self
            .problems
            .iter()
            .map(|text| match text.split_once(": ") {
                Some((file, message)) => Problem::warning(file, None, message),
                None => Problem::warning("catnip.toml", None, text.as_str()),
            })
            .collect();
        Menu::new(
            self.entries.clone(),
            Options {
                default: default.or((!self.entries.is_empty()).then_some(0)),
                timeout_ms: (self.timeout_s > 0).then_some(self.timeout_s * 1000),
                problems,
                editor: EditorOptions {
                    presets: vec!["nomodeset".into(), "systemd.unit=rescue.target".into()],
                    ..EditorOptions::default()
                },
                ..Options::default()
            },
        )
    }
}

fn entry(t: &Table) -> Result<Entry, String> {
    let mut id = None;
    let mut title = None;
    let mut kind = String::from("linux");
    let mut path = String::new();
    let mut cmdline = String::new();
    let mut rest: Vec<(&str, &Value)> = Vec::new();
    for item in &t.items {
        let v = &item.value;
        match item.key.as_str() {
            "id" => id = Some(string(v, "entry.id")?),
            "title" => title = Some(string(v, "entry.title")?),
            "kind" => kind = string(v, "entry.kind")?,
            "path" => path = string(v, "entry.path")?,
            "cmdline" => cmdline = string(v, "entry.cmdline")?,
            "subtitle" | "os" | "parent" | "icon" | "tries_left" => rest.push((item.key.as_str(), v)),
            other => {
                return Err(format!("{}:{}: unknown key `entry.{other}`", item.key_pos.line, item.key_pos.col));
            }
        }
    }
    let title = title.ok_or("an [[entry]] has no title")?;
    let id = id.unwrap_or_else(|| title.to_lowercase().replace(' ', "-"));
    let path = EfiPath::from_bls(&path);
    let kind = match kind.as_str() {
        "linux" => EntryKind::Linux {
            volume: VolumeRef::Esp,
            kernel: path,
            initrds: Vec::new(),
            cmdline,
            legacy_initrd: false,
        },
        "uki" => {
            let embedded = cmdline.strip_prefix('(').and_then(|c| c.strip_suffix(')')).map(String::from);
            let cmdline = if embedded.is_some() || cmdline.is_empty() { None } else { Some(cmdline) };
            EntryKind::Uki { volume: VolumeRef::Esp, path, cmdline, embedded_cmdline: embedded }
        }
        "efi" => EntryKind::Efi { volume: VolumeRef::Esp, path, args: Some(cmdline).filter(|c| !c.is_empty()) },
        "firmware-setup" => EntryKind::FirmwareSetup,
        "reboot" => EntryKind::Reboot,
        "shutdown" => EntryKind::Shutdown,
        other => {
            return Err(format!(
                "entry {id}: kind: expected linux, uki, efi, firmware-setup, reboot or shutdown, found \"{other}\""
            ));
        }
    };
    let origin = if matches!(kind, EntryKind::FirmwareSetup | EntryKind::Reboot | EntryKind::Shutdown) {
        Origin::Builtin
    } else {
        Origin::Config
    };
    let mut entry = Entry::new(id, title, kind, origin);
    for (key, v) in rest {
        match key {
            "subtitle" => entry.subtitle = Some(string(v, "entry.subtitle")?),
            "os" => entry.os_ids = strings(v, "entry.os")?,
            "parent" => entry.parent = Some(EntryId::new(string(v, "entry.parent")?)),
            "icon" => entry.icon = Some(string(v, "entry.icon")?),
            _ => {
                let left = integer(v, "entry.tries_left")?.clamp(0, 99) as u32;
                entry.tries = Some(Tries { left, done: 3 });
            }
        }
    }
    Ok(entry)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_default_fixtures_parse() {
        let f = Fixtures::parse(DEFAULT).unwrap();
        assert_eq!(f.entries.len(), 8);
        assert_eq!(f.entries[1].parent.as_ref().map(EntryId::as_str), Some("arch"));
        assert!(f.entries[4].is_bad());
        assert!(f.entries[5].is_tool());
        let menu = f.menu();
        assert_eq!(menu.default_entry().map(|e| e.id.as_str()), Some("arch"));
        assert_eq!(menu.countdown_secs(), Some(5));
        assert_eq!(menu.problems().len(), 1);
    }

    #[test]
    fn mistakes_are_named() {
        assert_eq!(Fixtures::parse("tiemout = 3").unwrap_err(), "1:1: unknown key `tiemout`");
        assert!(Fixtures::parse("[[entry]]\ntitle = \"x\"\nkind = \"dos\"").unwrap_err().contains("found \"dos\""));
    }
}
