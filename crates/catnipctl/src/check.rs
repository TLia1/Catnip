//! `catnipctl check`: reads `catnip.toml`, the boot entries and the theme
//! with the bootloader's own parsers, discovery and theme loader, and
//! prints every problem with its file, line and column, then the menu as
//! Catnip will show it.

use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use catnip_core::config::{self, Loaded, Scale};
use catnip_core::diag::{Problem, Severity};
use catnip_core::discover::{self, Context, Role};
use catnip_core::entry::{EfiPath, Entry, EntryKind, VolumeRef};
use catnip_ui::Files as _;

use crate::volumes::{self, HostStorage};

pub const USAGE: &str = "\
usage: catnipctl check [--esp DIR] [--xbootldr DIR] [--config FILE]

Checks catnip.toml, the boot entries and the theme with the bootloader's own
parsers, prints each problem as FILE:LINE:COLUMN: SEVERITY: MESSAGE, then the
menu as Catnip will show it. Exits with 1 if there are errors.

  --esp DIR       the ESP's mount point (default: found among /efi, /boot,
                  /boot/efi)
  --xbootldr DIR  the Extended Boot Loader partition's mount point
  --config FILE   check this file instead of the ESP's catnip.toml
";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub esp: Option<PathBuf>,
    pub xbootldr: Option<PathBuf>,
    pub config: Option<PathBuf>,
}

impl Options {
    pub fn parse(args: &[String]) -> Result<Self, String> {
        let mut options = Self::default();
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) if name.starts_with("--") => (name, Some(value.to_string())),
                _ => (arg.as_str(), None),
            };
            let slot = match name {
                "--esp" => &mut options.esp,
                "--xbootldr" => &mut options.xbootldr,
                "--config" => &mut options.config,
                _ => return Err(format!("unknown argument `{arg}`")),
            };
            let value = inline.or_else(|| args.next().cloned()).ok_or_else(|| format!("{name} needs a value"))?;
            *slot = Some(value.into());
        }
        Ok(options)
    }
}

/// Runs the check, writing the report to `out`. Returns whether it passed.
pub fn run(options: &Options, out: &mut impl Write) -> io::Result<bool> {
    for (name, dir) in [("--esp", &options.esp), ("--xbootldr", &options.xbootldr)] {
        if let Some(dir) = dir
            && !dir.is_dir()
        {
            writeln!(out, "catnipctl: {name} {}: not a directory", dir.display())?;
            return Ok(false);
        }
    }
    let vars = crate::efivars::Efivars::system();
    run_on(options, volumes::find(options.esp.as_deref(), options.xbootldr.as_deref()), &vars, out)
}

/// [`run`] on the volumes given.
fn run_on(
    options: &Options,
    volumes: Vec<volumes::HostVolume>,
    vars: &crate::efivars::Efivars,
    out: &mut impl Write,
) -> io::Result<bool> {
    let storage = HostStorage { volumes };
    let esp = storage.volumes.iter().find(|v| v.info.role == Role::Esp);
    let xbootldr = storage.volumes.iter().find(|v| v.info.role == Role::Xbootldr);
    for (name, volume) in [("ESP", esp), ("XBOOTLDR", xbootldr)] {
        let Some(volume) = volume else { continue };
        writeln!(out, "{name}: {}", volume.root.display())?;
        // ESPs are often mounted readable by root only.
        if let Err(e) = fs::read_dir(&volume.root) {
            let hint = if e.kind() == io::ErrorKind::PermissionDenied { " (run as root)" } else { "" };
            writeln!(out, "catnipctl: cannot read {}: {e}{hint}", volume.root.display())?;
            return Ok(false);
        }
    }

    let config_path = options.config.clone().or_else(|| {
        let esp = esp?.info.handle;
        storage.resolve(esp, &EfiPath::from_bls(config::PATH))
    });
    let Loaded { config, mut problems, safe_mode } = match &config_path {
        Some(path) => match read_config(path) {
            Ok(text) => {
                writeln!(out, "Configuration: {}", path.display())?;
                config::load(&text)
            }
            Err(e) => {
                writeln!(out, "catnipctl: cannot read {}: {e}", path.display())?;
                return Ok(false);
            }
        },
        None => {
            match esp {
                Some(esp) => writeln!(out, "No {}{}: the built-in defaults apply.", esp.root.display(), config::PATH)?,
                None => writeln!(out, "No ESP found: pass --esp DIR, or --config FILE to check only a file.")?,
            }
            config::load("")
        }
    };

    let mut entries = Vec::new();
    let mut default = None;
    if esp.is_some() {
        let context = Context { config: &config, firmware_setup: firmware_setup_supported(), own_path: None };
        let found = discover::discover(&storage, &context);
        problems.extend(found.problems);
        entries = found.entries;
        // What the EFI variables change, as at boot: saved command lines,
        // and the default chosen from them.
        if let Ok(overrides) = crate::boot_menu::load_overrides(vars) {
            overrides.apply(&mut entries);
        }
        let entry_vars = catnip_core::bli::EntryVars {
            oneshot: vars.loader_str(catnip_core::bli::LOADER_ENTRY_ONESHOT),
            default: vars.loader_str(catnip_core::bli::LOADER_ENTRY_DEFAULT),
            last_booted: vars.loader_str(catnip_core::bli::LOADER_ENTRY_LAST_BOOTED),
        };
        let (chosen, _) = catnip_core::bli::choose_default(&entries, &config.boot.default, &entry_vars);
        if let Some(warning) = chosen.warning {
            problems.push(Problem::warning(config::FILE, config.boot.default_pos, warning));
        }
        default = chosen.index;
    }

    // The theme, and the fonts and images it names decoded, as the
    // graphical menu would. Without an ESP only a built-in theme can be.
    let theme = config.display.theme.as_deref();
    if esp.is_some() || theme.is_none_or(|t| catnip_ui::Theme::builtin(t).is_some()) {
        let files = EspFiles { storage: &storage, esp: esp.map(|v| v.info.handle) };
        let loaded = catnip_ui::theme::load(theme, config.theme_overrides.as_ref(), &files);
        let toml = format!("{}/theme.toml", catnip_ui::theme::load::folder(&loaded.theme.id));
        let source = if !matches!(files.read(&toml, usize::MAX), Err(catnip_ui::FileError::NotFound)) {
            "on the ESP"
        } else {
            "built in"
        };
        writeln!(out, "Theme: {} (\"{}\", {source})", loaded.theme.id, loaded.theme.name)?;
        if loaded.fallback {
            writeln!(out, "  it cannot be used: the menu would be drawn in the built-in default theme")?;
        }
        problems.extend(loaded.problems);
        match catnip_ui::Gui::new(1280, 800, &loaded.theme, Scale::Factor(1.0), &files, &entries) {
            Ok(mut gui) => problems.extend(gui.take_problems()),
            Err(e) => {
                problems.push(Problem::error(&loaded.theme.id, None, format!("the graphical menu cannot start: {e}")))
            }
        }
    } else {
        writeln!(out, "Theme: {} (not checked without an ESP)", theme.unwrap_or_default())?;
    }

    let real_file = |file: &str| -> String {
        if file == config::FILE
            && let Some(path) = &config_path
        {
            return path.display().to_string();
        }
        let on = |volume: Option<&volumes::HostVolume>, rest: &str| {
            volume.map(|v| format!("{}{rest}", v.root.display())).unwrap_or_else(|| file.to_string())
        };
        match file.strip_prefix("XBOOTLDR:") {
            Some(rest) => on(xbootldr, rest),
            // A theme's own file: themes/<name>/theme.toml.
            None if file.starts_with("themes/") => on(esp, &format!("/EFI/catnip/{file}")),
            None if file.starts_with('/') => on(esp, file),
            None => file.to_string(),
        }
    };
    if !problems.is_empty() {
        writeln!(out)?;
    }
    if safe_mode {
        writeln!(out, "At boot, Catnip would start in safe mode: built-in defaults, no manual entries.")?;
    }
    for problem in &problems {
        writeln!(out, "{}", format_problem(problem, &real_file(&problem.file)))?;
    }
    if esp.is_some() {
        writeln!(out, "\nMenu:")?;
        write!(out, "{}", menu(&entries, default))?;
    }
    let errors = problems.iter().filter(|p| p.severity == Severity::Error).count();
    let warnings = problems.len() - errors;
    writeln!(out, "\n{}", summary(errors, warnings))?;
    Ok(errors == 0)
}

/// The ESP for the theme loader.
pub(crate) struct EspFiles<'a> {
    pub storage: &'a HostStorage,
    pub esp: Option<usize>,
}

impl catnip_ui::Files for EspFiles<'_> {
    fn read(&self, path: &str, max: usize) -> Result<Vec<u8>, catnip_ui::FileError> {
        use catnip_ui::FileError;
        let esp = self.esp.ok_or(FileError::NotFound)?;
        let real = self.storage.resolve(esp, &EfiPath::from_bls(path)).ok_or(FileError::NotFound)?;
        let meta = fs::metadata(&real).map_err(|e| FileError::Other(e.to_string()))?;
        if !meta.is_file() {
            return Err(FileError::NotFound);
        }
        if meta.len() > max as u64 {
            return Err(FileError::TooLarge);
        }
        fs::read(&real).map_err(|e| FileError::Other(e.to_string()))
    }
}

fn read_config(path: &Path) -> Result<String, String> {
    let size = fs::metadata(path).map_err(|e| e.to_string())?.len();
    if size > config::MAX_SIZE as u64 {
        return Err(format!("{size} bytes is over the {}-byte limit", config::MAX_SIZE));
    }
    let bytes = fs::read(path).map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// `FILE:LINE:COLUMN: SEVERITY: MESSAGE`, as compilers print them.
pub fn format_problem(problem: &Problem, file: &str) -> String {
    let severity = match problem.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    };
    match problem.pos {
        Some(pos) => format!("{file}:{pos}: {severity}: {}", problem.message),
        None => format!("{file}: {severity}: {}", problem.message),
    }
}

fn summary(errors: usize, warnings: usize) -> String {
    let plural = |n: usize, word: &str| format!("{n} {word}{}", if n == 1 { "" } else { "s" });
    match (errors, warnings) {
        (0, 0) => "No problems found.".into(),
        _ => format!("{}, {}.", plural(errors, "error"), plural(warnings, "warning")),
    }
}

/// The entries in menu order: `*` marks the default, sub-entries are
/// indented, and each line ends with what it boots.
pub fn menu(entries: &[Entry], default: Option<usize>) -> String {
    let id = |e: &Entry| if e.parent.is_some() { format!("  {}", e.id) } else { e.id.to_string() };
    let title = |e: &Entry| match &e.subtitle {
        Some(subtitle) => format!("{} ({subtitle})", e.title),
        None => e.title.clone(),
    };
    let id_width = entries.iter().map(|e| id(e).chars().count()).max().unwrap_or(0);
    let title_width = entries.iter().map(|e| title(e).chars().count()).max().unwrap_or(0);
    let mut out = String::new();
    for (index, entry) in entries.iter().enumerate() {
        let mark = if Some(index) == default { '*' } else { ' ' };
        let target = target(entry);
        let bad = if entry.is_bad() { "  [no tries left]" } else { "" };
        let bad = if entry.original_cmdline.is_some() { format!("{bad}  [edited]") } else { bad.to_string() };
        let snapshots = match entry.snapshots.len() {
            0 => String::new(),
            n => {
                let cannot = entry.snapshots.iter().filter(|s| !s.bootable()).count();
                let cannot = if cannot > 0 { format!(", {cannot} cannot boot") } else { String::new() };
                format!("  [{n} snapshot{}{cannot}]", if n == 1 { "" } else { "s" })
            }
        };
        let line = format!("{mark} {:id_width$}  {:title_width$}  {target}{bad}{snapshots}", id(entry), title(entry));
        let _ = writeln!(out, "{}", line.trim_end());
    }
    if entries.is_empty() {
        out.push_str("  (no entries)\n");
    }
    out
}

fn target(entry: &Entry) -> String {
    let on = |volume: &VolumeRef| match volume {
        VolumeRef::Esp | VolumeRef::Auto => String::new(),
        other => format!(" on {other}"),
    };
    match &entry.kind {
        EntryKind::Linux { volume, kernel, .. } => format!("{kernel}{}", on(volume)),
        EntryKind::Uki { volume, path, .. } | EntryKind::Efi { volume, path, .. } => format!("{path}{}", on(volume)),
        EntryKind::FirmwareSetup | EntryKind::Reboot | EntryKind::Shutdown => String::new(),
    }
}

/// Whether the firmware offers to reboot into its setup screen, as Catnip
/// checks at boot; true when efivarfs cannot tell.
fn firmware_setup_supported() -> bool {
    const VAR: &str = "/sys/firmware/efi/efivars/OsIndicationsSupported-8be4df61-93ca-11d2-aa0d-00e098032b8c";
    match fs::read(VAR) {
        // Four bytes of attributes, then the value.
        Ok(data) => data.get(4..12).and_then(|b| b.try_into().ok()).is_some_and(|b| u64::from_le_bytes(b) & 1 != 0),
        Err(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catnip_core::diag::Pos;
    use catnip_core::discover::VolumeInfo;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn arguments() {
        assert_eq!(
            Options::parse(&args(&["--esp", "/efi", "--config=/tmp/c.toml"])),
            Ok(Options { esp: Some("/efi".into()), xbootldr: None, config: Some("/tmp/c.toml".into()) })
        );
        assert!(Options::parse(&args(&["--esp"])).unwrap_err().contains("needs a value"));
        assert!(Options::parse(&args(&["--bogus"])).unwrap_err().contains("unknown argument"));
    }

    #[test]
    fn problems_print_like_compiler_diagnostics() {
        let p = Problem::error("catnip.toml", Some(Pos::new(3, 9)), "expected a value");
        assert_eq!(
            format_problem(&p, "/efi/EFI/catnip/catnip.toml"),
            "/efi/EFI/catnip/catnip.toml:3:9: error: expected a value"
        );
        let p = Problem::warning("/loader/entries/a.conf", None, "has no `linux` or `efi` line; skipped");
        assert_eq!(
            format_problem(&p, "/efi/loader/entries/a.conf"),
            "/efi/loader/entries/a.conf: warning: has no `linux` or `efi` line; skipped"
        );
        assert_eq!(summary(0, 0), "No problems found.");
        assert_eq!(summary(1, 2), "1 error, 2 warnings.");
    }

    /// A throwaway ESP under the system's temporary directory.
    struct TempEsp(PathBuf);

    impl TempEsp {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let root = std::env::temp_dir().join(format!("catnipctl-test-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for (path, text) in files {
                let path = root.join(path);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            Self(root)
        }
    }

    impl Drop for TempEsp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn check(esp: &TempEsp) -> (bool, String) {
        let mut out = Vec::new();
        let options = Options { esp: Some(esp.0.clone()), ..Options::default() };
        // Only this ESP, not whatever the machine running the test has mounted.
        let info = VolumeInfo { handle: 0, role: Role::Esp, partuuid: None, label: None };
        let volumes = vec![volumes::HostVolume { info, root: esp.0.clone() }];
        let vars = crate::efivars::Efivars::at(std::path::Path::new("/nonexistent/efivars"));
        let ok = run_on(&options, volumes, &vars, &mut out).unwrap();
        (ok, String::from_utf8(out).unwrap())
    }

    #[test]
    fn checks_an_esp() {
        let esp = TempEsp::new(
            "ok",
            &[
                (
                    "EFI/Catnip/catnip.toml",
                    "[boot]\ntimout = 3\ndefault = \"arch\"\n[[entry]]\nid = \"arch\"\ntitle = \"Arch\"\nkernel = \"/vmlinuz-linux\"\n",
                ),
                ("vmlinuz-linux", "k"),
                ("loader/entries/fedora.conf", "title Fedora\nversion 41\nlinux /vmlinuz-fedora\n"),
                ("loader/entries/broken.conf", "title Broken\n"),
            ],
        );
        let (ok, out) = check(&esp);
        let root = esp.0.display();
        assert!(ok, "{out}");
        assert!(
            out.contains(&format!("{root}/EFI/Catnip/catnip.toml:2:1: warning: unknown key `boot.timout`")),
            "{out}"
        );
        assert!(out.contains(&format!("{root}/loader/entries/broken.conf: warning: has no `linux`")), "{out}");
        assert!(out.contains("* arch      Arch "), "{out}");
        assert!(out.contains("  fedora    Fedora (41)     \\vmlinuz-fedora"), "{out}");
        assert!(out.contains("0 errors, 2 warnings."), "{out}");
    }

    #[test]
    fn errors_fail_the_check() {
        let esp = TempEsp::new("bad", &[("EFI/catnip/catnip.toml", "[boot]\ntimeout = \n")]);
        let (ok, out) = check(&esp);
        assert!(!ok, "{out}");
        assert!(out.contains("safe mode"), "{out}");
        assert!(out.contains(&format!("{}/EFI/catnip/catnip.toml:2:11: error:", esp.0.display())), "{out}");
    }

    #[test]
    fn checks_the_theme() {
        let esp = TempEsp::new(
            "theme",
            &[
                ("EFI/catnip/catnip.toml", "[display]\ntheme = \"mine\"\n"),
                (
                    "EFI/catnip/themes/mine/theme.toml",
                    "[theme]\nname = \"Mine\"\nextends = \"default-grid\"\n[palette]\naccent = \"$acent\"\n\
                     [background]\nimage = \"missing.png\"\n",
                ),
            ],
        );
        let (ok, out) = check(&esp);
        let root = esp.0.display();
        assert!(!ok, "{out}");
        assert!(out.contains("Theme: mine (\"Mine\", on the ESP)"), "{out}");
        assert!(
            out.contains(&format!(
                "{root}/EFI/catnip/themes/mine/theme.toml:5:10: error: palette.accent: no colour `acent`"
            )),
            "{out}"
        );
        assert!(
            out.contains(&format!(
                "{root}/EFI/catnip/themes/mine/missing.png: warning: cannot be used as the background"
            )),
            "{out}"
        );

        let esp = TempEsp::new("builtin-theme", &[("EFI/catnip/catnip.toml", "[display]\ntheme = \"default-grid\"\n")]);
        let (ok, out) = check(&esp);
        assert!(ok, "{out}");
        assert!(out.contains("Theme: default-grid (\"Default grid\", built in)"), "{out}");
    }

    #[test]
    fn reports_snapshots() {
        let manifest = "version = 1\n[[group]]\nid = \"root\"\nattach = \"arch\"\n\
                        [[snapshot]]\ngroup = \"root\"\nnumber = 2\nkernel = \"/EFI/catnip/store/k\"\noptions = \"\"\n\
                        [[snapshot]]\ngroup = \"root\"\nnumber = 1\nkernl = \"x\"\noptions = \"\"\n";
        let esp = TempEsp::new(
            "snapshots",
            &[
                ("EFI/catnip/catnip.toml", "[[entry]]\nid = \"arch\"\ntitle = \"Arch\"\nkernel = \"/vmlinuz-linux\"\n"),
                ("vmlinuz-linux", "k"),
                ("EFI/catnip/store/k", "k"),
                ("EFI/catnip/snapshots.toml", manifest),
            ],
        );
        let (ok, out) = check(&esp);
        let root = esp.0.display();
        assert!(ok, "{out}");
        assert!(
            out.contains(&format!(
                "{root}/EFI/catnip/snapshots.toml:13:1: warning: unknown key `snapshot.kernl`; did you mean `kernel`?"
            )),
            "{out}"
        );
        assert!(out.contains("\\vmlinuz-linux  [2 snapshots, 1 cannot boot]"), "{out}");
    }

    #[test]
    fn no_config_means_defaults() {
        let esp = TempEsp::new("empty", &[("EFI/Microsoft/Boot/bootmgfw.efi", "w")]);
        let (ok, out) = check(&esp);
        assert!(ok, "{out}");
        assert!(out.contains("the built-in defaults apply"), "{out}");
        assert!(out.contains("* auto-windows  Windows Boot Manager  \\EFI\\Microsoft\\Boot\\bootmgfw.efi"), "{out}");
        assert!(out.contains("No problems found."), "{out}");
    }
}
