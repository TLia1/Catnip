//! The menu as Catnip will show it on the next boot: `catnip.toml`, the
//! entries discovery finds, the saved command lines put in place, and the
//! default chosen from the EFI variables as the bootloader chooses it. For
//! `status`, `entries` and `overrides`.

use std::fs;
use std::path::PathBuf;

use catnip_core::bli::{self, EntryVars, Source};
use catnip_core::config;
use catnip_core::diag::Problem;
use catnip_core::discover::{self, Context, Role};
use catnip_core::entry::{EfiPath, Entry};
use catnip_core::overrides::{self, Overrides};

use crate::efivars::Efivars;
use crate::volumes::{self, HostStorage};

/// Where to look, from `--esp` and `--xbootldr`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Where {
    pub esp: Option<PathBuf>,
    pub xbootldr: Option<PathBuf>,
}

impl Where {
    /// Takes `--esp DIR` or `--xbootldr DIR` (also `--esp=DIR`) off `args`.
    /// Returns whether `arg` was one.
    pub fn take(&mut self, arg: &str, args: &mut std::slice::Iter<'_, String>) -> Result<bool, String> {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
            _ => (arg, None),
        };
        let slot = match name {
            "--esp" => &mut self.esp,
            "--xbootldr" => &mut self.xbootldr,
            _ => return Ok(false),
        };
        let value = inline.or_else(|| args.next().cloned()).ok_or_else(|| format!("{name} needs a value"))?;
        *slot = Some(value.into());
        Ok(true)
    }
}

#[allow(missing_debug_implementations)]
pub struct BootMenu {
    pub storage: HostStorage,
    pub esp_root: PathBuf,
    pub config_path: Option<PathBuf>,
    pub entries: Vec<Entry>,
    pub default: Option<usize>,
    pub source: Source,
    pub problems: Vec<Problem>,
    /// The saved command lines, as the variable holds them (before pruning).
    pub overrides: Overrides,
}

impl BootMenu {
    pub fn load(at: &Where, vars: &Efivars) -> Result<Self, String> {
        let storage = HostStorage { volumes: volumes::find(at.esp.as_deref(), at.xbootldr.as_deref()) };
        let esp = storage
            .volumes
            .iter()
            .find(|v| v.info.role == Role::Esp)
            .ok_or("no ESP found among /efi, /boot and /boot/efi; pass --esp DIR")?;
        let esp_root = esp.root.clone();
        fs::read_dir(&esp_root).map_err(|e| format!("cannot read {}: {e} (run as root)", esp_root.display()))?;
        let config_path = storage.resolve(esp.info.handle, &EfiPath::from_bls(config::PATH));
        let text = match &config_path {
            Some(path) => fs::read_to_string(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?,
            None => String::new(),
        };
        let config::Loaded { config, mut problems, .. } = config::load(&text);
        let context = Context { config: &config, firmware_setup: true, own_path: None };
        let found = discover::discover(&storage, &context);
        problems.extend(found.problems);
        let mut entries = found.entries;

        let overrides = load_overrides(vars)?;
        overrides.apply(&mut entries);
        let entry_vars = EntryVars {
            oneshot: vars.loader_str(bli::LOADER_ENTRY_ONESHOT),
            default: vars.loader_str(bli::LOADER_ENTRY_DEFAULT),
            last_booted: vars.loader_str(bli::LOADER_ENTRY_LAST_BOOTED),
        };
        let (chosen, source) = bli::choose_default(&entries, &config.boot.default, &entry_vars);
        if let Some(warning) = chosen.warning {
            problems.push(Problem::warning(config::FILE, config.boot.default_pos, warning));
        }
        Ok(Self { storage, esp_root, config_path, entries, default: chosen.index, source, problems, overrides })
    }

    pub fn find(&self, id: &str) -> Option<&Entry> {
        bli::find(&self.entries, id).map(|i| &self.entries[i])
    }
}

/// The saved command lines.
pub fn load_overrides(vars: &Efivars) -> Result<Overrides, String> {
    Ok(vars.get(overrides::VAR, bli::CATNIP_GUID)?.map(|d| Overrides::parse(&d)).unwrap_or_default())
}

/// Stores the saved command lines, deleting the variable when none are left.
pub fn store_overrides(vars: &Efivars, overrides: &Overrides) -> Result<(), String> {
    let data = overrides.to_bytes();
    if data.is_empty() {
        vars.delete(overrides::VAR, bli::CATNIP_GUID)?;
    } else {
        vars.set(overrides::VAR, bli::CATNIP_GUID, &data)?;
    }
    Ok(())
}

/// Where the default came from, in words.
pub fn source_name(source: Source) -> &'static str {
    match source {
        Source::OneShot => "LoaderEntryOneShot, for the next boot only",
        Source::EfiDefault => "LoaderEntryDefault",
        Source::Config => "boot.default in catnip.toml",
    }
}
