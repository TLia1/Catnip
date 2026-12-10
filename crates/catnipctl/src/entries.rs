//! `catnipctl entries`: the menu as the next boot will show it, and the
//! Boot Loader Interface variables that choose its default
//! (`LoaderEntryDefault`, `LoaderEntryOneShot`), as `bootctl set-default`
//! and `bootctl set-oneshot` set them.

use catnip_core::bli;

use crate::boot_menu::{self, BootMenu, Where};
use crate::check;
use crate::efivars::Efivars;

pub const USAGE: &str = "\
usage: catnipctl entries [list] [--esp DIR] [--xbootldr DIR]
       catnipctl entries set-default ID | --clear
       catnipctl entries oneshot ID | --clear

  list         the menu as Catnip will show it, `*` on the default, and
               where that default comes from
  set-default  make ID the default entry from now on (LoaderEntryDefault,
               which the `d` key in the menu also sets); --clear goes back
               to boot.default in catnip.toml
  oneshot      boot ID on the next boot only (LoaderEntryOneShot)

IDs are as `list` shows them; a BLS entry's file name (arch.conf) works too.
";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    List,
    SetDefault(Option<String>),
    OneShot(Option<String>),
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
        let mut clear = false;
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if at.take(arg, &mut args)? {
                continue;
            }
            match arg.as_str() {
                "--clear" => clear = true,
                a if a.starts_with('-') => return Err(format!("unknown argument `{a}`")),
                _ => words.push(arg.clone()),
            }
        }
        let id = |words: &[String]| -> Result<Option<String>, String> {
            match (words, clear) {
                ([id], false) => Ok(Some(id.clone())),
                ([], true) => Ok(None),
                _ => Err("give one entry id, or --clear".into()),
            }
        };
        let command = match words.first().map(String::as_str) {
            None | Some("list") if words.len() <= 1 && !clear => Command::List,
            Some("set-default") => Command::SetDefault(id(&words[1..])?),
            Some("oneshot") => Command::OneShot(id(&words[1..])?),
            Some(other) => return Err(format!("unknown command `{other}`")),
            None => return Err("--clear goes with set-default or oneshot".into()),
        };
        Ok(Self { command, at })
    }
}

pub fn run(options: &Options) -> Result<(), String> {
    let vars = Efivars::system();
    let menu = BootMenu::load(&options.at, &vars)?;
    let (name, id) = match &options.command {
        Command::List => {
            print!("{}", check::menu(&menu.entries, menu.default));
            if let Some(entry) = menu.default.map(|i| &menu.entries[i]) {
                println!("\nDefault: {} ({})", entry.id, boot_menu::source_name(menu.source));
            }
            if !vars.available() {
                println!("(no EFI variables here: the default is catnip.toml's alone)");
            }
            return Ok(());
        }
        Command::SetDefault(id) => (bli::LOADER_ENTRY_DEFAULT, id),
        Command::OneShot(id) => (bli::LOADER_ENTRY_ONESHOT, id),
    };
    if !vars.available() {
        return Err(format!("{} does not exist: this system did not boot through UEFI", vars.dir().display()));
    }
    match id {
        None => {
            if vars.delete(name, bli::LOADER_GUID)? {
                println!("Cleared {name}.");
            } else {
                println!("{name} was not set.");
            }
        }
        Some(id) => {
            let entry = menu.find(id).ok_or_else(|| {
                let ids: Vec<&str> = menu.entries.iter().map(|e| e.id.as_str()).collect();
                format!("no entry `{id}`; there are: {}", ids.join(", "))
            })?;
            if name == bli::LOADER_ENTRY_DEFAULT && entry.is_tool() {
                return Err(format!("{} is a tool, which cannot be the default; `oneshot` can boot it once", entry.id));
            }
            vars.set(name, bli::LOADER_GUID, &bli::encode_str(entry.id.as_str()))?;
            println!("{name}: {} ({})", entry.id, entry.title);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Result<Command, String> {
        Options::parse(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>()).map(|o| o.command)
    }

    #[test]
    fn arguments() {
        assert_eq!(parse(&[]), Ok(Command::List));
        assert_eq!(parse(&["list", "--esp", "/boot"]), Ok(Command::List));
        assert_eq!(parse(&["set-default", "arch"]), Ok(Command::SetDefault(Some("arch".into()))));
        assert_eq!(parse(&["set-default", "--clear"]), Ok(Command::SetDefault(None)));
        assert_eq!(parse(&["oneshot", "arch.conf"]), Ok(Command::OneShot(Some("arch.conf".into()))));
        assert!(parse(&["oneshot"]).is_err());
        assert!(parse(&["oneshot", "a", "b"]).is_err());
        assert!(parse(&["--clear"]).is_err());
        assert!(parse(&["frobnicate"]).is_err());
    }
}
