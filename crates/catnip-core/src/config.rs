//! `catnip.toml`: behaviour, display and manual entries (DESIGN.md,
//! Configuration system).
//!
//! The second pass over the [`toml`](crate::toml) tree: tree to typed
//! settings with defaults. It never stops at the first problem: an unknown
//! key is a warning, a key with the wrong type or value is an error for that
//! key only (it keeps its default), and the rest of the file still applies.
//! Only a syntax error rejects the file, and Catnip then runs in safe mode.
//!
//! Every documented key is read and checked here, including those whose
//! feature arrives in a later milestone (themes, the editor, snapshots), so
//! that a file written from DESIGN.md gives no spurious warnings.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::diag::{Pos, Problem};
use crate::entry::{EfiPath, Entry, EntryKind, Origin, VolumeRef};
use crate::key::{Action, Bindings, Key};
use crate::text;
use crate::toml::{self, Kind, Table, Value};

/// Where the file lives on the ESP.
pub const PATH: &str = "/EFI/catnip/catnip.toml";
/// The name problems are reported under.
pub const FILE: &str = "catnip.toml";
/// Larger files are refused before reading: a real one is a few KiB.
pub const MAX_SIZE: usize = 256 * 1024;
/// The format version this Catnip writes and understands.
pub const VERSION: i64 = 1;

/// The configuration and what was wrong with the file.
#[derive(Debug, Clone, PartialEq)]
pub struct Loaded {
    pub config: Config,
    pub problems: Vec<Problem>,
    /// The file did not parse: built-in defaults are in use (except the
    /// `[debug]` settings read before the error) and no manual entries.
    pub safe_mode: bool,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Config {
    pub version: i64,
    pub boot: Boot,
    pub display: Display,
    /// Merged over the theme's own values (M5).
    pub theme_overrides: Option<Table>,
    pub editor: Editor,
    pub discovery: Discovery,
    pub keys: Bindings,
    pub input: Input,
    pub debug: Debug,
    pub secure_boot: SecureBoot,
    /// The `[[entry]]` tables, resolved: parents inherited, sub-entries right
    /// after their parent.
    pub entries: Vec<ManualEntry>,
}

/// An `[[entry]]`, resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManualEntry {
    pub entry: Entry,
    /// Where its `[[entry]]` header is, for later problems such as a missing file.
    pub pos: Pos,
    /// Snapshot group attached to this entry (M6).
    pub snapshots: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    pub timeout: Timeout,
    pub default: DefaultEntry,
    /// Where `boot.default` was set, to point at it if it matches nothing.
    pub default_pos: Option<Pos>,
    pub menu: MenuMode,
    /// With a hidden menu, how long a key press may still open it.
    pub hidden_grace_ms: u32,
    /// Automatic Boot Assessment renames (M7).
    pub counting: bool,
}

impl Default for Boot {
    fn default() -> Self {
        Self {
            timeout: Timeout::Secs(5),
            default: DefaultEntry::First,
            default_pos: None,
            menu: MenuMode::Visible,
            hidden_grace_ms: 300,
            counting: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Timeout {
    /// `-1`: wait until a key is pressed.
    Forever,
    /// Seconds; 0 boots the default at once (still opening the menu on a
    /// key press during `hidden_grace_ms`).
    Secs(u32),
}

impl Timeout {
    #[must_use]
    pub fn as_ms(self) -> Option<u64> {
        match self {
            Self::Forever => None,
            Self::Secs(secs) => Some(u64::from(secs) * 1000),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefaultEntry {
    /// `@first`: the first entry that is not a tool and has not run out of tries.
    First,
    /// `@saved`: the entry booted last (`LoaderEntryLastBooted`, M7).
    Saved,
    /// An entry id, or a glob over ids such as `arch-*`.
    Pattern(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MenuMode {
    Visible,
    /// Shown only when a key is pressed during `hidden_grace_ms`.
    Hidden,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Display {
    pub theme: Option<String>,
    pub resolution: Resolution,
    pub scale: Scale,
    pub animations: bool,
    /// What the last frame before the OS is (DESIGN.md, Handoff).
    pub handoff: crate::handoff::Mode,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Resolution {
    #[default]
    Native,
    Keep,
    Mode {
        width: u32,
        height: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Scale {
    #[default]
    Auto,
    Factor(f64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Editor {
    /// `None` when not set: the editor is then on without Secure Boot and
    /// off with it ([`crate::lockdown::editor_access`]).
    pub mode: Option<EditorMode>,
    /// The hash `mode = "password"` checks against, if it parsed.
    pub password: Option<crate::password::Hash>,
    pub presets: Vec<String>,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            mode: None,
            password: None,
            presets: ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]
                .map(String::from)
                .to_vec(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorMode {
    Enabled,
    Disabled,
    /// Ask for the password `editor.password` holds the hash of first.
    Password,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovery {
    pub bls: bool,
    pub uki: bool,
    pub windows: bool,
    pub efi_apps: bool,
    pub firmware_setup: bool,
    pub snapshots: bool,
    /// Globs on entry ids; matching entries are not shown.
    pub hide: Vec<String>,
}

impl Default for Discovery {
    fn default() -> Self {
        Self {
            bls: true,
            uki: true,
            windows: true,
            efi_apps: true,
            firmware_setup: true,
            snapshots: true,
            hide: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Input {
    /// Connect every driver at startup, for firmware whose "fast boot"
    /// leaves USB keyboards unconnected.
    pub connect_all: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Debug {
    /// Mirror the log to the serial port.
    pub serial: bool,
    /// Write the log to `/EFI/catnip/catnip.log` (not implemented yet).
    pub log_file: bool,
    /// Print `CATNIP:EVENT …` lines on serial for the QEMU tests.
    pub test_events: bool,
}

/// `[secure_boot]`: what Catnip boots while Secure Boot is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SecureBoot {
    pub policy: Policy,
}

/// `secure_boot.policy` (DESIGN.md, Policy under Secure Boot). Without
/// Secure Boot it changes nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Policy {
    /// Signed kernels with any initrd and command line; the editor as
    /// `editor.mode` says (off unless set).
    #[default]
    Relaxed,
    /// UKIs and signed EFI applications only; the editor is off.
    Strict,
}

impl core::fmt::Display for Policy {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::Relaxed => "relaxed",
            Self::Strict => "strict",
        })
    }
}

impl Config {
    /// Built-in defaults: what Catnip runs with when `catnip.toml` is missing.
    #[must_use]
    pub fn defaults() -> Self {
        Self { version: VERSION, ..Self::default() }
    }
}

/// Reads `catnip.toml`.
#[must_use]
pub fn load(text: &str) -> Loaded {
    let mut reader = Reader::default();
    match toml::parse(text) {
        Ok(root) => {
            let config = reader.config(&root);
            Loaded { config, problems: reader.problems, safe_mode: false }
        }
        Err(failure) => {
            // Safe mode: defaults, except `[debug]` when it came before the
            // error, so that the failure itself can still be diagnosed.
            let mut config = Config::defaults();
            if let Some(debug) = failure.partial.get("debug").filter(|v| matches!(v.kind, Kind::Table(_))) {
                let mut scratch = Reader::default();
                if let Kind::Table(table) = &debug.kind {
                    config.debug = scratch.debug(table);
                }
            }
            let problem = Problem::error(FILE, Some(failure.error.pos), failure.error.message);
            Loaded { config, problems: alloc::vec![problem], safe_mode: true }
        }
    }
}

const ROOT_KEYS: &[&str] = &[
    "version",
    "boot",
    "display",
    "theme_overrides",
    "editor",
    "discovery",
    "keys",
    "input",
    "debug",
    "secure_boot",
    "entry",
];
const ENTRY_KEYS: &[&str] = &[
    "id",
    "title",
    "icon",
    "volume",
    "kernel",
    "initrd",
    "options",
    "efi",
    "uki",
    "parent",
    "hotkey",
    "snapshots",
    "legacy_initrd",
];

#[derive(Default)]
struct Reader {
    problems: Vec<Problem>,
}

/// `prefix.key`, or `key` at the root.
fn path(prefix: &str, key: &str) -> String {
    if prefix.is_empty() { key.to_string() } else { format!("{prefix}.{key}") }
}

impl Reader {
    fn error(&mut self, pos: Pos, message: String) {
        self.problems.push(Problem::error(FILE, Some(pos), message));
    }

    fn warning(&mut self, pos: Pos, message: String) {
        self.problems.push(Problem::warning(FILE, Some(pos), message));
    }

    fn expected(&mut self, name: &str, what: &str, value: &Value) {
        self.error(value.pos, format!("{name}: expected {what}, found {}", value.kind.type_name()));
    }

    /// Warns about each key of `table` that is not in `known`.
    fn check_keys(&mut self, table: &Table, prefix: &str, known: &[&str]) {
        for item in &table.items {
            if known.contains(&item.key.as_str()) {
                continue;
            }
            let mut message = format!("unknown key `{}`", path(prefix, &item.key));
            if let Some(near) = text::closest(&item.key, known.iter().copied()) {
                message.push_str(&format!("; did you mean `{near}`?"));
            }
            self.warning(item.key_pos, message);
        }
    }

    fn table<'t>(&mut self, parent: &'t Table, prefix: &str, key: &str) -> Option<&'t Table> {
        let value = parent.get(key)?;
        match &value.kind {
            Kind::Table(table) => Some(table),
            _ => {
                self.expected(&path(prefix, key), "a table", value);
                None
            }
        }
    }

    fn bool(&mut self, table: &Table, prefix: &str, key: &str, out: &mut bool) {
        let Some(value) = table.get(key) else { return };
        match value.kind {
            Kind::Boolean(b) => *out = b,
            _ => self.expected(&path(prefix, key), "true or false", value),
        }
    }

    fn string<'t>(&mut self, table: &'t Table, prefix: &str, key: &str) -> Option<(&'t str, Pos)> {
        let value = table.get(key)?;
        match &value.kind {
            Kind::String(s) => Some((s, value.pos)),
            _ => {
                self.expected(&path(prefix, key), "a string", value);
                None
            }
        }
    }

    fn integer(&mut self, table: &Table, prefix: &str, key: &str) -> Option<(i64, Pos)> {
        let value = table.get(key)?;
        match value.kind {
            Kind::Integer(n) => Some((n, value.pos)),
            _ => {
                self.expected(&path(prefix, key), "an integer", value);
                None
            }
        }
    }

    /// A string, or an array of strings. A wrong element is reported and
    /// skipped; the others are kept.
    fn strings<'t>(&mut self, table: &'t Table, prefix: &str, key: &str) -> Option<Vec<(&'t str, Pos)>> {
        let value = table.get(key)?;
        let name = path(prefix, key);
        match &value.kind {
            Kind::String(s) => Some(alloc::vec![(s.as_str(), value.pos)]),
            Kind::Array(array) => {
                let mut out = Vec::with_capacity(array.items.len());
                for item in &array.items {
                    match &item.kind {
                        Kind::String(s) => out.push((s.as_str(), item.pos)),
                        _ => self.expected(&name, "a string", item),
                    }
                }
                Some(out)
            }
            _ => {
                self.expected(&name, "an array of strings", value);
                None
            }
        }
    }

    /// A string that must be one of `options`.
    fn choice<T: Copy>(&mut self, table: &Table, prefix: &str, key: &str, options: &[(&str, T)], out: &mut T) {
        if let Some(value) = self.chosen(table, prefix, key, options) {
            *out = value;
        }
    }

    /// As [`Self::choice`], returning the value; `None` if the key is not
    /// set or its value is not one of `options` (reported).
    fn chosen<T: Copy>(&mut self, table: &Table, prefix: &str, key: &str, options: &[(&str, T)]) -> Option<T> {
        let (text, pos) = self.string(table, prefix, key)?;
        match options.iter().find(|(name, _)| *name == text) {
            Some(&(_, value)) => Some(value),
            None => {
                let names: Vec<String> = options.iter().map(|(name, _)| format!("\"{name}\"")).collect();
                self.error(
                    pos,
                    format!("{}: expected one of {}, found \"{text}\"", path(prefix, key), names.join(", ")),
                );
                None
            }
        }
    }

    // --- Sections ---------------------------------------------------------

    fn config(&mut self, root: &Table) -> Config {
        self.check_keys(root, "", ROOT_KEYS);
        let mut config = Config::defaults();
        if let Some((version, pos)) = self.integer(root, "", "version") {
            if version > VERSION {
                self.warning(pos, format!("format version {version} is newer than this Catnip ({VERSION}); settings it does not know are ignored"));
            } else if version < VERSION {
                self.error(pos, format!("version: expected {VERSION}, found {version}"));
            } else {
                config.version = version;
            }
        }
        if let Some(t) = self.table(root, "", "boot") {
            config.boot = self.boot(t);
        }
        if let Some(t) = self.table(root, "", "display") {
            config.display = self.display(t);
        }
        if let Some(t) = self.table(root, "", "theme_overrides") {
            config.theme_overrides = Some(t.clone());
        }
        if let Some(t) = self.table(root, "", "editor") {
            config.editor = self.editor(t);
        }
        if let Some(t) = self.table(root, "", "discovery") {
            config.discovery = self.discovery(t);
        }
        if let Some(t) = self.table(root, "", "keys") {
            config.keys = self.keys(t);
        }
        if let Some(t) = self.table(root, "", "input") {
            self.check_keys(t, "input", &["connect_all"]);
            self.bool(t, "input", "connect_all", &mut config.input.connect_all);
        }
        if let Some(t) = self.table(root, "", "debug") {
            config.debug = self.debug(t);
        }
        if let Some(t) = self.table(root, "", "secure_boot") {
            self.check_keys(t, "secure_boot", &["policy"]);
            let options = [("relaxed", Policy::Relaxed), ("strict", Policy::Strict)];
            self.choice(t, "secure_boot", "policy", &options, &mut config.secure_boot.policy);
        }
        if let Some(value) = root.get("entry") {
            config.entries = self.entries(value, &config.keys);
        }
        config
    }

    fn boot(&mut self, t: &Table) -> Boot {
        const P: &str = "boot";
        self.check_keys(t, P, &["timeout", "default", "menu", "hidden_grace_ms", "counting"]);
        let mut boot = Boot::default();
        if let Some((secs, pos)) = self.integer(t, P, "timeout") {
            match secs {
                -1 => boot.timeout = Timeout::Forever,
                0.. if secs <= i64::from(u32::MAX / 1000) => boot.timeout = Timeout::Secs(secs as u32),
                _ => self.error(
                    pos,
                    format!("boot.timeout: expected -1 (wait forever), 0 or a number of seconds, found {secs}"),
                ),
            }
        }
        if let Some((text, pos)) = self.string(t, P, "default") {
            match text {
                "@first" => boot.default = DefaultEntry::First,
                "@saved" => boot.default = DefaultEntry::Saved,
                "" => {
                    self.error(pos, "boot.default: expected an entry id, \"@saved\" or \"@first\", found \"\"".into())
                }
                special if special.starts_with('@') => {
                    self.error(pos, format!("boot.default: \"{special}\" is not \"@saved\" or \"@first\""));
                }
                pattern => boot.default = DefaultEntry::Pattern(pattern.into()),
            }
            boot.default_pos = Some(pos);
        }
        self.choice(t, P, "menu", &[("visible", MenuMode::Visible), ("hidden", MenuMode::Hidden)], &mut boot.menu);
        if let Some((ms, pos)) = self.integer(t, P, "hidden_grace_ms") {
            match u32::try_from(ms) {
                Ok(ms @ 0..=10_000) => boot.hidden_grace_ms = ms,
                _ => self.error(pos, format!("boot.hidden_grace_ms: expected 0 to 10000 milliseconds, found {ms}")),
            }
        }
        self.bool(t, P, "counting", &mut boot.counting);
        boot
    }

    fn display(&mut self, t: &Table) -> Display {
        const P: &str = "display";
        self.check_keys(t, P, &["theme", "resolution", "scale", "animations", "handoff"]);
        let mut display = Display::default();
        if let Some((theme, pos)) = self.string(t, P, "theme") {
            if theme.is_empty() || theme.contains(['/', '\\']) {
                self.error(pos, format!("display.theme: expected a theme folder name, found \"{theme}\""));
            } else {
                display.theme = Some(theme.into());
            }
        }
        if let Some((text, pos)) = self.string(t, P, "resolution") {
            match text {
                "native" => display.resolution = Resolution::Native,
                "keep" => display.resolution = Resolution::Keep,
                mode => match parse_mode(mode) {
                    Some((width, height)) => display.resolution = Resolution::Mode { width, height },
                    None => self.error(
                        pos,
                        format!("display.resolution: expected \"native\", \"keep\" or a size like \"1920x1080\", found \"{mode}\""),
                    ),
                },
            }
        }
        if let Some(value) = t.get("scale") {
            let factor = match &value.kind {
                Kind::String(s) if s == "auto" => Some(None),
                Kind::Integer(n) => Some(Some(*n as f64)),
                Kind::Float(n) => Some(Some(*n)),
                _ => None,
            };
            match factor {
                Some(None) => display.scale = Scale::Auto,
                Some(Some(factor)) if (0.5..=8.0).contains(&factor) => display.scale = Scale::Factor(factor),
                _ => self.expected("display.scale", "\"auto\" or a number from 0.5 to 8", value),
            }
        }
        self.bool(t, P, "animations", &mut display.animations);
        self.choice(t, P, "handoff", crate::handoff::Mode::NAMES, &mut display.handoff);
        display
    }

    fn editor(&mut self, t: &Table) -> Editor {
        const P: &str = "editor";
        self.check_keys(t, P, &["mode", "password", "presets"]);
        let mut editor = Editor::default();
        let modes =
            [("enabled", EditorMode::Enabled), ("disabled", EditorMode::Disabled), ("password", EditorMode::Password)];
        editor.mode = self.chosen(t, P, "mode", &modes);
        let locked = editor.mode == Some(EditorMode::Password);
        let disabled = if locked { "; the editor stays disabled" } else { "" };
        if let Some((text, pos)) = self.string(t, P, "password") {
            match crate::password::Hash::parse(text) {
                Ok(hash) => editor.password = Some(hash),
                Err(e) => self.error(pos, format!("editor.password: {e}{disabled}")),
            }
            if !locked {
                self.warning(pos, "editor.password is only asked for with mode = \"password\"".into());
            }
        } else if locked && let Some(mode) = t.get("mode") {
            self.error(
                mode.pos,
                "editor.mode = \"password\" needs editor.password, a hash from `catnipctl password`; \
                 the editor stays disabled"
                    .into(),
            );
        }
        if let Some(presets) = self.strings(t, P, "presets") {
            editor.presets = Vec::new();
            for (preset, pos) in presets {
                let preset = preset.trim();
                let chars: Vec<char> = preset.chars().collect();
                if preset.is_empty() {
                    self.error(pos, "editor.presets: a preset cannot be empty".into());
                } else if crate::cmdline::tokens(&chars).len() > 1 {
                    self.error(
                        pos,
                        format!("editor.presets: `{preset}` is more than one parameter; give each its own preset"),
                    );
                } else {
                    editor.presets.push(preset.into());
                }
            }
        }
        editor
    }

    fn discovery(&mut self, t: &Table) -> Discovery {
        const P: &str = "discovery";
        let flags = ["bls", "uki", "windows", "efi_apps", "firmware_setup", "snapshots"];
        let mut known = flags.to_vec();
        known.push("hide");
        self.check_keys(t, P, &known);
        let mut d = Discovery::default();
        for (key, out) in flags.iter().zip([
            &mut d.bls,
            &mut d.uki,
            &mut d.windows,
            &mut d.efi_apps,
            &mut d.firmware_setup,
            &mut d.snapshots,
        ]) {
            self.bool(t, P, key, out);
        }
        if let Some(globs) = self.strings(t, P, "hide") {
            for (glob, pos) in globs {
                if glob.is_empty() {
                    self.error(pos, "discovery.hide: a pattern cannot be empty".into());
                } else {
                    d.hide.push(glob.into());
                }
            }
        }
        d
    }

    fn keys(&mut self, t: &Table) -> Bindings {
        let names: Vec<&str> = Action::ALL.iter().map(|(name, _)| *name).collect();
        self.check_keys(t, "keys", &names);
        type Parsed<'a> = (Action, &'a str, Vec<(Key, Pos)>);
        let mut parsed: Vec<Parsed<'_>> = Vec::new();
        for &(name, action) in Action::ALL {
            let Some(keys) = self.strings(t, "keys", name) else { continue };
            let mut list = Vec::new();
            for (text, pos) in keys {
                match Key::parse(text) {
                    Some(key) if key.is_navigation() => {
                        self.error(
                            pos,
                            format!("keys.{name}: \"{text}\" always moves or goes back; it cannot be bound"),
                        );
                    }
                    Some(key) => list.push((key, pos)),
                    None => self.error(
                        pos,
                        format!("keys.{name}: \"{text}\" is not a key name (try \"e\", \"Tab\", \"Space\" or \"F2\")"),
                    ),
                }
            }
            parsed.push((action, name, list));
        }
        // A key may do one thing: the defaults of the actions the file
        // leaves alone come first, then each rebound action in turn.
        let mut bindings = Bindings::default();
        let mut claimed: Vec<(Key, &str)> = Vec::new();
        for &(name, action) in Action::ALL {
            if !parsed.iter().any(|(a, _, _)| *a == action) {
                claimed.extend(bindings.keys(action).iter().map(|&key| (key, name)));
            }
        }
        for (action, name, list) in parsed {
            let mut kept = Vec::new();
            for (key, pos) in list {
                if let Some((_, other)) = claimed.iter().find(|(k, _)| k.matches(key) || key.matches(*k)) {
                    self.error(pos, format!("keys.{name}: {} is already bound to `{other}`", key.name()));
                } else {
                    claimed.push((key, name));
                    kept.push(key);
                }
            }
            bindings.set(action, kept);
        }
        bindings
    }

    fn debug(&mut self, t: &Table) -> Debug {
        const P: &str = "debug";
        self.check_keys(t, P, &["serial", "log_file", "test_events"]);
        let mut debug = Debug::default();
        self.bool(t, P, "serial", &mut debug.serial);
        self.bool(t, P, "log_file", &mut debug.log_file);
        self.bool(t, P, "test_events", &mut debug.test_events);
        debug
    }

    // --- Entries ----------------------------------------------------------

    fn entries(&mut self, value: &Value, bindings: &Bindings) -> Vec<ManualEntry> {
        let Kind::Array(array) = &value.kind else {
            self.expected("entry", "an array of tables (`[[entry]]`)", value);
            return Vec::new();
        };
        let mut raw: Vec<Raw<'_>> = Vec::new();
        for item in &array.items {
            match &item.kind {
                Kind::Table(table) => {
                    if let Some(entry) = self.raw_entry(table, item.pos) {
                        if let Some(first) = raw.iter().find(|r| r.id == entry.id) {
                            let message =
                                format!("entry: id \"{}\" is already used by the entry at {}", entry.id, first.pos);
                            self.error(entry.id_pos, message);
                        } else {
                            raw.push(entry);
                        }
                    }
                }
                _ => self.expected("entry", "a table", item),
            }
        }
        self.check_parents(&mut raw);
        self.check_hotkeys(&mut raw, bindings);

        // Each top-level entry, then its sub-entries in file order.
        let mut out = Vec::new();
        for parent in raw.iter().filter(|r| r.parent.is_none()) {
            if let Some(entry) = self.resolve(parent, None) {
                out.push(entry);
                for child in raw.iter().filter(|r| r.parent.is_some_and(|(p, _)| p == parent.id)) {
                    if let Some(entry) = self.resolve(child, Some(parent)) {
                        out.push(entry);
                    }
                }
            }
        }
        out
    }

    fn raw_entry<'t>(&mut self, t: &'t Table, pos: Pos) -> Option<Raw<'t>> {
        const P: &str = "entry";
        self.check_keys(t, P, ENTRY_KEYS);
        let Some((id, id_pos)) = self.string(t, P, "id") else {
            if t.get("id").is_none() {
                self.error(pos, "entry: every [[entry]] needs an `id`".into());
            }
            return None;
        };
        if let Err(why) = check_id(id) {
            self.error(id_pos, format!("entry.id: \"{id}\" {why}"));
            return None;
        }
        let mut raw = Raw { id, id_pos, pos, ..Raw::default() };
        raw.title = self.string(t, P, "title").map(|(s, _)| s);
        if let Some((icon, pos)) = self.string(t, P, "icon") {
            if crate::entry::is_os_id(icon) {
                raw.icon = Some(icon);
            } else {
                self.error(
                    pos,
                    format!("entry.icon: expected an icon name (lower-case letters, digits, `-`, `_`, `.`), found \"{icon}\""),
                );
            }
        }
        raw.options = self.string(t, P, "options").map(|(s, _)| s);
        raw.snapshots = self.string(t, P, "snapshots").map(|(s, _)| s);
        raw.parent = self.string(t, P, "parent");
        if let Some((text, pos)) = self.string(t, P, "volume") {
            match VolumeRef::parse(text) {
                Some(volume) => raw.volume = Some(volume),
                None => self.error(
                    pos,
                    format!("entry.volume: expected \"esp\", \"auto\", \"PARTUUID=<guid>\" or \"LABEL=<label>\", found \"{text}\""),
                ),
            }
        }
        for (key, slot) in [("kernel", &mut raw.kernel), ("efi", &mut raw.efi), ("uki", &mut raw.uki)] {
            if let Some((text, pos)) = self.string(t, P, key) {
                match file_path(text) {
                    Some(path) => *slot = Some((path, pos)),
                    None => self.error(pos, format!("entry.{key}: expected a file path, found \"{text}\"")),
                }
            }
        }
        if let Some(initrds) = self.strings(t, P, "initrd") {
            let mut paths = Vec::new();
            for (text, pos) in initrds {
                match file_path(text) {
                    Some(path) => paths.push(path),
                    None => self.error(pos, format!("entry.initrd: expected a file path, found \"{text}\"")),
                }
            }
            raw.initrd = Some(paths);
        }
        if let Some((text, pos)) = self.string(t, P, "hotkey") {
            match Key::parse(text) {
                Some(key) => raw.hotkey = Some((key, pos)),
                None => self.error(pos, format!("entry.hotkey: \"{text}\" is not a key name")),
            }
        }
        if let Some(value) = t.get("legacy_initrd") {
            match value.kind {
                Kind::Boolean(b) => raw.legacy_initrd = Some(b),
                _ => self.expected("entry.legacy_initrd", "true or false", value),
            }
        }
        Some(raw)
    }

    /// Drops `parent` keys that name no entry, or an entry that is itself a
    /// sub-entry (one level only).
    fn check_parents(&mut self, raw: &mut [Raw<'_>]) {
        let parents: Vec<(Option<&str>, &str)> = raw.iter().map(|r| (r.parent.map(|(p, _)| p), r.id)).collect();
        for entry in raw.iter_mut() {
            let Some((parent, pos)) = entry.parent else { continue };
            let problem = if parent == entry.id {
                Some("an entry cannot be its own parent".to_string())
            } else {
                match parents.iter().find(|(_, id)| *id == parent) {
                    None => Some(format!("no [[entry]] has the id \"{parent}\"")),
                    Some((Some(_), _)) => Some(format!("\"{parent}\" is itself a sub-entry; sub-entries cannot nest")),
                    Some((None, _)) => None,
                }
            };
            if let Some(problem) = problem {
                self.error(pos, format!("entry.parent: {problem}"));
                entry.parent = None;
            }
        }
    }

    /// Drops hotkeys that are bound to an action, move around, or belong to
    /// another entry already.
    fn check_hotkeys(&mut self, raw: &mut [Raw<'_>], bindings: &Bindings) {
        let mut taken: Vec<(Key, &str)> = Vec::new();
        for entry in raw.iter_mut() {
            let Some((key, pos)) = entry.hotkey else { continue };
            let clash = if key.is_navigation() || matches!(key, Key::Enter) {
                Some(format!("{} cannot be a hotkey", key.name()))
            } else if let Some(action) = bindings.action(key) {
                Some(format!("{} is bound to `{}`", key.name(), action.label()))
            } else {
                taken
                    .iter()
                    .find(|(k, _)| k.matches(key) || key.matches(*k))
                    .map(|(_, id)| format!("{} is already the hotkey of \"{id}\"", key.name()))
            };
            match clash {
                Some(clash) => {
                    self.error(pos, format!("entry.hotkey: {clash}"));
                    entry.hotkey = None;
                }
                None => taken.push((key, entry.id)),
            }
        }
    }

    /// Builds the entry, inheriting unset keys from `parent`.
    fn resolve<'t>(&mut self, raw: &Raw<'t>, parent: Option<&Raw<'t>>) -> Option<ManualEntry> {
        // The kind keys go together: a sub-entry that names its own file
        // inherits none of its parent's.
        let own_kind = raw.kernel.is_some() || raw.efi.is_some() || raw.uki.is_some();
        let base = if own_kind { raw } else { parent.unwrap_or(raw) };
        let pick = |own: Option<&'t str>, inherited: Option<&'t str>| own.or(inherited).map(String::from);
        let from_parent = |f: fn(&Raw<'t>) -> Option<&'t str>| parent.and_then(f);
        let title = pick(raw.title, from_parent(|p| p.title)).unwrap_or_else(|| raw.id.to_string());
        let volume = raw.volume.clone().or_else(|| parent.and_then(|p| p.volume.clone())).unwrap_or(VolumeRef::Esp);
        let options = pick(raw.options, from_parent(|p| p.options)).map(|s| s.trim().to_string());
        let initrd = raw.initrd.clone().or_else(|| parent.and_then(|p| p.initrd.clone())).unwrap_or_default();
        let legacy_initrd = raw.legacy_initrd.or_else(|| parent.and_then(|p| p.legacy_initrd)).unwrap_or(false);

        let set: Vec<(&str, &(EfiPath, Pos))> = [("kernel", &base.kernel), ("efi", &base.efi), ("uki", &base.uki)]
            .into_iter()
            .filter_map(|(k, v)| Some((k, v.as_ref()?)))
            .collect();
        let kind = match set.as_slice() {
            [] => {
                self.error(raw.pos, format!("entry \"{}\" needs one of `kernel`, `efi` or `uki`", raw.id));
                return None;
            }
            [("kernel", (kernel, _))] => EntryKind::Linux {
                volume,
                kernel: kernel.clone(),
                initrds: initrd,
                cmdline: options.unwrap_or_default(),
                legacy_initrd,
            },
            [(key, (path, pos))] => {
                if !initrd.is_empty() && raw.initrd.is_some() {
                    self.warning(
                        *pos,
                        format!("entry \"{}\": `initrd` only applies to `kernel` entries; ignored", raw.id),
                    );
                }
                if *key == "uki" {
                    EntryKind::Uki {
                        volume,
                        path: path.clone(),
                        cmdline: options.filter(|o| !o.is_empty()),
                        embedded_cmdline: None,
                    }
                } else {
                    EntryKind::Efi { volume, path: path.clone(), args: options.filter(|o| !o.is_empty()) }
                }
            }
            [_, (second, (_, pos)), ..] => {
                let names: Vec<&str> = set.iter().map(|(k, _)| *k).collect();
                self.error(
                    *pos,
                    format!("entry \"{}\": set only one of {} (`{second}` is extra)", raw.id, names.join(", ")),
                );
                return None;
            }
        };
        let mut entry = Entry::new(raw.id, title, kind, Origin::Config);
        entry.parent = raw.parent.map(|(p, _)| p.into());
        entry.hotkey = raw.hotkey.map(|(key, _)| key);
        entry.icon = pick(raw.icon, from_parent(|p| p.icon));
        Some(ManualEntry { entry, pos: raw.pos, snapshots: raw.snapshots.map(String::from) })
    }
}

/// An `[[entry]]` as written, before parents are resolved.
#[derive(Default)]
struct Raw<'t> {
    id: &'t str,
    id_pos: Pos,
    pos: Pos,
    title: Option<&'t str>,
    icon: Option<&'t str>,
    volume: Option<VolumeRef>,
    kernel: Option<(EfiPath, Pos)>,
    efi: Option<(EfiPath, Pos)>,
    uki: Option<(EfiPath, Pos)>,
    initrd: Option<Vec<EfiPath>>,
    options: Option<&'t str>,
    parent: Option<(&'t str, Pos)>,
    hotkey: Option<(Key, Pos)>,
    snapshots: Option<&'t str>,
    legacy_initrd: Option<bool>,
}

/// Entry ids end up in EFI variables and in globs, so they are kept plain.
fn check_id(id: &str) -> Result<(), &'static str> {
    if id.is_empty() {
        Err("is empty")
    } else if id.starts_with('@') {
        Err("cannot start with `@`, which marks \"@saved\" and \"@first\"")
    } else if id.chars().any(|c| c.is_whitespace() || c.is_control()) {
        Err("cannot contain spaces")
    } else if id.contains(['*', '?']) {
        Err("cannot contain `*` or `?`, which are wildcards in `boot.default` and `discovery.hide`")
    } else if id.len() > 128 {
        Err("is longer than 128 bytes")
    } else {
        Ok(())
    }
}

fn file_path(text: &str) -> Option<EfiPath> {
    let text = text.trim();
    (!text.is_empty() && text.chars().any(|c| c != '/' && c != '\\')).then(|| EfiPath::from_bls(text))
}

/// `1920x1080`.
fn parse_mode(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once(['x', 'X'])?;
    let parse = |s: &str| s.parse::<u32>().ok().filter(|n| (1..=16384).contains(n) && !s.starts_with(['+', '0']));
    Some((parse(w)?, parse(h)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diag::Severity;
    use alloc::vec;

    fn load_ok(text: &str) -> Config {
        let loaded = load(text);
        assert!(!loaded.safe_mode, "{text}");
        assert!(loaded.problems.is_empty(), "{:#?}", loaded.problems);
        loaded.config
    }

    fn problems(text: &str) -> Vec<String> {
        let loaded = load(text);
        assert!(!loaded.safe_mode);
        loaded.problems.iter().map(alloc::string::ToString::to_string).collect()
    }

    #[test]
    fn empty_file_is_the_defaults() {
        assert_eq!(load_ok(""), Config::defaults());
        let config = Config::defaults();
        assert_eq!(config.boot.timeout, Timeout::Secs(5));
        assert_eq!(config.boot.default, DefaultEntry::First);
        assert!(config.discovery.bls && config.discovery.windows);
        assert!(!config.debug.serial);
    }

    #[test]
    fn design_example() {
        let text = r##"
version = 1
[boot]
timeout = 5
default = "@saved"
menu = "visible"

[display]
theme = "midnight"
resolution = "native"
scale = "auto"

[theme_overrides]
palette.accent = "#89b4fa"

[editor]
mode = "enabled"
presets = ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"]

[discovery]
bls = true
uki = true
windows = true
efi_apps = true
firmware_setup = true
snapshots = true
hide = ["auto-efi-*shell*"]

[keys]
edit = ["e"]
snapshots = ["s", "Tab"]
set_default = ["d"]

[[entry]]
id = "arch"
title = "Arch Linux"
icon = "arch"
volume = "esp"
kernel = "/vmlinuz-linux"
initrd = ["/intel-ucode.img", "/initramfs-linux.img"]
options = "root=PARTUUID=0a2b3c4d-0000-4000-8000-000000000001 rw rootflags=subvol=@ quiet"
snapshots = "root"

[[entry]]
id = "arch-fallback"
parent = "arch"
title = "Fallback initramfs"
initrd = ["/intel-ucode.img", "/initramfs-linux-fallback.img"]

[[entry]]
id = "windows"
title = "Windows 11"
efi = "/EFI/Microsoft/Boot/bootmgfw.efi"
volume = "auto"
"##;
        let config = load_ok(text);
        assert_eq!(config.boot.default, DefaultEntry::Saved);
        assert_eq!(config.display.theme.as_deref(), Some("midnight"));
        assert!(config.theme_overrides.is_some());
        assert_eq!(config.discovery.hide, ["auto-efi-*shell*"]);
        let ids: Vec<&str> = config.entries.iter().map(|e| e.entry.id.as_str()).collect();
        assert_eq!(ids, ["arch", "arch-fallback", "windows"]);

        let arch = &config.entries[0];
        assert_eq!(arch.entry.icon.as_deref(), Some("arch"));
        assert_eq!(arch.snapshots.as_deref(), Some("root"));
        assert_eq!(arch.pos, Pos::new(34, 1));

        let fallback = &config.entries[1].entry;
        assert_eq!(fallback.title, "Fallback initramfs");
        assert_eq!(fallback.parent.as_ref().map(|p| p.as_str()), Some("arch"));
        let EntryKind::Linux { kernel, initrds, cmdline, volume, .. } = &fallback.kind else { panic!() };
        assert_eq!(kernel.as_str(), r"\vmlinuz-linux");
        assert_eq!(initrds[1].as_str(), r"\initramfs-linux-fallback.img");
        assert!(cmdline.starts_with("root=PARTUUID="), "inherited");
        assert_eq!(volume, &VolumeRef::Esp);
        assert_eq!(config.entries[1].entry.icon.as_deref(), Some("arch"), "inherited");
        assert_eq!(config.entries[1].snapshots, None, "not inherited");

        let EntryKind::Efi { volume, path, args } = &config.entries[2].entry.kind else { panic!() };
        assert_eq!(volume, &VolumeRef::Auto);
        assert_eq!(path.as_str(), r"\EFI\Microsoft\Boot\bootmgfw.efi");
        assert_eq!(args, &None);
    }

    #[test]
    fn syntax_error_is_safe_mode_with_debug_kept() {
        let loaded = load("[debug]\nserial = true\ntest_events = true\n\n[boot]\ntimeout = \n");
        assert!(loaded.safe_mode);
        assert_eq!(loaded.problems.len(), 1);
        assert_eq!(loaded.problems[0].to_string(), "catnip.toml:6:11: expected a value, found the end of the line");
        assert_eq!(loaded.config.boot, Boot::default());
        assert!(loaded.config.debug.serial && loaded.config.debug.test_events);
        assert!(loaded.config.entries.is_empty());
    }

    #[test]
    fn wrong_types_fall_back_per_key() {
        let loaded = load("[boot]\ntimeout = \"5\"\nmenu = \"hidden\"\n[discovery]\nbls = 1\nuki = false\n");
        assert_eq!(loaded.config.boot.timeout, Timeout::Secs(5));
        assert_eq!(loaded.config.boot.menu, MenuMode::Hidden);
        assert!(loaded.config.discovery.bls);
        assert!(!loaded.config.discovery.uki);
        let texts: Vec<String> = loaded.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            texts,
            [
                "catnip.toml:2:11: boot.timeout: expected an integer, found a string",
                "catnip.toml:5:7: discovery.bls: expected true or false, found an integer",
            ]
        );
        assert!(loaded.problems.iter().all(|p| p.severity == Severity::Error));
    }

    #[test]
    fn unknown_keys_warn_with_suggestions() {
        let loaded = load("colour = 1\n[boot]\ntimout = 3\n[[entry]]\nid = \"a\"\nkernal = \"/k\"\nkernel = \"/k\"\n");
        let texts: Vec<String> = loaded.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            texts,
            [
                "catnip.toml:1:1: unknown key `colour`",
                "catnip.toml:3:1: unknown key `boot.timout`; did you mean `timeout`?",
                "catnip.toml:6:1: unknown key `entry.kernal`; did you mean `kernel`?",
            ]
        );
        assert!(loaded.problems.iter().all(|p| p.severity == Severity::Warning));
        assert_eq!(loaded.config.entries.len(), 1);
    }

    #[test]
    fn boot_values() {
        let config = load_ok("[boot]\ntimeout = -1\ndefault = \"arch-*\"\nhidden_grace_ms = 0\ncounting = true");
        assert_eq!(config.boot.timeout, Timeout::Forever);
        assert_eq!(config.boot.timeout.as_ms(), None);
        assert_eq!(config.boot.default, DefaultEntry::Pattern("arch-*".into()));
        assert_eq!(config.boot.default_pos, Some(Pos::new(3, 11)));
        assert_eq!(config.boot.hidden_grace_ms, 0);
        assert_eq!(Timeout::Secs(3).as_ms(), Some(3000));
        assert_eq!(
            problems("[boot]\ntimeout = -2\ndefault = \"@last\"\nmenu = \"shown\"\nhidden_grace_ms = 99999"),
            [
                "catnip.toml:2:11: boot.timeout: expected -1 (wait forever), 0 or a number of seconds, found -2",
                "catnip.toml:3:11: boot.default: \"@last\" is not \"@saved\" or \"@first\"",
                "catnip.toml:4:8: boot.menu: expected one of \"visible\", \"hidden\", found \"shown\"",
                "catnip.toml:5:19: boot.hidden_grace_ms: expected 0 to 10000 milliseconds, found 99999",
            ]
        );
    }

    #[test]
    fn display_values() {
        let config = load_ok("[display]\nresolution = \"1920x1080\"\nscale = 1.5");
        assert_eq!(config.display.resolution, Resolution::Mode { width: 1920, height: 1080 });
        assert_eq!(config.display.scale, Scale::Factor(1.5));
        assert_eq!(load_ok("[display]\nscale = 2").display.scale, Scale::Factor(2.0));
        assert_eq!(load_ok("").display.handoff, crate::handoff::Mode::Firmware);
        assert_eq!(load_ok("[display]\nhandoff = \"image\"").display.handoff, crate::handoff::Mode::Image);
        assert_eq!(
            problems("[display]\nresolution = \"big\"\nscale = 12\ntheme = \"../x\""),
            [
                "catnip.toml:4:9: display.theme: expected a theme folder name, found \"../x\"",
                "catnip.toml:2:14: display.resolution: expected \"native\", \"keep\" or a size like \"1920x1080\", found \"big\"",
                "catnip.toml:3:9: display.scale: expected \"auto\" or a number from 0.5 to 8, found an integer",
            ]
        );
    }

    #[test]
    fn key_bindings() {
        let config = load_ok("[keys]\nlog = \"x\"\nedit = [\"E\", \"F2\"]");
        assert_eq!(config.keys.action(Key::Char('x')), Some(Action::Log));
        assert_eq!(config.keys.action(Key::Char('l')), None);
        assert_eq!(config.keys.action(Key::Function(2)), Some(Action::Edit));
        assert_eq!(
            problems("[keys]\nlog = [\"Down\", \"Ctrl+L\", \"e\"]"),
            [
                "catnip.toml:2:8: keys.log: \"Down\" always moves or goes back; it cannot be bound",
                "catnip.toml:2:16: keys.log: \"Ctrl+L\" is not a key name (try \"e\", \"Tab\", \"Space\" or \"F2\")",
                "catnip.toml:2:26: keys.log: E is already bound to `edit`",
            ]
        );
    }

    #[test]
    fn entry_problems() {
        let text = r#"
[[entry]]
title = "no id"
kernel = "/k"

[[entry]]
id = "bad id"
kernel = "/k"

[[entry]]
id = "nothing"

[[entry]]
id = "both"
kernel = "/k"
efi = "/e.efi"

[[entry]]
id = "dup"
efi = "/a.efi"

[[entry]]
id = "dup"
efi = "/b.efi"

[[entry]]
id = "orphan"
parent = "missing"
efi = "/c.efi"
volume = "PARTUUID=nope"
hotkey = "e"
"#;
        let loaded = load(text);
        let texts: Vec<String> = loaded.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            texts,
            [
                "catnip.toml:2:1: entry: every [[entry]] needs an `id`",
                "catnip.toml:7:6: entry.id: \"bad id\" cannot contain spaces",
                "catnip.toml:23:6: entry: id \"dup\" is already used by the entry at 18:1",
                "catnip.toml:30:10: entry.volume: expected \"esp\", \"auto\", \"PARTUUID=<guid>\" or \"LABEL=<label>\", found \"PARTUUID=nope\"",
                "catnip.toml:28:10: entry.parent: no [[entry]] has the id \"missing\"",
                "catnip.toml:31:10: entry.hotkey: E is bound to `edit`",
                "catnip.toml:10:1: entry \"nothing\" needs one of `kernel`, `efi` or `uki`",
                "catnip.toml:16:7: entry \"both\": set only one of kernel, efi (`efi` is extra)",
            ]
        );
        let ids: Vec<&str> = loaded.config.entries.iter().map(|e| e.entry.id.as_str()).collect();
        assert_eq!(ids, ["dup", "orphan"]);
        assert_eq!(loaded.config.entries[1].entry.parent, None);
        assert_eq!(loaded.config.entries[1].entry.hotkey, None);
    }

    #[test]
    fn sub_entries_follow_their_parent_and_override_its_kind() {
        let text = r#"
[[entry]]
id = "child"
parent = "base"
efi = "/EFI/tools/memtest.efi"

[[entry]]
id = "other"
efi = "/other.efi"
hotkey = "o"

[[entry]]
id = "base"
title = "Base"
kernel = "/vmlinuz"
initrd = "/initrd.img"
options = "  quiet  "
legacy_initrd = true
volume = "LABEL=BOOT"

[[entry]]
id = "grandchild"
parent = "child"
"#;
        let loaded = load(text);
        let texts: Vec<String> = loaded.problems.iter().map(ToString::to_string).collect();
        assert_eq!(
            texts,
            [
                "catnip.toml:23:10: entry.parent: \"child\" is itself a sub-entry; sub-entries cannot nest",
                "catnip.toml:21:1: entry \"grandchild\" needs one of `kernel`, `efi` or `uki`"
            ]
        );
        let entries = &loaded.config.entries;
        let ids: Vec<&str> = entries.iter().map(|e| e.entry.id.as_str()).collect();
        assert_eq!(ids, ["other", "base", "child"]);
        assert_eq!(entries[0].entry.hotkey, Some(Key::Char('o')));
        let EntryKind::Linux { cmdline, legacy_initrd, volume, initrds, .. } = &entries[1].entry.kind else { panic!() };
        assert_eq!(cmdline, "quiet");
        assert!(legacy_initrd);
        assert_eq!(volume, &VolumeRef::Label("BOOT".into()));
        assert_eq!(initrds.len(), 1);
        let child = &entries[2].entry;
        assert_eq!(child.title, "Base");
        let EntryKind::Efi { path, args, volume } = &child.kind else { panic!("{:?}", child.kind) };
        assert_eq!(path.as_str(), r"\EFI\tools\memtest.efi");
        assert_eq!(args.as_deref(), Some("quiet"));
        assert_eq!(volume, &VolumeRef::Label("BOOT".into()), "volume is not a kind key");
    }

    #[test]
    fn uki_entries_and_ignored_initrds() {
        let loaded =
            load("[[entry]]\nid = \"u\"\nuki = \"/EFI/Linux/arch.efi\"\ninitrd = [\"/x\"]\noptions = \"quiet\"");
        let texts: Vec<String> = loaded.problems.iter().map(ToString::to_string).collect();
        assert_eq!(texts, ["catnip.toml:3:7: entry \"u\": `initrd` only applies to `kernel` entries; ignored"]);
        let EntryKind::Uki { cmdline, .. } = &loaded.config.entries[0].entry.kind else { panic!() };
        assert_eq!(cmdline.as_deref(), Some("quiet"));
    }

    #[test]
    fn version_checks() {
        assert_eq!(problems("version = 0"), ["catnip.toml:1:11: version: expected 1, found 0"]);
        let loaded = load("version = 2");
        assert_eq!(loaded.problems[0].severity, Severity::Warning);
    }

    #[test]
    fn sections_must_be_tables() {
        assert_eq!(
            problems("boot = 5\nentry = 3"),
            [
                "catnip.toml:1:8: boot: expected a table, found an integer",
                "catnip.toml:2:9: entry: expected an array of tables (`[[entry]]`), found an integer"
            ]
        );
        assert_eq!(problems("entry = [1]"), ["catnip.toml:1:10: entry: expected a table, found an integer"]);
        let config = load_ok("entry = [{ id = \"x\", efi = \"/x.efi\" }]");
        assert_eq!(config.entries.len(), 1);
    }

    #[test]
    fn editor_settings() {
        let config = load_ok("[editor]\nmode = \"disabled\"\npresets = [\" quiet \", \"single\"]\n");
        assert_eq!(config.editor.mode, Some(EditorMode::Disabled));
        assert_eq!(config.editor.presets, ["quiet", "single"]);
        assert_eq!(load_ok("").editor.mode, None, "unset: Secure Boot decides");
        assert_eq!(
            problems("[editor]\nmode = \"password\"\npresets = [\"\", \"a b\", \"x=\\\"a b\\\"\"]\n"),
            [
                "catnip.toml:2:8: editor.mode = \"password\" needs editor.password, a hash from `catnipctl password`; \
                 the editor stays disabled",
                "catnip.toml:3:12: editor.presets: a preset cannot be empty",
                "catnip.toml:3:16: editor.presets: `a b` is more than one parameter; give each its own preset",
            ]
        );
        assert_eq!(load("[editor]\nmode = \"locked\"\n").config.editor.mode, None, "a bad value keeps the default");
        let hash = crate::password::Hash::new(b"pw", b"saltsalt", 1000);
        let config = load_ok(&format!("[editor]\nmode = \"password\"\npassword = \"{hash}\"\n"));
        assert_eq!(config.editor.mode, Some(EditorMode::Password));
        assert_eq!(config.editor.password, Some(hash.clone()));
        assert_eq!(
            problems("[editor]\nmode = \"password\"\npassword = \"hunter2\"\n"),
            ["catnip.toml:3:12: editor.password: expected a hash starting with `$pbkdf2-sha256$` (from `catnipctl \
              password`), not the password itself; the editor stays disabled"]
        );
        assert_eq!(
            problems(&format!("[editor]\npassword = \"{hash}\"\n")),
            ["catnip.toml:2:12: editor.password is only asked for with mode = \"password\""]
        );
        let loaded = load("[editor]\npresets = [\"x=\\\"a b\\\"\"]\n");
        assert_eq!(loaded.config.editor.presets, ["x=\"a b\""], "quoted spaces are one parameter");
    }

    #[test]
    fn modes() {
        assert_eq!(parse_mode("1920x1080"), Some((1920, 1080)));
        assert_eq!(parse_mode("800X600"), Some((800, 600)));
        for bad in ["", "1920", "x1080", "0x0", "1920x", "+1x1", "01x1", "99999x1"] {
            assert_eq!(parse_mode(bad), None, "{bad}");
        }
    }

    #[test]
    fn ids() {
        assert!(check_id("arch-lts_2.efi").is_ok());
        for bad in ["", "@x", "a b", "a*", "a?b", &"x".repeat(129)] {
            assert!(check_id(bad).is_err(), "{bad}");
        }
        let _ = vec![0];
    }
}
