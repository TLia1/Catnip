//! Finding and loading a theme (DESIGN.md, Theme engine: Inheritance and
//! overrides, Failure and fallback).
//!
//! `display.theme = "midnight"` reads `/EFI/catnip/themes/midnight/theme.toml`,
//! or, for a bundled theme the ESP has no folder for, the copy compiled
//! into Catnip. `extends` loads the parent first and applies the theme over
//! it; every chain starts from the built-in default's palette, background
//! and fonts, so a theme only says what it changes. `[theme_overrides]`
//! from `catnip.toml` goes last.
//!
//! A theme that cannot be read or parsed, or that has no menu, is replaced
//! by the built-in default (with the overrides), and the problems say why.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use catnip_core::diag::Problem;
use catnip_core::toml::{self, Kind, Table};
use log::{info, warn};

use super::read::Reader;
use super::*;
use crate::assets;
use crate::files::{FileError, Files};

/// The theme used when `display.theme` is not set.
pub const DEFAULT: &str = "default-list";
/// Where theme folders live on the ESP.
pub const DIR: &str = "/EFI/catnip/themes";
/// A `theme.toml` larger than this is refused unread.
pub const MAX_SIZE: usize = 256 * 1024;
/// How many parents a theme may have, `extends` after `extends`.
pub const MAX_DEPTH: usize = 8;

/// A theme and what was wrong with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub theme: Theme,
    pub problems: Vec<Problem>,
    /// The theme named could not be used: this is the built-in default.
    pub fallback: bool,
}

/// One file of a chain.
struct Layer {
    name: String,
    /// `themes/<name>/theme.toml`, for problems.
    label: String,
    dir: String,
    tree: Table,
}

/// The folder of theme `name` on the ESP.
#[must_use]
pub fn folder(name: &str) -> String {
    format!("{DIR}/{name}")
}

/// Whether `name` can be a theme's folder name.
#[must_use]
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Loads theme `name` (the default when `None`), applying `overrides`.
pub fn load(name: Option<&str>, overrides: Option<&Table>, files: &dyn Files) -> Loaded {
    let name = name.unwrap_or(DEFAULT);
    let mut problems = Vec::new();
    if let Some(mut theme) = chain(name, files, &mut problems) {
        let before = problems.len();
        apply_overrides(&mut theme, overrides, &mut problems);
        match check(&theme) {
            Ok(()) => return Loaded { theme, problems, fallback: false },
            Err(why) => {
                // Blame the file whose widgets were taken, or the overrides.
                let file = if problems.len() > before || overrides.is_some_and(|o| o.get("widget").is_some()) {
                    catnip_core::config::FILE.to_string()
                } else {
                    label(name)
                };
                problems.push(Problem::error(&file, None, format!("{why}; using the built-in {DEFAULT} theme")));
            }
        }
    } else {
        warn!("theme {name} cannot be used; using the built-in {DEFAULT} theme");
    }
    // The fallback: the built-in default, recoloured as the user asked if
    // that still leaves a usable theme.
    let mut theme = builtin(DEFAULT).unwrap_or_else(empty);
    let mut scratch = Vec::new();
    let mut overridden = theme.clone();
    apply_overrides(&mut overridden, overrides, &mut scratch);
    if check(&overridden).is_ok() {
        theme = overridden;
    }
    Loaded { theme, problems, fallback: true }
}

/// A built-in theme, read from the copy compiled in, without overrides.
#[must_use]
pub fn builtin(name: &str) -> Option<Theme> {
    builtin_text(name)?;
    let mut problems = Vec::new();
    let theme = chain_from(name, &crate::files::NoFiles, &mut problems)?;
    debug_assert!(problems.is_empty(), "built-in theme {name}: {problems:?}");
    Some(theme)
}

fn builtin_text(name: &str) -> Option<&'static str> {
    assets::THEMES.iter().find(|(n, _)| *n == name).map(|(_, text)| *text)
}

fn label(name: &str) -> String {
    format!("themes/{name}/theme.toml")
}

/// What every chain starts from: no widgets, and the palette, background
/// and fonts of the built-in default.
fn base() -> Theme {
    let mut theme = empty();
    if let Some(tree) = builtin_text(DEFAULT).and_then(|text| toml::parse(text).ok()) {
        let mut scratch = Vec::new();
        Reader { file: "", prefix: "", dir: &folder(DEFAULT), problems: &mut scratch }.apply(&mut theme, &tree);
    }
    theme.widgets.clear();
    theme.name.clear();
    theme
}

/// Nothing at all: black, no fonts, no widgets.
fn empty() -> Theme {
    Theme {
        id: String::new(),
        name: String::new(),
        palette: Vec::new(),
        background: Background {
            color: Paint::Solid(ColorSpec::Literal(crate::color::Color::BLACK)),
            image: None,
            fit: crate::image::Fit::Cover,
            overlay: None,
        },
        fonts: Vec::new(),
        widgets: Vec::new(),
        icon_dirs: Vec::new(),
        handoff: crate::theme::HandoffSpec::default(),
    }
}

/// `name` and its parents, applied in order over [`base`]; `None` if any
/// file of the chain cannot be used.
fn chain(name: &str, files: &dyn Files, problems: &mut Vec<Problem>) -> Option<Theme> {
    if !valid_name(name) {
        let message =
            format!("display.theme: \"{name}\" is not a theme folder name; using the built-in {DEFAULT} theme");
        problems.push(Problem::error(catnip_core::config::FILE, None, message));
        return None;
    }
    chain_from(name, files, problems)
}

fn chain_from(name: &str, files: &dyn Files, problems: &mut Vec<Problem>) -> Option<Theme> {
    let mut layers: Vec<Layer> = Vec::new();
    let mut current = name.to_string();
    loop {
        let layer = read_layer(&current, files, problems, layers.last())?;
        let parent = match layer.tree.get("theme").map(|v| &v.kind) {
            Some(Kind::Table(t)) => t.get("extends").map(|v| (v.kind.clone(), v.pos)),
            _ => None,
        };
        let label_here = layer.label.clone();
        layers.push(layer);
        let Some((kind, pos)) = parent else { break };
        let Kind::String(parent) = kind else {
            problems.push(Problem::error(&label_here, Some(pos), "theme.extends: expected a theme folder name"));
            return None;
        };
        if !valid_name(&parent) {
            let message = format!("theme.extends: \"{parent}\" is not a theme folder name");
            problems.push(Problem::error(&label_here, Some(pos), message));
            return None;
        }
        if layers.iter().any(|l| l.name == parent) {
            let names: Vec<&str> = layers.iter().map(|l| l.name.as_str()).collect();
            let message = format!("theme.extends: \"{parent}\" makes a loop ({} -> {parent})", names.join(" -> "));
            problems.push(Problem::error(&label_here, Some(pos), message));
            return None;
        }
        if layers.len() > MAX_DEPTH {
            let message = format!("theme.extends: more than {MAX_DEPTH} themes deep");
            problems.push(Problem::error(&label_here, Some(pos), message));
            return None;
        }
        current = parent;
    }

    // The built-in default itself starts from nothing; the rest from it.
    let mut theme =
        if layers.len() == 1 && name == DEFAULT && builtin_text(DEFAULT).is_some() { empty() } else { base() };
    for layer in layers.iter().rev() {
        Reader { file: &layer.label, prefix: "", dir: &layer.dir, problems }.apply(&mut theme, &layer.tree);
        theme.icon_dirs.insert(0, format!("{}/icons", layer.dir));
    }
    theme.id = name.into();
    if theme.name.is_empty() {
        theme.name = name.into();
    }
    Some(theme)
}

/// Reads and parses one `theme.toml`: from the ESP, else built in.
fn read_layer(name: &str, files: &dyn Files, problems: &mut Vec<Problem>, child: Option<&Layer>) -> Option<Layer> {
    let dir = folder(name);
    let path = format!("{dir}/theme.toml");
    let label = label(name);
    // Where to blame a missing file: the child's `extends`, or `display.theme`.
    let blame = child.map_or_else(|| catnip_core::config::FILE.to_string(), |c| c.label.clone());
    let key = if child.is_some() { "theme.extends" } else { "display.theme" };
    let text = match files.read(&path, MAX_SIZE) {
        Ok(bytes) => match String::from_utf8(bytes) {
            Ok(text) => {
                info!("theme {name}: {path}");
                text
            }
            Err(_) => {
                problems.push(Problem::error(&label, None, "is not UTF-8 text"));
                return None;
            }
        },
        Err(FileError::NotFound) => match builtin_text(name) {
            Some(text) => {
                info!("theme {name}: built in");
                text.into()
            }
            None => {
                let message = format!("{key}: there is no theme \"{name}\" (no {path})");
                problems.push(Problem::error(&blame, None, message));
                return None;
            }
        },
        Err(FileError::TooLarge) => {
            problems.push(Problem::error(&label, None, format!("is larger than {} KiB", MAX_SIZE / 1024)));
            return None;
        }
        Err(e) => {
            problems.push(Problem::error(&label, None, format!("cannot be read: {e}")));
            return None;
        }
    };
    match toml::parse(&text) {
        Ok(tree) => Some(Layer { name: name.into(), label, dir, tree }),
        Err(failure) => {
            problems.push(Problem::error(&label, Some(failure.error.pos), failure.error.message));
            None
        }
    }
}

fn apply_overrides(theme: &mut Theme, overrides: Option<&Table>, problems: &mut Vec<Problem>) {
    let Some(overrides) = overrides else { return };
    let dir = folder(&theme.id);
    let mut reader = Reader { file: catnip_core::config::FILE, prefix: "theme_overrides", dir: &dir, problems };
    if let Some(Kind::Table(t)) = overrides.get("theme").map(|v| &v.kind)
        && let Some(value) = t.get("extends")
    {
        let message = "theme_overrides.theme.extends: is ignored; set display.theme instead".to_string();
        reader.problems.push(Problem::warning(catnip_core::config::FILE, Some(value.pos), message));
    }
    reader.apply(theme, overrides);
}

/// What makes a theme unusable.
fn check(theme: &Theme) -> Result<(), String> {
    if theme.menus().any(|m| m.source == Source::Entries) {
        Ok(())
    } else {
        Err(format!("theme {} has no menu widget showing the entries (source = \"entries\")", theme.id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{MemFiles, NoFiles};
    use alloc::string::ToString;

    fn problems(loaded: &Loaded) -> Vec<String> {
        loaded.problems.iter().map(ToString::to_string).collect()
    }

    fn theme_file(name: &str, text: &str) -> (String, Vec<u8>) {
        (format!("{DIR}/{name}/theme.toml"), text.as_bytes().to_vec())
    }

    fn files(list: &[(&str, &str)]) -> MemFiles {
        MemFiles { files: list.iter().map(|(n, t)| theme_file(n, t)).collect() }
    }

    #[test]
    fn bundled_themes_load_cleanly() {
        for (name, _) in assets::THEMES {
            let loaded = load(Some(name), None, &NoFiles);
            assert!(loaded.problems.is_empty(), "{name}: {:#?}", loaded.problems);
            assert!(!loaded.fallback);
            assert_eq!(loaded.theme.id, *name);
            assert!(loaded.theme.menus().count() >= 1);
        }
        let grid = Theme::builtin("default-grid").unwrap();
        assert!(grid.menus().any(|m| m.style == Style::Grid));
        assert_eq!(grid.icon_dirs, ["/EFI/catnip/themes/default-grid/icons", "/EFI/catnip/themes/default-list/icons"]);
        let list = Theme::default_list();
        assert!(list.menus().all(|m| m.style == Style::List));
        // The grid inherits the list's palette and fonts.
        assert_eq!(grid.palette("accent"), list.palette("accent"));
        assert_eq!(grid.font("mono"), list.font("mono"));
    }

    #[test]
    fn the_esp_copy_wins_and_inherits() {
        let files = files(&[(
            "midnight",
            r##"
[theme]
name = "Midnight"
extends = "default-grid"
[palette]
accent = "#f5c2e7"
[background]
image = "background.png"
fit = "tile"
[fonts]
title = { size = 30 }
"##,
        )]);
        let loaded = load(Some("midnight"), None, &files);
        assert!(loaded.problems.is_empty(), "{:#?}", loaded.problems);
        let theme = &loaded.theme;
        assert_eq!(theme.name, "Midnight");
        assert_eq!(theme.palette("accent"), Some(&ColorSpec::Literal(crate::color::Color::hex(0xf5c2e7))));
        assert_eq!(theme.background.image, Some(FileRef::Esp("/EFI/catnip/themes/midnight/background.png".into())));
        assert_eq!(theme.background.fit, crate::image::Fit::Tile);
        // Only the size changed; the file is the parent's.
        assert_eq!(theme.font("title"), Some(&FontSpec { file: FileRef::Builtin("sans-bold".into()), size: 30 }));
        // The widgets are the grid's.
        assert_eq!(theme.widgets, Theme::builtin("default-grid").unwrap().widgets);
        assert_eq!(theme.icon_dirs[0], "/EFI/catnip/themes/midnight/icons");
    }

    #[test]
    fn overrides_go_last() {
        let overrides = toml::parse("palette.accent = \"#ff0000\"\nbackground.color = \"$accent/50\"").unwrap();
        let loaded = load(None, Some(&overrides), &NoFiles);
        assert!(loaded.problems.is_empty(), "{:#?}", loaded.problems);
        assert_eq!(loaded.theme.palette("accent"), Some(&ColorSpec::Literal(crate::color::Color::hex(0xff0000))));
        assert_eq!(loaded.theme.background.color, Paint::Solid(ColorSpec::palette_at("accent", 50)));

        let overrides = toml::parse("palette.accent = 3\n[theme]\nextends = \"x\"").unwrap();
        let loaded = load(None, Some(&overrides), &NoFiles);
        assert_eq!(
            problems(&loaded),
            [
                "catnip.toml:3:11: theme_overrides.theme.extends: is ignored; set display.theme instead",
                "catnip.toml:1:18: theme_overrides.palette.accent: expected a colour, found an integer",
            ]
        );
        assert!(!loaded.fallback);
    }

    #[test]
    fn missing_and_broken_themes_fall_back() {
        let loaded = load(Some("nope"), None, &NoFiles);
        assert!(loaded.fallback);
        assert_eq!(loaded.theme.id, DEFAULT);
        assert_eq!(
            problems(&loaded),
            ["catnip.toml: display.theme: there is no theme \"nope\" (no /EFI/catnip/themes/nope/theme.toml)"]
        );

        let files = files(&[
            ("syntax", "[theme\nname = 1"),
            ("child", "[theme]\nextends = \"syntax\""),
            ("loop-a", "[theme]\nextends = \"loop-b\""),
            ("loop-b", "[theme]\nextends = \"loop-a\""),
            ("orphan", "[theme]\nextends = \"missing\""),
            ("no-menu", "[[widget]]\ntype = \"label\"\ntext = \"hi\""),
        ]);
        let expect = |name: &str, want: &[&str]| {
            let loaded = load(Some(name), None, &files);
            assert!(loaded.fallback, "{name}");
            assert_eq!(problems(&loaded), want, "{name}");
        };
        expect(
            "syntax",
            &["themes/syntax/theme.toml:1:7: expected `]` to close the table header, found the end of the line"],
        );
        expect(
            "child",
            &["themes/syntax/theme.toml:1:7: expected `]` to close the table header, found the end of the line"],
        );
        expect(
            "loop-a",
            &["themes/loop-b/theme.toml:2:11: theme.extends: \"loop-a\" makes a loop (loop-a -> loop-b -> loop-a)"],
        );
        expect(
            "orphan",
            &[
                "themes/orphan/theme.toml: theme.extends: there is no theme \"missing\" (no /EFI/catnip/themes/missing/theme.toml)",
            ],
        );
        expect(
            "no-menu",
            &[
                "themes/no-menu/theme.toml: theme no-menu has no menu widget showing the entries (source = \"entries\"); using the built-in default-list theme",
            ],
        );
        expect(
            "../etc",
            &[
                "catnip.toml: display.theme: \"../etc\" is not a theme folder name; using the built-in default-list theme",
            ],
        );
    }

    #[test]
    fn widget_problems_name_line_and_key() {
        let files = files(&[(
            "typos",
            r##"[theme]
extends = "default-list"
format = 1
[palette]
accent = "#zzz"
glow = "$acent/40"
[[widget]]
type = "menu"
style = "gird"
anchor = "middle"
size = [640, "sixty"]
[widget.item]
icon_size = "big"
[widget.item.selected]
font = "titel"
icon_scale = 1.1
[[widget]]
type = "labell"
[[widget]]
type = "label"
text = "{selected.titel}"
colour = "$text"
[[widget]]
type = "image"
file = "../../secret.png"
[[widget]]
type = "image"
file = "@nope"
"##,
        )]);
        let loaded = load(Some("typos"), None, &files);
        assert!(!loaded.fallback, "the menu is still there");
        assert_eq!(
            problems(&loaded),
            [
                "themes/typos/theme.toml:5:10: palette.accent: expected a colour: \"#RRGGBB\", \"#RRGGBBAA\", \"transparent\", \"$name\" or \"$name/40\", found \"#zzz\"",
                "themes/typos/theme.toml:6:8: palette.glow: no colour `acent` in the palette; did you mean `$accent`?",
                "themes/typos/theme.toml:9:9: widget.style: expected \"list\" or \"grid\", found \"gird\"",
                "themes/typos/theme.toml:13:13: widget.item.icon_size: expected an integer, found a string",
                "themes/typos/theme.toml:15:8: widget.item.selected.font: no font `titel` in [fonts]; did you mean `title`?",
                "themes/typos/theme.toml:10:10: widget.anchor: expected one of \"top-left\", \"top\", \"top-right\", \"left\", \"center\", \"right\", \"bottom-left\", \"bottom\", \"bottom-right\", found \"middle\"",
                "themes/typos/theme.toml:11:14: widget.size: expected a length: pixels, \"auto\", \"50%\" or \"100% - 20\", found \"sixty\"",
                "themes/typos/theme.toml:18:8: widget.type: no widget type \"labell\"; did you mean \"label\"?",
                "themes/typos/theme.toml:22:1: unknown key `widget.colour`; did you mean `color`?",
                "themes/typos/theme.toml:21:8: widget.text: unknown variable `{selected.titel}`; did you mean `{selected.title}`?",
                "themes/typos/theme.toml:25:8: widget.file: expected a path inside the theme's folder, such as \"fonts/x.ttf\", found \"../../secret.png\"",
                "themes/typos/theme.toml:28:8: widget.file: no built-in file \"@nope\" (there are @sans, @sans-bold, @mono, @bitmap, @logo, @icons/<name>)",
            ]
        );
        let menu = loaded.theme.menus().next().unwrap();
        assert_eq!(menu.style, Style::List, "kept its default");
        assert_eq!(menu.selected.icon_scale, Some(110));
        assert_eq!(loaded.theme.widgets.len(), 2, "the menu and the label");
    }
}
