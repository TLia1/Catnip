//! `theme.toml` to [`Theme`]: the second pass over the TOML tree, as
//! `catnip.toml`'s reader in `catnip-core` does it. Each layer of a theme
//! (its parents, the theme, `[theme_overrides]`) is applied over the one
//! before: a key it sets replaces the value, a key it leaves out keeps it,
//! and `[[widget]]` replaces the whole list.
//!
//! Nothing stops at the first problem: an unknown key is a warning, a
//! wrong value an error for that key only (it keeps the value it had), a
//! broken widget is left out, and the rest still applies.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use catnip_core::diag::{Pos, Problem};
use catnip_core::key::Action;
use catnip_core::text;
use catnip_core::toml::{Kind, Table, Value};

use super::*;
use crate::color::Color;
use crate::image::Fit;
use crate::template::Template;

const ROOT_KEYS: &[&str] = &["theme", "palette", "background", "fonts", "widget", "handoff"];
const THEME_KEYS: &[&str] = &["name", "format", "extends", "author", "description", "version", "preview", "license"];
const COMMON_KEYS: &[&str] = &["type", "anchor", "offset", "size", "max_width", "max_height"];
const TYPES: &[&str] =
    &["menu", "label", "image", "rect", "countdown", "clock", "hints", "details", "snapshots", "message"];
const ITEM_KEYS: &[&str] =
    &["width", "height", "icon_size", "label", "spacing", "padding", "indent", "normal", "selected", "disabled"];
const STATE_KEYS: &[&str] = &["background", "border", "text", "subtitle", "font", "icon_scale"];
const BORDER_KEYS: &[&str] = &["width", "color", "radius"];

/// The countdown's text unless a theme says otherwise.
pub(super) const COUNTDOWN_FORMAT: &str = "Booting {default.title} in {seconds} s. Press any key to stop.";

/// Reads one layer of a theme.
pub(super) struct Reader<'a> {
    /// What problems name: `themes/midnight/theme.toml`, `catnip.toml`.
    pub file: &'a str,
    /// Prefixed to key names in messages: `theme_overrides` in `catnip.toml`.
    pub prefix: &'a str,
    /// The folder relative paths start from, `/EFI/catnip/themes/midnight`.
    pub dir: &'a str,
    pub problems: &'a mut Vec<Problem>,
}

/// `prefix.key`, or `key` with no prefix.
fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() { key.to_string() } else { format!("{prefix}.{key}") }
}

impl Reader<'_> {
    fn error(&mut self, pos: Pos, message: String) {
        self.problems.push(Problem::error(self.file, Some(pos), message));
    }

    fn warning(&mut self, pos: Pos, message: String) {
        self.problems.push(Problem::warning(self.file, Some(pos), message));
    }

    /// The name of `key` under `path`, as messages show it.
    fn name(&self, path: &str, key: &str) -> String {
        join(&join(self.prefix, path), key)
    }

    fn expected(&mut self, name: &str, what: &str, value: &Value) {
        self.error(value.pos, format!("{name}: expected {what}, found {}", value.kind.type_name()));
    }

    fn check_keys(&mut self, table: &Table, path: &str, known: &[&str]) {
        for item in &table.items {
            if known.contains(&item.key.as_str()) {
                continue;
            }
            let mut message = format!("unknown key `{}`", self.name(path, &item.key));
            if let Some(near) = text::closest(&item.key, known.iter().copied()) {
                message.push_str(&format!("; did you mean `{near}`?"));
            }
            self.warning(item.key_pos, message);
        }
    }

    fn table<'t>(&mut self, parent: &'t Table, path: &str, key: &str) -> Option<&'t Table> {
        let value = parent.get(key)?;
        match &value.kind {
            Kind::Table(table) => Some(table),
            _ => {
                let name = self.name(path, key);
                self.expected(&name, "a table", value);
                None
            }
        }
    }

    fn string<'t>(&mut self, table: &'t Table, path: &str, key: &str) -> Option<(&'t str, Pos)> {
        let value = table.get(key)?;
        match &value.kind {
            Kind::String(s) => Some((s, value.pos)),
            _ => {
                let name = self.name(path, key);
                self.expected(&name, "a string", value);
                None
            }
        }
    }

    /// An integer from `min` to `max`.
    fn int(&mut self, table: &Table, path: &str, key: &str, min: i64, max: i64) -> Option<i32> {
        let value = table.get(key)?;
        let name = self.name(path, key);
        match value.kind {
            Kind::Integer(n) if (min..=max).contains(&n) => Some(n as i32),
            Kind::Integer(n) => {
                self.error(value.pos, format!("{name}: expected {min} to {max}, found {n}"));
                None
            }
            _ => {
                self.expected(&name, "an integer", value);
                None
            }
        }
    }

    /// A string that must be one of `options`.
    fn choice<T: Copy>(&mut self, table: &Table, path: &str, key: &str, options: &[(&str, T)]) -> Option<T> {
        let (text, pos) = self.string(table, path, key)?;
        if let Some(&(_, value)) = options.iter().find(|(name, _)| *name == text) {
            return Some(value);
        }
        let names: Vec<String> = options.iter().map(|(name, _)| format!("\"{name}\"")).collect();
        let name = self.name(path, key);
        self.error(pos, format!("{name}: expected one of {}, found \"{text}\"", names.join(", ")));
        None
    }

    // --- Values -----------------------------------------------------------

    /// `#RGB`, `#RRGGBB`, `#RRGGBBAA`, `transparent`, `$name` or `$name/40`.
    fn color(&mut self, theme: &Theme, value: &Value, name: &str) -> Option<ColorSpec> {
        let Kind::String(text) = &value.kind else {
            self.expected(name, "a colour", value);
            return None;
        };
        let what = "a colour: \"#RRGGBB\", \"#RRGGBBAA\", \"transparent\", \"$name\" or \"$name/40\"";
        if let Some(reference) = text.strip_prefix('$') {
            let (palette, opacity) = match reference.split_once('/') {
                Some((palette, percent)) => match percent.parse::<u8>() {
                    Ok(p @ 0..=100) if !percent.starts_with('+') => (palette, p),
                    _ => {
                        self.error(value.pos, format!("{name}: the opacity in \"{text}\" must be 0 to 100 (percent)"));
                        return None;
                    }
                },
                None => (reference, 100),
            };
            if theme.palette(palette).is_none() {
                let names: Vec<&str> = theme.palette.iter().map(|(n, _)| n.as_str()).collect();
                let mut message = format!("{name}: no colour `{palette}` in the palette");
                if let Some(near) = text::closest(palette, names.iter().copied()) {
                    message.push_str(&format!("; did you mean `${near}`?"));
                }
                self.error(value.pos, message);
                return None;
            }
            return Some(ColorSpec::Ref { name: palette.into(), opacity });
        }
        match Color::parse(text) {
            Some(color) => Some(ColorSpec::Literal(color)),
            None => {
                self.error(value.pos, format!("{name}: expected {what}, found \"{text}\""));
                None
            }
        }
    }

    fn color_key(&mut self, theme: &Theme, table: &Table, path: &str, key: &str) -> Option<ColorSpec> {
        let value = table.get(key)?;
        let name = self.name(path, key);
        self.color(theme, value, &name)
    }

    /// A colour, or `{ linear = ["$a", "$b"], angle = 90 }`.
    fn paint(&mut self, theme: &Theme, table: &Table, path: &str, key: &str) -> Option<Paint> {
        let value = table.get(key)?;
        let name = self.name(path, key);
        let Kind::Table(gradient) = &value.kind else {
            return self.color(theme, value, &name).map(Paint::Solid);
        };
        self.check_keys(gradient, &join(path, key), &["linear", "angle"]);
        let angle = self.int(gradient, &join(path, key), "angle", -360, 360).unwrap_or(90);
        let Some(stops) = gradient.get("linear") else {
            self.error(value.pos, format!("{name}: a gradient needs `linear = [\"<from>\", \"<to>\"]`"));
            return None;
        };
        match &stops.kind {
            Kind::Array(array) if array.items.len() == 2 => {
                let stop = format!("{name}.linear");
                let from = self.color(theme, &array.items[0], &stop);
                let to = self.color(theme, &array.items[1], &stop);
                Some(Paint::Linear { from: from?, to: to?, angle })
            }
            _ => {
                self.expected(&format!("{name}.linear"), "two colours", stops);
                None
            }
        }
    }

    /// An integer (logical pixels), `"auto"`, `"50%"` or `"100% - 96"`.
    fn length(&mut self, value: &Value, name: &str, auto: bool) -> Option<Length> {
        let what = if auto {
            "a length: pixels, \"auto\", \"50%\" or \"100% - 20\""
        } else {
            "a length: pixels, \"50%\" or \"100% - 20\""
        };
        match &value.kind {
            Kind::Integer(n) if n.unsigned_abs() <= 100_000 => Some(Length::Px(*n as i32)),
            Kind::String(text) if text == "auto" && auto => Some(Length::Auto),
            Kind::String(text) => match parse_percent(text) {
                Some((percent, px)) => Some(Length::Percent { percent, px }),
                None => {
                    self.error(value.pos, format!("{name}: expected {what}, found \"{text}\""));
                    None
                }
            },
            _ => {
                self.expected(name, what, value);
                None
            }
        }
    }

    /// `[x, y]` lengths.
    fn pair(&mut self, table: &Table, path: &str, key: &str, auto: bool) -> Option<[Length; 2]> {
        let value = table.get(key)?;
        let name = self.name(path, key);
        match &value.kind {
            Kind::Array(array) if array.items.len() == 2 => {
                let x = self.length(&array.items[0], &name, auto);
                let y = self.length(&array.items[1], &name, auto);
                Some([x?, y?])
            }
            _ => {
                self.expected(&name, "two lengths, `[x, y]`", value);
                None
            }
        }
    }

    /// A file: `"@name"` for one built in, else a path relative to the theme.
    fn file(&mut self, table: &Table, path: &str, key: &str) -> Option<FileRef> {
        let (text, pos) = self.string(table, path, key)?;
        let name = self.name(path, key);
        if let Some(builtin) = text.strip_prefix('@') {
            if crate::assets::builtin(builtin).is_some() {
                return Some(FileRef::Builtin(builtin.into()));
            }
            let message = format!("{name}: no built-in file \"{text}\" (there are {})", crate::assets::BUILTIN_NAMES);
            self.error(pos, message);
            return None;
        }
        let parts: Vec<&str> = text.split('/').collect();
        let bad = text.is_empty()
            || text.starts_with('/')
            || text.contains('\\')
            || parts.iter().any(|p| p.is_empty() || *p == "." || *p == "..");
        if bad {
            self.error(
                pos,
                format!("{name}: expected a path inside the theme's folder, such as \"fonts/x.ttf\", found \"{text}\""),
            );
            return None;
        }
        Some(FileRef::Esp(format!("{}/{text}", self.dir)))
    }

    fn template(&mut self, table: &Table, path: &str, key: &str) -> Option<Template> {
        let (text, pos) = self.string(table, path, key)?;
        match Template::parse(text) {
            Ok(template) => Some(template),
            Err(why) => {
                let name = self.name(path, key);
                self.error(pos, format!("{name}: {why}"));
                Some(Template::literal(text))
            }
        }
    }

    /// A font role that `[fonts]` defines.
    fn font(&mut self, theme: &Theme, table: &Table, path: &str, key: &str) -> Option<String> {
        let (role, pos) = self.string(table, path, key)?;
        if theme.font(role).is_some() {
            return Some(role.into());
        }
        let roles: Vec<&str> = theme.fonts.iter().map(|(n, _)| n.as_str()).collect();
        let mut message = format!("{}: no font `{role}` in [fonts]", self.name(path, key));
        if let Some(near) = text::closest(role, roles.iter().copied()) {
            message.push_str(&format!("; did you mean `{near}`?"));
        }
        self.error(pos, message);
        None
    }

    /// A factor such as `1.1`, as a percentage.
    fn factor(&mut self, table: &Table, path: &str, key: &str) -> Option<u16> {
        let value = table.get(key)?;
        let f = match value.kind {
            Kind::Float(f) => f,
            Kind::Integer(n) => n as f64,
            _ => {
                let name = self.name(path, key);
                self.expected(&name, "a number such as 1.1", value);
                return None;
            }
        };
        if !(0.1..=4.0).contains(&f) {
            let name = self.name(path, key);
            self.error(value.pos, format!("{name}: expected 0.1 to 4"));
            return None;
        }
        Some((f * 100.0 + 0.5) as u16)
    }

    /// An opacity: percent as an integer, or a fraction as a float.
    fn opacity(&mut self, table: &Table, path: &str, key: &str) -> Option<u8> {
        let value = table.get(key)?;
        let name = self.name(path, key);
        match value.kind {
            Kind::Integer(n @ 0..=100) => Some(n as u8),
            Kind::Float(f) if (0.0..=1.0).contains(&f) => Some((f * 100.0 + 0.5) as u8),
            _ => {
                self.error(value.pos, format!("{name}: expected a percentage from 0 to 100, or 0.0 to 1.0"));
                None
            }
        }
    }

    fn border(&mut self, theme: &Theme, table: &Table, path: &str, key: &str, out: &mut Border) {
        let Some(t) = self.table(table, path, key) else { return };
        let path = join(path, key);
        self.check_keys(t, &path, BORDER_KEYS);
        if let Some(width) = self.int(t, &path, "width", 0, 64) {
            out.width = Some(width);
        }
        if let Some(color) = self.color_key(theme, t, &path, "color") {
            out.color = Some(color);
        }
        if let Some(radius) = self.int(t, &path, "radius", 0, 1000) {
            out.radius = Some(radius);
        }
    }

    // --- Tables -----------------------------------------------------------

    /// Applies a whole file (or `[theme_overrides]`) over `theme`.
    pub fn apply(&mut self, theme: &mut Theme, root: &Table) {
        self.check_keys(root, "", ROOT_KEYS);
        if let Some(t) = self.table(root, "", "theme") {
            self.theme_table(theme, t);
        }
        if let Some(t) = self.table(root, "", "palette") {
            self.palette(theme, t);
        }
        if let Some(t) = self.table(root, "", "background") {
            self.background(theme, t);
        }
        if let Some(t) = self.table(root, "", "fonts") {
            self.fonts(theme, t);
        }
        if let Some(t) = self.table(root, "", "handoff") {
            self.handoff(theme, t);
        }
        if let Some(value) = root.get("widget") {
            match &value.kind {
                Kind::Array(array) => {
                    let mut widgets = Vec::new();
                    for item in &array.items {
                        match &item.kind {
                            Kind::Table(t) => widgets.extend(self.widget(theme, t, item.pos)),
                            _ => {
                                let name = self.name("", "widget");
                                self.expected(&name, "a table ([[widget]])", item);
                            }
                        }
                    }
                    theme.widgets = widgets;
                }
                _ => {
                    let name = self.name("", "widget");
                    self.expected(&name, "an array of tables ([[widget]])", value);
                }
            }
        }
    }

    fn theme_table(&mut self, theme: &mut Theme, t: &Table) {
        const P: &str = "theme";
        self.check_keys(t, P, THEME_KEYS);
        if let Some((name, _)) = self.string(t, P, "name") {
            theme.name = name.into();
        }
        if let Some(value) = t.get("format") {
            match value.kind {
                Kind::Integer(FORMAT) => {}
                Kind::Integer(n) if n > FORMAT => self.warning(
                    value.pos,
                    format!(
                        "theme format {n} is newer than this Catnip's ({FORMAT}); what it does not know is ignored"
                    ),
                ),
                Kind::Integer(n) => self.error(value.pos, format!("theme.format: expected {FORMAT}, found {n}")),
                _ => self.expected("theme.format", "an integer", value),
            }
        }
        // `extends` was followed by the loader; here it only has to be a string.
        let _ = self.string(t, P, "extends");
        for key in ["author", "description", "version", "preview", "license"] {
            let _ = self.string(t, P, key);
        }
    }

    fn palette(&mut self, theme: &mut Theme, t: &Table) {
        for item in &t.items {
            let name = self.name("palette", &item.key);
            if !valid_name(&item.key) {
                self.error(
                    item.key_pos,
                    format!("{name}: a colour's name may hold only lower-case letters, digits, `_` and `-`"),
                );
                continue;
            }
            if let Some(color) = self.color(theme, &item.value, &name) {
                if matches!(&color, ColorSpec::Ref { name: to, .. } if *to == item.key) {
                    self.error(item.value.pos, format!("{name}: a colour cannot refer to itself"));
                    continue;
                }
                theme.palette.retain(|(n, _)| *n != item.key);
                theme.palette.push((item.key.clone(), color));
            }
        }
    }

    fn background(&mut self, theme: &mut Theme, t: &Table) {
        const P: &str = "background";
        self.check_keys(t, P, &["color", "image", "fit", "overlay"]);
        if let Some(color) = self.paint(theme, t, P, "color") {
            theme.background.color = color;
        }
        if let Some(value) = t.get("image") {
            // `image = ""` takes a parent's image away.
            if matches!(&value.kind, Kind::String(s) if s.is_empty()) {
                theme.background.image = None;
            } else if let Some(file) = self.file(t, P, "image") {
                theme.background.image = Some(file);
            }
        }
        let fits = [
            ("cover", Fit::Cover),
            ("contain", Fit::Contain),
            ("stretch", Fit::Stretch),
            ("center", Fit::Center),
            ("tile", Fit::Tile),
        ];
        if let Some(fit) = self.choice(t, P, "fit", &fits) {
            theme.background.fit = fit;
        }
        if let Some(overlay) = self.paint(theme, t, P, "overlay") {
            theme.background.overlay = Some(overlay);
        }
    }

    fn handoff(&mut self, theme: &mut Theme, t: &Table) {
        const P: &str = "handoff";
        self.check_keys(t, P, &["color", "image"]);
        if let Some(color) = self.color_key(theme, t, P, "color") {
            theme.handoff.color = Some(color);
        }
        if let Some(value) = t.get("image") {
            if matches!(&value.kind, Kind::String(s) if s.is_empty()) {
                theme.handoff.image = None;
            } else if let Some(file) = self.file(t, P, "image") {
                match file {
                    // The OS has to find the same file (`catnipctl handoff`).
                    FileRef::Builtin(_) => {
                        let name = self.name(P, "image");
                        self.error(
                            value.pos,
                            format!(
                                "{name}: a built-in file cannot be shared with the OS; copy it into the theme's folder"
                            ),
                        );
                    }
                    file => theme.handoff.image = Some(file),
                }
            }
        }
    }

    fn fonts(&mut self, theme: &mut Theme, t: &Table) {
        for item in &t.items {
            let path = join("fonts", &item.key);
            if !valid_name(&item.key) {
                let name = self.name("", &path);
                self.error(
                    item.key_pos,
                    format!("{name}: a font role's name may hold only lower-case letters, digits, `_` and `-`"),
                );
                continue;
            }
            let Kind::Table(spec) = &item.value.kind else {
                let name = self.name("", &path);
                self.expected(&name, "a table such as { file = \"fonts/x.ttf\", size = 18 }", &item.value);
                continue;
            };
            self.check_keys(spec, &path, &["file", "size"]);
            let mut font =
                theme.font(&item.key).cloned().unwrap_or(FontSpec { file: FileRef::Builtin("sans".into()), size: 16 });
            if let Some(file) = self.file(spec, &path, "file") {
                font.file = file;
            }
            if let Some(size) = self.int(spec, &path, "size", 4, 400) {
                font.size = size as u16;
            }
            theme.fonts.retain(|(n, _)| *n != item.key);
            theme.fonts.push((item.key.clone(), font));
        }
    }

    // --- Widgets ----------------------------------------------------------

    fn widget(&mut self, theme: &Theme, t: &Table, pos: Pos) -> Option<Widget> {
        const P: &str = "widget";
        let Some((kind, kind_pos)) = self.string(t, P, "type") else {
            if t.get("type").is_none() {
                self.error(pos, format!("{}: a widget needs a `type` ({})", self.name("", P), TYPES.join(", ")));
            }
            return None;
        };
        if !TYPES.contains(&kind) {
            let mut message = format!("{}: no widget type \"{kind}\"", self.name(P, "type"));
            match text::closest(kind, TYPES.iter().copied()) {
                Some(near) => message.push_str(&format!("; did you mean \"{near}\"?")),
                None => message.push_str(&format!("; there are {}", TYPES.join(", "))),
            }
            self.error(kind_pos, message);
            return None;
        }
        let own: &[&str] = match kind {
            "menu" => &["source", "style", "columns", "item", "badge", "scrollbar", "background", "border", "padding"],
            "label" => &["text", "font", "color", "align"],
            "image" => &["file", "opacity"],
            "rect" => &["fill", "border", "radius"],
            "countdown" => &["format", "font", "color", "align", "bar"],
            "clock" => &["format", "font", "color", "align"],
            "hints" => &["keys", "separator", "font", "color", "align"],
            "details" => &["fields", "font", "color", "align"],
            "snapshots" => &["style", "date_format", "row", "font", "color", "background", "border", "padding"],
            _ => &["font", "error", "warning", "background", "radius", "padding"],
        };
        let known: Vec<&str> = COMMON_KEYS.iter().chain(own).copied().collect();
        self.check_keys(t, P, &known);

        let kind = match kind {
            "menu" => WidgetKind::Menu(Box::new(self.menu(theme, t))),
            "label" => {
                let mut style = self.text(theme, t, "body", "text");
                match self.template(t, P, "text") {
                    Some(text) => style.text = text,
                    None if t.get("text").is_none() => self.warning(pos, "widget: a label without `text`".into()),
                    None => {}
                }
                WidgetKind::Label(style)
            }
            "image" => {
                let file = match self.file(t, P, "file") {
                    Some(file) => file,
                    None => {
                        if t.get("file").is_none() {
                            self.error(pos, format!("{}: an image needs a `file`", self.name("", P)));
                        }
                        return None;
                    }
                };
                WidgetKind::Image(ImageSpec { file, opacity: self.opacity(t, P, "opacity").unwrap_or(100) })
            }
            "rect" => {
                let mut rect = RectSpec { fill: self.paint(theme, t, P, "fill"), border: Border::default() };
                self.border(theme, t, P, "border", &mut rect.border);
                if let Some(radius) = self.int(t, P, "radius", 0, 1000) {
                    rect.border.radius = Some(radius);
                }
                WidgetKind::Rect(rect)
            }
            "countdown" => {
                let mut text = self.text(theme, t, "body", "accent");
                text.text = self.template(t, P, "format").unwrap_or_else(|| default_template(COUNTDOWN_FORMAT));
                let bar = self.table(t, P, "bar").map(|b| {
                    let path = join(P, "bar");
                    self.check_keys(b, &path, &["height", "color", "track", "radius"]);
                    BarSpec {
                        height: self.int(b, &path, "height", 1, 1000),
                        color: self.color_key(theme, b, &path, "color").unwrap_or_else(|| ColorSpec::palette("accent")),
                        track: self.color_key(theme, b, &path, "track"),
                        radius: self.int(b, &path, "radius", 0, 1000).unwrap_or(0),
                    }
                });
                let show_text = bar.is_none() || t.get("format").is_some();
                WidgetKind::Countdown(CountdownSpec { text, bar, show_text })
            }
            "clock" => {
                let mut text = self.text(theme, t, "small", "muted");
                text.text = self.template(t, P, "format").unwrap_or_else(|| default_template("{time}"));
                WidgetKind::Clock(text)
            }
            "hints" => WidgetKind::Hints(self.hints(theme, t)),
            "details" => WidgetKind::Details(self.details(theme, t)),
            "snapshots" => WidgetKind::Snapshots(self.snapshots(theme, t)),
            _ => WidgetKind::Message(self.message(theme, t)),
        };
        let mut widget = Widget::new(kind);
        let anchors = Anchor::NAMES;
        if let Some(anchor) = self.choice(t, P, "anchor", anchors) {
            widget.anchor = anchor;
        }
        if let Some(offset) = self.pair(t, P, "offset", false) {
            widget.offset = offset;
        }
        if let Some(size) = self.pair(t, P, "size", true) {
            widget.size = size;
        }
        for (key, out) in [("max_width", &mut widget.max_width), ("max_height", &mut widget.max_height)] {
            if let Some(value) = t.get(key) {
                let name = self.name(P, key);
                *out = self.length(value, &name, false);
            }
        }
        widget.at = format!("{}:{}", self.file, pos.line);
        Some(widget)
    }

    /// `font`, `color` and `align`, with their defaults.
    fn text(&mut self, theme: &Theme, t: &Table, font: &str, color: &str) -> TextSpec {
        const P: &str = "widget";
        let aligns = [("left", Align::Left), ("center", Align::Center), ("right", Align::Right)];
        TextSpec {
            text: Template::default(),
            font: self.font(theme, t, P, "font").unwrap_or_else(|| font.into()),
            color: self.color_key(theme, t, P, "color").unwrap_or_else(|| ColorSpec::palette(color)),
            align: self.choice(t, P, "align", &aligns),
        }
    }

    fn hints(&mut self, theme: &Theme, t: &Table) -> HintsSpec {
        const P: &str = "widget";
        let mut spec = HintsSpec {
            style: self.text(theme, t, "small", "muted"),
            keys: [HintKey::Select, HintKey::Action(Action::Boot), HintKey::Action(Action::Edit)]
                .into_iter()
                .chain([HintKey::Action(Action::Snapshots), HintKey::Action(Action::Log)])
                .chain([HintKey::Action(Action::Problems)])
                .collect(),
            separator: "   ".into(),
        };
        if let Some((separator, _)) = self.string(t, P, "separator") {
            spec.separator = separator.into();
        }
        if let Some(keys) = self.names(t, P, "keys") {
            let mut names: Vec<&str> = alloc::vec!["select"];
            names.extend(Action::ALL.iter().map(|(n, _)| *n));
            spec.keys = keys
                .into_iter()
                .filter_map(|(name, pos)| {
                    if name == "select" {
                        return Some(HintKey::Select);
                    }
                    if let Some(&(_, action)) = Action::ALL.iter().find(|(n, _)| *n == name) {
                        return Some(HintKey::Action(action));
                    }
                    let mut message = format!("{}: no key \"{name}\"", self.name(P, "keys"));
                    if let Some(near) = text::closest(name, names.iter().copied()) {
                        message.push_str(&format!("; did you mean \"{near}\"?"));
                    }
                    self.error(pos, message);
                    None
                })
                .collect();
        }
        spec
    }

    fn details(&mut self, theme: &Theme, t: &Table) -> DetailsSpec {
        const P: &str = "widget";
        let mut spec = DetailsSpec {
            style: self.text(theme, t, "mono", "muted"),
            fields: alloc::vec![DetailField::Path, DetailField::Cmdline],
        };
        if let Some(fields) = self.names(t, P, "fields") {
            let known = [
                ("path", DetailField::Path),
                ("cmdline", DetailField::Cmdline),
                ("version", DetailField::Version),
                ("id", DetailField::Id),
                ("title", DetailField::Title),
            ];
            spec.fields = fields
                .into_iter()
                .filter_map(|(name, pos)| match known.iter().find(|(n, _)| *n == name) {
                    Some(&(_, field)) => Some(field),
                    None => {
                        let message = format!(
                            "{}: no field \"{name}\" (there are path, cmdline, version, id, title)",
                            self.name(P, "fields")
                        );
                        self.error(pos, message);
                        None
                    }
                })
                .collect();
        }
        spec
    }

    fn snapshots(&mut self, theme: &Theme, t: &Table) -> SnapshotsSpec {
        const P: &str = "widget";
        let mut spec = SnapshotsSpec::default();
        let styles = [("overlay", SnapshotStyle::Overlay), ("panel", SnapshotStyle::Panel)];
        if let Some(style) = self.choice(t, P, "style", &styles) {
            spec.style = style;
        }
        if let Some((format, pos)) = self.string(t, P, "date_format") {
            if format.is_empty() || format.len() > 64 {
                self.error(pos, format!("{}: expected 1 to 64 bytes", self.name(P, "date_format")));
            } else {
                spec.date_format = format.into();
            }
        }
        if let Some(font) = self.font(theme, t, P, "font") {
            spec.font = font;
        }
        if let Some(color) = self.color_key(theme, t, P, "color") {
            spec.color = color;
        }
        if let Some(background) = self.paint(theme, t, P, "background") {
            spec.background = background;
        }
        let mut border = Border::default();
        self.border(theme, t, P, "border", &mut border);
        spec.border = border.or(&spec.border);
        if let Some(padding) = self.int(t, P, "padding", 0, 200) {
            spec.padding = padding;
        }
        if let Some(row) = self.table(t, P, "row") {
            let path = join(P, "row");
            self.check_keys(row, &path, &["selected", "disabled"]);
            for (key, out) in [("selected", &mut spec.selected), ("disabled", &mut spec.disabled)] {
                if let Some(state) = self.table(row, &path, key) {
                    let path = join(&path, key);
                    self.check_keys(state, &path, &["background", "text"]);
                    if let Some(c) = self.color_key(theme, state, &path, "background") {
                        out.background = Some(c);
                    }
                    if let Some(c) = self.color_key(theme, state, &path, "text") {
                        out.text = Some(c);
                    }
                }
            }
        }
        spec
    }

    fn message(&mut self, theme: &Theme, t: &Table) -> MessageSpec {
        const P: &str = "widget";
        MessageSpec {
            font: self.font(theme, t, P, "font").unwrap_or_else(|| "body".into()),
            error: self.color_key(theme, t, P, "error").unwrap_or_else(|| ColorSpec::palette("error")),
            warning: self.color_key(theme, t, P, "warning").unwrap_or_else(|| ColorSpec::palette("warning")),
            background: Some(
                self.paint(theme, t, P, "background").unwrap_or(Paint::Solid(ColorSpec::palette("surface"))),
            ),
            radius: self.int(t, P, "radius", 0, 1000).unwrap_or(10),
            padding: self.int(t, P, "padding", 0, 200).unwrap_or(14),
        }
    }

    /// An array of strings, each with its position.
    fn names<'t>(&mut self, t: &'t Table, path: &str, key: &str) -> Option<Vec<(&'t str, Pos)>> {
        let value = t.get(key)?;
        let name = self.name(path, key);
        let Kind::Array(array) = &value.kind else {
            self.expected(&name, "an array of strings", value);
            return None;
        };
        let mut out = Vec::new();
        for item in &array.items {
            match &item.kind {
                Kind::String(s) => out.push((s.as_str(), item.pos)),
                _ => self.expected(&name, "a string", item),
            }
        }
        Some(out)
    }

    fn menu(&mut self, theme: &Theme, t: &Table) -> MenuSpec {
        const P: &str = "widget";
        let mut menu = MenuSpec::default();
        if let Some(source) = self.choice(t, P, "source", &[("entries", Source::Entries), ("tools", Source::Tools)]) {
            menu.source = source;
        }
        if let Some((style, pos)) = self.string(t, P, "style") {
            match style {
                "list" => menu.style = Style::List,
                "grid" => menu.style = Style::Grid,
                "carousel" => {
                    menu.style = Style::Grid;
                    self.warning(pos, "widget.style: \"carousel\" comes after 1.0; drawn as \"grid\"".into());
                }
                other => {
                    let message = format!("widget.style: expected \"list\" or \"grid\", found \"{other}\"");
                    self.error(pos, message);
                }
            }
        }
        if let Some(value) = t.get("columns") {
            match value.kind {
                Kind::String(ref s) if s == "auto" => menu.columns = None,
                Kind::Integer(n @ 1..=64) => menu.columns = Some(n as u16),
                _ => self.error(value.pos, "widget.columns: expected \"auto\" or 1 to 64".into()),
            }
        }
        menu.background = self.paint(theme, t, P, "background");
        let mut border = Border::default();
        self.border(theme, t, P, "border", &mut border);
        menu.border = border;
        menu.padding = self.int(t, P, "padding", 0, 500).unwrap_or(0);
        if let Some(item) = self.table(t, P, "item") {
            let path = "widget.item";
            self.check_keys(item, path, ITEM_KEYS);
            let spec = &mut menu.item;
            spec.width = self.int(item, path, "width", 1, 4000);
            spec.height = self.int(item, path, "height", 1, 4000);
            spec.icon_size = self.int(item, path, "icon_size", 0, 1024);
            let labels = [
                ("below", LabelPos::Below),
                ("right", LabelPos::Right),
                ("hidden", LabelPos::Hidden),
                ("selected-only", LabelPos::SelectedOnly),
            ];
            spec.label = self.choice(item, path, "label", &labels);
            spec.spacing = self.int(item, path, "spacing", 0, 1000);
            spec.padding = self.int(item, path, "padding", 0, 1000);
            spec.indent = self.int(item, path, "indent", 0, 1000);
            for (key, out) in
                [("normal", &mut menu.normal), ("selected", &mut menu.selected), ("disabled", &mut menu.disabled)]
            {
                if let Some(state) = self.table(item, path, key) {
                    *out = self.item_style(theme, state, &join(path, key));
                }
            }
        }
        if let Some(badge) = self.table(t, P, "badge") {
            let path = "widget.badge";
            self.check_keys(badge, path, &["font", "text", "background"]);
            menu.badge = BadgeSpec {
                font: self.font(theme, badge, path, "font"),
                text: self.color_key(theme, badge, path, "text"),
                background: self.paint(theme, badge, path, "background"),
            };
        }
        if let Some(bar) = self.table(t, P, "scrollbar") {
            let path = "widget.scrollbar";
            self.check_keys(bar, path, &["visible", "color", "track", "width"]);
            let options = [("auto", Visibility::Auto), ("always", Visibility::Always), ("never", Visibility::Never)];
            menu.scrollbar = ScrollbarSpec {
                visible: self.choice(bar, path, "visible", &options).unwrap_or_default(),
                color: self.color_key(theme, bar, path, "color"),
                track: self.color_key(theme, bar, path, "track"),
                width: self.int(bar, path, "width", 1, 100),
            };
        }
        menu
    }

    fn item_style(&mut self, theme: &Theme, t: &Table, path: &str) -> ItemStyle {
        self.check_keys(t, path, STATE_KEYS);
        let mut style = ItemStyle {
            background: self.paint(theme, t, path, "background"),
            text: self.color_key(theme, t, path, "text"),
            subtitle: self.color_key(theme, t, path, "subtitle"),
            font: self.font(theme, t, path, "font"),
            icon_scale: self.factor(t, path, "icon_scale"),
            ..ItemStyle::default()
        };
        self.border(theme, t, path, "border", &mut style.border);
        style
    }
}

fn default_template(text: &str) -> Template {
    Template::parse(text).unwrap_or_else(|_| Template::literal(text))
}

/// Palette and font names: what a `$reference` can name.
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// `"50%"`, `"100% - 96"`, `"10%+4"`: the percentage and the pixels.
fn parse_percent(text: &str) -> Option<(i32, i32)> {
    let (percent, rest) = text.split_once('%')?;
    let percent: i32 = percent.trim().parse().ok().filter(|p: &i32| (-1000..=1000).contains(p))?;
    let rest = rest.trim();
    if rest.is_empty() {
        return Some((percent, 0));
    }
    let (sign, px) = if let Some(px) = rest.strip_prefix('+') { (1, px) } else { (-1, rest.strip_prefix('-')?) };
    let px: i32 = px.trim().parse().ok().filter(|p: &i32| (0..=100_000).contains(p))?;
    Some((percent, sign * px))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentages() {
        assert_eq!(parse_percent("50%"), Some((50, 0)));
        assert_eq!(parse_percent("100% - 96"), Some((100, -96)));
        assert_eq!(parse_percent("10%+4"), Some((10, 4)));
        for bad in ["50", "%", "x%", "50% 4", "50% - -4", "50% * 2", "5000%"] {
            assert_eq!(parse_percent(bad), None, "{bad}");
        }
    }
}
