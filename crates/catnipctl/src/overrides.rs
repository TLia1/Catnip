//! `catnipctl overrides`: the command lines saved from the menu's editor
//! with Ctrl+S (DESIGN.md, Saved overrides). `promote` writes one into
//! the file its entry comes from, `catnip.toml` or a BLS entry, and then
//! forgets it, so that the fix outlives NVRAM and shows in the config.

use std::fs;
use std::path::Path;

use catnip_core::bls;
use catnip_core::config;
use catnip_core::entry::{Entry, Origin};

use crate::boot_menu::{self, BootMenu, Where};
use crate::efivars::Efivars;

pub const USAGE: &str = "\
usage: catnipctl overrides [list] [--esp DIR] [--xbootldr DIR]
       catnipctl overrides clear [ID]
       catnipctl overrides promote ID

  list     each saved command line, next to the entry's own
  clear    forget the saved line of ID, or every one
  promote  write ID's saved line into catnip.toml (an [[entry]]) or its BLS
           entry file, then forget it
";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    List,
    Clear(Option<String>),
    Promote(String),
}

#[derive(Debug)]
pub struct Options {
    pub command: Command,
    pub at: Where,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut at = Where::default();
        let mut words = Vec::new();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if at.take(arg, &mut args)? {
                continue;
            }
            if arg.starts_with('-') {
                return Err(format!("unknown argument `{arg}`"));
            }
            words.push(arg.clone());
        }
        let command = match words.iter().map(String::as_str).collect::<Vec<_>>()[..] {
            [] | ["list"] => Command::List,
            ["clear"] => Command::Clear(None),
            ["clear", id] => Command::Clear(Some(id.into())),
            ["promote", id] => Command::Promote(id.into()),
            ["promote"] => return Err("promote needs an entry id".into()),
            [other, ..] => return Err(format!("unknown command or extra argument after `{other}`")),
        };
        Ok(Self { command, at })
    }
}

pub fn run(options: &Options) -> Result<(), String> {
    let vars = Efivars::system();
    let mut overrides = boot_menu::load_overrides(&vars)?;
    match &options.command {
        Command::List => {
            if overrides.is_empty() {
                println!("No saved command lines.");
                return Ok(());
            }
            // The menu, to show each entry's own line; without an ESP, the
            // saved lines alone.
            let menu = BootMenu::load(&options.at, &vars).ok();
            for (id, line) in overrides.iter() {
                println!("{id}");
                println!("  saved: {line}");
                match menu.as_ref().map(|m| m.entries.iter().find(|e| e.id.as_str() == id)) {
                    Some(Some(entry)) => {
                        println!("  own:   {}", entry.original_cmdline.as_deref().unwrap_or_default());
                    }
                    Some(None) => println!("  (no such entry any more: Catnip drops it on the next boot)"),
                    None => {}
                }
            }
            Ok(())
        }
        Command::Clear(None) => {
            let n = overrides.len();
            vars.delete(catnip_core::overrides::VAR, catnip_core::bli::CATNIP_GUID)?;
            println!("Forgot {n} saved command line{}.", if n == 1 { "" } else { "s" });
            Ok(())
        }
        Command::Clear(Some(id)) => {
            if !overrides.remove(id) {
                return Err(format!("no saved command line for `{id}`"));
            }
            boot_menu::store_overrides(&vars, &overrides)?;
            println!("Forgot the saved command line of {id}.");
            Ok(())
        }
        Command::Promote(id) => {
            let line = overrides.get(id).ok_or_else(|| format!("no saved command line for `{id}`"))?.to_string();
            let menu = BootMenu::load(&options.at, &vars)?;
            let entry = menu
                .entries
                .iter()
                .find(|e| e.id.as_str() == id)
                .ok_or_else(|| format!("no entry `{id}` any more; `catnipctl overrides clear {id}` forgets it"))?;
            let file = promote(&menu, entry, &line)?;
            overrides.remove(id);
            boot_menu::store_overrides(&vars, &overrides)?;
            println!("Wrote the command line of {id} into {file}, and forgot the saved one.");
            Ok(())
        }
    }
}

/// Writes `line` into the file `entry` comes from. Returns that file.
fn promote(menu: &BootMenu, entry: &Entry, line: &str) -> Result<String, String> {
    match &entry.origin {
        Origin::Config => {
            let path = match &menu.config_path {
                Some(path) => path.clone(),
                None => return Err("there is no catnip.toml".into()),
            };
            let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let new = set_config_options(&text, entry.id.as_str(), line)?;
            // The file must still say what it said, with the new line.
            let loaded = config::load(&new);
            let ok = loaded.config.entries.iter().any(|m| m.entry.id == entry.id && m.entry.cmdline() == Some(line));
            if loaded.safe_mode || !ok {
                return Err(format!(
                    "could not edit {} safely; set `options` of `{}` by hand",
                    path.display(),
                    entry.id
                ));
            }
            write_atomically(&path, &new)?;
            Ok(path.display().to_string())
        }
        Origin::Bls(file) => {
            use catnip_core::entry::EntryKind;
            let (EntryKind::Linux { volume, .. } | EntryKind::Uki { volume, .. } | EntryKind::Efi { volume, .. }) =
                &entry.kind
            else {
                return Err(format!("{} comes from no file Catnip can edit", entry.id));
            };
            let infos: Vec<_> = menu.storage.volumes.iter().map(|v| v.info.clone()).collect();
            let path = catnip_core::discover::find_volume(&infos, volume, |h| {
                menu.storage.resolve(h, file).is_some_and(|p| p.is_file())
            })
            .and_then(|h| menu.storage.resolve(h, file))
            .ok_or_else(|| format!("cannot find the entry file {file}"))?;
            let shown = path.display().to_string();
            let text = fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
            let new = set_bls_options(&text, line);
            let (parsed, _) = bls::parse(&new, &shown);
            if parsed.options.join(" ") != line {
                return Err(format!("could not edit {} safely", path.display()));
            }
            write_atomically(&path, &new)?;
            Ok(path.display().to_string())
        }
        Origin::Uki => Err(format!(
            "{} is a Unified Kernel Image: its command line is built into it. Rebuild it with this line, or keep the saved one",
            entry.id
        )),
        _ => Err(format!("{} comes from no file Catnip can edit", entry.id)),
    }
}

/// Writes through a temporary file and a rename, so a crash leaves the
/// old file or the new one, never half of either.
fn write_atomically(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("catnip-tmp");
    fs::write(&tmp, text).map_err(|e| format!("cannot write {}: {e}", tmp.display()))?;
    fs::rename(&tmp, path).map_err(|e| format!("cannot replace {}: {e}", path.display()))
}

/// A TOML basic string holding `text`.
fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `text` with `options` of the `[[entry]]` whose id is `id` set to
/// `line`: the existing `options` line replaced, or one added after `id`.
fn set_config_options(text: &str, id: &str, line: &str) -> Result<String, String> {
    let lines: Vec<&str> = text.lines().collect();
    let key = |l: &str| l.split_once('=').map(|(k, _)| k.trim().to_string());
    // The [[entry]] blocks: from their header to the next table header.
    let mut start = None;
    let mut block = None;
    for (i, l) in lines.iter().enumerate() {
        let t = l.trim();
        if t.starts_with('[') {
            if let Some(s) = start.take()
                && block.is_none()
                && is_entry(&lines[s..i], id)
            {
                block = Some((s, i));
            }
            if t == "[[entry]]" {
                start = Some(i);
            }
        }
    }
    if let Some(s) = start
        && block.is_none()
        && is_entry(&lines[s..], id)
    {
        block = Some((s, lines.len()));
    }
    let (from, to) = block.ok_or_else(|| format!("no [[entry]] with id \"{id}\" in catnip.toml"))?;
    let new_line = format!("options = {}", toml_string(line));
    let mut out: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    match (from..to).find(|&i| key(lines[i]).as_deref() == Some("options")) {
        Some(i) => {
            let indent: String = lines[i].chars().take_while(|c| c.is_whitespace()).collect();
            out[i] = format!("{indent}{new_line}");
        }
        None => {
            let after = (from..to).find(|&i| key(lines[i]).as_deref() == Some("id")).unwrap_or(from);
            out.insert(after + 1, new_line);
        }
    }
    let mut text = out.join("\n");
    text.push('\n');
    Ok(text)
}

fn is_entry(block: &[&str], id: &str) -> bool {
    block.iter().any(|l| {
        l.split_once('=').is_some_and(|(k, v)| {
            k.trim() == "id" && v.split('#').next().is_some_and(|v| v.trim().trim_matches('"') == id)
        })
    })
}

/// A BLS entry with its `options` lines replaced by one holding `line`,
/// where the first of them was (or at the end).
fn set_bls_options(text: &str, line: &str) -> String {
    let is_options = |l: &str| l.split_whitespace().next() == Some("options");
    let mut out = Vec::new();
    let mut done = false;
    for l in text.lines() {
        if is_options(l) {
            if !done {
                out.push(format!("options {line}"));
                done = true;
            }
        } else {
            out.push(l.to_string());
        }
    }
    if !done {
        out.push(format!("options {line}"));
    }
    let mut text = out.join("\n");
    text.push('\n');
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIG: &str = r#"# mine
[boot]
timeout = 5

[[entry]]
id = "arch"   # the main one
title = "Arch Linux"
kernel = "/vmlinuz-linux"
options = "root=/dev/sda2 rw"

[[entry]]
id = "arch-fallback"
parent = "arch"
title = "Fallback"
"#;

    #[test]
    fn config_options_replaced_or_added() {
        let new = set_config_options(CONFIG, "arch", "root=/dev/sda3 rw \"quoted\"").unwrap();
        assert!(new.contains("options = \"root=/dev/sda3 rw \\\"quoted\\\"\"\n"), "{new}");
        assert!(new.starts_with("# mine\n"));
        let loaded = config::load(&new);
        assert!(!loaded.safe_mode);
        assert_eq!(loaded.config.entries[0].entry.cmdline(), Some("root=/dev/sda3 rw \"quoted\""));

        let new = set_config_options(CONFIG, "arch-fallback", "quiet").unwrap();
        let loaded = config::load(&new);
        assert_eq!(loaded.config.entries[1].entry.cmdline(), Some("quiet"));
        assert_eq!(loaded.config.entries[0].entry.cmdline(), Some("root=/dev/sda2 rw"));
        assert!(set_config_options(CONFIG, "nope", "x").is_err());
    }

    #[test]
    fn bls_options_become_one_line() {
        let text = "title Arch\nlinux /vmlinuz\noptions root=/dev/sda2\noptions rw\ninitrd /i\n";
        assert_eq!(
            set_bls_options(text, "root=/dev/sda3 rw"),
            "title Arch\nlinux /vmlinuz\noptions root=/dev/sda3 rw\ninitrd /i\n"
        );
        assert_eq!(set_bls_options("linux /k", "x"), "linux /k\noptions x\n");
    }

    #[test]
    fn arguments() {
        let parse =
            |args: &[&str]| Options::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).map(|o| o.command);
        assert_eq!(parse(&[]), Ok(Command::List));
        assert_eq!(parse(&["clear"]), Ok(Command::Clear(None)));
        assert_eq!(parse(&["clear", "arch"]), Ok(Command::Clear(Some("arch".into()))));
        assert_eq!(parse(&["promote", "arch", "--esp", "/boot"]), Ok(Command::Promote("arch".into())));
        assert!(parse(&["promote"]).is_err());
    }
}
