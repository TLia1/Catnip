//! `catnipctl`'s own settings, `/etc/catnip/catnipctl.toml`: where the
//! snapshots are and how much of the ESP they may use. Without the file,
//! snapper's `/.snapshots` is used if it exists.
//!
//! ```toml
//! [snapshots]
//! store_max_mb = 1024        # the kernel store's budget on the ESP
//!
//! [[snapshots.group]]
//! id = "root"                # part of each snapshot's entry id
//! provider = "snapper"       # snapper | timeshift | directory
//! path = "/.snapshots"       # where the provider's snapshots are
//! attach = "@default"        # the entry they belong to: an id, a glob, or @default
//! # subvolume = "/@snapshots/{name}/snapshot"
//! #   each snapshot's btrfs subvolume, `{name}` its folder's name; by
//! #   default found from the mount table
//! ```

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use catnip_core::snapshot;
use catnip_core::toml::{self, Kind, Table, Value};

pub const PATH: &str = "/etc/catnip/catnipctl.toml";
/// Snapper's snapshots of the root file system.
const SNAPPER_DEFAULT: &str = "/.snapshots";
const DEFAULT_BUDGET_MB: u64 = 1024;

/// Where a group's snapshots come from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    /// `<path>/<number>/info.xml` and `<path>/<number>/snapshot`.
    Snapper,
    /// `<path>/<YYYY-MM-DD_hh-mm-ss>/@`, Timeshift's btrfs layout.
    Timeshift,
    /// `<path>/<number>`: any subvolumes named by number.
    Directory,
}

impl Provider {
    pub const ALL: [(&'static str, Provider); 3] =
        [("snapper", Self::Snapper), ("timeshift", Self::Timeshift), ("directory", Self::Directory)];

    #[must_use]
    pub fn name(self) -> &'static str {
        Self::ALL.iter().find(|(_, p)| *p == self).map_or("", |(n, _)| n)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub id: String,
    pub provider: Provider,
    pub path: PathBuf,
    pub attach: String,
    /// The btrfs subvolume of the snapshot in folder `{name}`, when the
    /// mount table cannot tell (in a chroot, or building an image).
    pub subvolume: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    /// The store's budget in bytes.
    pub store_max: u64,
    pub groups: Vec<Group>,
    /// Where they were read from; `None`: the defaults.
    pub file: Option<PathBuf>,
}

impl Settings {
    /// The defaults: snapper's root snapshots if `snapper_dir` exists.
    #[must_use]
    pub fn defaults(snapper_dir: &Path) -> Self {
        let groups = if snapper_dir.is_dir() {
            vec![Group {
                id: "root".into(),
                provider: Provider::Snapper,
                path: snapper_dir.to_path_buf(),
                attach: snapshot::DEFAULT_PARENT.into(),
                subvolume: None,
            }]
        } else {
            Vec::new()
        };
        Self { store_max: DEFAULT_BUDGET_MB << 20, groups, file: None }
    }
}

/// Reads `path`, or gives the defaults if it does not exist.
pub fn load(path: &Path) -> Result<Settings, String> {
    match fs::read_to_string(path) {
        Ok(text) => parse(&text, path).map(|mut s| {
            s.file = Some(path.to_path_buf());
            s
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::defaults(Path::new(SNAPPER_DEFAULT))),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Reads the settings in `text`; an error names the line and column.
pub fn parse(text: &str, path: &Path) -> Result<Settings, String> {
    let at = |v: &Value, message: String| format!("{}:{}: {message}", path.display(), v.pos);
    let root = toml::parse(text).map_err(|f| format!("{}:{}: {}", path.display(), f.error.pos, f.error.message))?;
    let mut settings = Settings { store_max: DEFAULT_BUDGET_MB << 20, groups: Vec::new(), file: None };
    check_keys(&root, "", &["snapshots"], path)?;
    let Some(snapshots) = root.get("snapshots") else { return Ok(settings) };
    let Kind::Table(snapshots) = &snapshots.kind else {
        return Err(at(snapshots, "snapshots: expected a table".into()));
    };
    check_keys(snapshots, "snapshots.", &["store_max_mb", "group"], path)?;
    if let Some(v) = snapshots.get("store_max_mb") {
        match v.kind {
            Kind::Integer(mb @ 16..=1_048_576) => settings.store_max = (mb as u64) << 20,
            _ => return Err(at(v, "snapshots.store_max_mb: expected 16 to 1048576 (MiB)".into())),
        }
    }
    let Some(groups) = snapshots.get("group") else { return Ok(settings) };
    let Kind::Array(groups) = &groups.kind else {
        return Err(at(groups, "snapshots.group: expected [[snapshots.group]] tables".into()));
    };
    for value in &groups.items {
        let Kind::Table(t) = &value.kind else {
            return Err(at(value, "snapshots.group: expected a table".into()));
        };
        check_keys(t, "snapshots.group.", &["id", "provider", "path", "attach", "subvolume"], path)?;
        let string = |key: &str| -> Result<Option<String>, String> {
            match t.get(key) {
                None => Ok(None),
                Some(Value { kind: Kind::String(s), .. }) => Ok(Some(s.clone())),
                Some(v) => Err(at(v, format!("snapshots.group.{key}: expected a string"))),
            }
        };
        let id = string("id")?.ok_or_else(|| at(value, "snapshots.group: a group needs an `id`".into()))?;
        if !snapshot::is_group_id(&id) {
            return Err(at(
                t.get("id").unwrap_or(value),
                format!("snapshots.group.id: \"{id}\": use letters, digits, `-`, `_` and `.`"),
            ));
        }
        if settings.groups.iter().any(|g| g.id == id) {
            return Err(at(value, format!("snapshots.group: two groups are called \"{id}\"")));
        }
        let provider = match string("provider")? {
            None => Provider::Snapper,
            Some(name) => match Provider::ALL.iter().find(|(n, _)| *n == name) {
                Some(&(_, p)) => p,
                None => {
                    let v = t.get("provider").unwrap_or(value);
                    return Err(at(
                        v,
                        format!("snapshots.group.provider: expected snapper, timeshift or directory, found \"{name}\""),
                    ));
                }
            },
        };
        let path_value = match (string("path")?, provider) {
            (Some(p), _) => PathBuf::from(p),
            (None, Provider::Snapper) => PathBuf::from(SNAPPER_DEFAULT),
            (None, _) => {
                return Err(at(value, format!("snapshots.group \"{id}\": a {} group needs a `path`", provider.name())));
            }
        };
        if !path_value.is_absolute() {
            return Err(at(t.get("path").unwrap_or(value), "snapshots.group.path: expected an absolute path".into()));
        }
        let attach = string("attach")?.unwrap_or_else(|| snapshot::DEFAULT_PARENT.into());
        let subvolume = string("subvolume")?;
        if let Some(s) = &subvolume
            && (!s.starts_with('/') || !s.contains("{name}"))
        {
            let v = t.get("subvolume").unwrap_or(value);
            return Err(at(
                v,
                "snapshots.group.subvolume: expected a path from the top level with {name} in it".into(),
            ));
        }
        settings.groups.push(Group { id, provider, path: path_value, attach, subvolume });
    }
    Ok(settings)
}

fn check_keys(table: &Table, prefix: &str, known: &[&str], path: &Path) -> Result<(), String> {
    for item in &table.items {
        if !known.contains(&item.key.as_str()) {
            let mut message = format!("{}:{}: unknown key `{prefix}{}`", path.display(), item.key_pos, item.key);
            if let Some(near) = catnip_core::text::closest(&item.key, known.iter().copied()) {
                message.push_str(&format!("; did you mean `{near}`?"));
            }
            return Err(message);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &str) -> Result<Settings, String> {
        parse(text, Path::new("/etc/catnip/catnipctl.toml"))
    }

    #[test]
    fn reads_groups() {
        let s = read(
            "[snapshots]\nstore_max_mb = 512\n[[snapshots.group]]\nid = \"root\"\n\
             [[snapshots.group]]\nid = \"home\"\nprovider = \"directory\"\npath = \"/home/.snaps\"\nattach = \"arch*\"\n\
             subvolume = \"/@home-snaps/{name}\"\n",
        )
        .unwrap();
        assert_eq!(s.store_max, 512 << 20);
        assert_eq!(
            s.groups,
            [
                Group {
                    id: "root".into(),
                    provider: Provider::Snapper,
                    path: "/.snapshots".into(),
                    attach: "@default".into(),
                    subvolume: None,
                },
                Group {
                    id: "home".into(),
                    provider: Provider::Directory,
                    path: "/home/.snaps".into(),
                    attach: "arch*".into(),
                    subvolume: Some("/@home-snaps/{name}".into()),
                },
            ]
        );
        assert_eq!(read("").unwrap().groups, []);
    }

    #[test]
    fn mistakes_are_named() {
        let cases = [
            (
                "[snapshots]\nstore_mx_mb = 1\n",
                "2:1: unknown key `snapshots.store_mx_mb`; did you mean `store_max_mb`?",
            ),
            ("[snapshots]\nstore_max_mb = 1\n", "2:16: snapshots.store_max_mb: expected 16 to 1048576"),
            ("[[snapshots.group]]\nprovider = \"snapper\"\n", "a group needs an `id`"),
            ("[[snapshots.group]]\nid = \"a b\"\n", "2:6: snapshots.group.id: \"a b\""),
            ("[[snapshots.group]]\nid = \"t\"\nprovider = \"timeshift\"\n", "a timeshift group needs a `path`"),
            ("[[snapshots.group]]\nid = \"t\"\nprovider = \"zfs\"\n", "expected snapper, timeshift or directory"),
            ("[[snapshots.group]]\nid = \"a\"\npath = \"rel\"\n", "expected an absolute path"),
            ("[[snapshots.group]]\nid = \"a\"\nsubvolume = \"/@s/1\"\n", "with {name} in it"),
            ("[[snapshots.group]]\nid = \"a\"\n[[snapshots.group]]\nid = \"a\"\n", "two groups are called \"a\""),
        ];
        for (text, expected) in cases {
            let e = read(text).unwrap_err();
            assert!(e.contains(expected), "{text:?}: {e}");
            assert!(e.starts_with("/etc/catnip/catnipctl.toml:"), "{e}");
        }
    }

    #[test]
    fn defaults_follow_snapper() {
        let dir = std::env::temp_dir();
        assert_eq!(Settings::defaults(&dir).groups[0].path, dir);
        assert_eq!(Settings::defaults(Path::new("/nonexistent/.snapshots")).groups, []);
    }
}
