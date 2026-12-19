//! A theme made ready to draw: colours resolved against the palette, fonts
//! loaded, images decoded, an icon found for every entry, and each widget
//! turned into what the renderer needs. Everything that reads a file
//! happens here, once, when the UI starts.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use catnip_core::diag::Problem;
use catnip_core::entry::{Entry, EntryKind};
use catnip_core::key::Action;
use catnip_core::menu::Menu;
use catnip_core::present;
use log::warn;

use crate::assets;
use crate::canvas::Gradient;
use crate::color::Color;
use crate::files::{FileError, Files};
use crate::font::{Face, Font, FontId, Fonts};
use crate::geom::Rect;
use crate::image::{self, Fit, Image};
use crate::layout::{self, Arrangement, Slot};
use crate::template::{Template, Var};
use crate::theme::{
    self, Align, Anchor, Background, Border, ColorSpec, DetailField, FileRef, HintKey, ItemStyle, LabelPos, Length,
    MenuSpec, Paint, SnapshotStyle, SnapshotsSpec, Source, Style, Theme, Visibility, WidgetKind,
};

use super::place::Pick;
use super::{Env, Time};

/// The largest image or icon file read.
const MAX_IMAGE: usize = 16 << 20;
/// The largest font file read: a CJK font is large.
const MAX_FONT: usize = 32 << 20;
/// Where shared icons live (DESIGN.md, Icons).
pub(super) const ICON_DIR: &str = "/EFI/catnip/icons";
/// What an unknown palette name draws in: readable on dark and light.
const FALLBACK: Color = Color::hex(0xcdd6f4);

/// A resolved [`Paint`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fill {
    Solid(Color),
    Linear { from: Color, to: Color, angle: i32 },
}

/// The palette, every reference followed.
#[derive(Debug, Clone, Default)]
pub(super) struct Colors(Vec<(String, Color)>);

impl Colors {
    fn new(theme: &Theme) -> Self {
        let mut out: Vec<(String, Color)> = Vec::new();
        for (name, _) in &theme.palette {
            if out.iter().any(|(n, _)| n == name) {
                continue;
            }
            let color = resolve(theme, &ColorSpec::palette(name), 0);
            out.push((name.clone(), color));
        }
        Self(out)
    }

    pub(super) fn named(&self, name: &str) -> Color {
        self.0.iter().find(|(n, _)| n == name).map_or(FALLBACK, |&(_, c)| c)
    }

    pub(super) fn get(&self, spec: &ColorSpec) -> Color {
        match spec {
            ColorSpec::Literal(c) => *c,
            ColorSpec::Ref { name, opacity } => self.named(name).with_opacity(*opacity),
        }
    }

    pub(super) fn fill(&self, paint: &Paint) -> Fill {
        match paint {
            Paint::Solid(c) => Fill::Solid(self.get(c)),
            Paint::Linear { from, to, angle } => Fill::Linear { from: self.get(from), to: self.get(to), angle: *angle },
        }
    }
}

/// Halfway between two colours.
fn mix(a: Color, b: Color) -> Color {
    let m = |x: u8, y: u8| ((u16::from(x) + u16::from(y)) / 2) as u8;
    Color::rgba(m(a.r, b.r), m(a.g, b.g), m(a.b, b.b), m(a.a, b.a))
}

/// `top` drawn over the opaque `below`: opaque.
pub(super) fn over(top: Color, below: Color) -> Color {
    let a = u16::from(top.a);
    let c = |t: u8, b: u8| ((u16::from(t) * a + u16::from(b) * (255 - a) + 127) / 255) as u8;
    Color::rgb(c(top.r, below.r), c(top.g, below.g), c(top.b, below.b))
}

/// A theme's colour, its palette references followed.
pub(crate) fn colour_of(theme: &Theme, spec: &ColorSpec) -> Color {
    resolve(theme, spec, 0)
}

/// A palette reference followed to a colour. The loader refuses loops;
/// the depth limit is for themes built by hand in code.
fn resolve(theme: &Theme, spec: &ColorSpec, depth: u32) -> Color {
    match spec {
        ColorSpec::Literal(c) => *c,
        ColorSpec::Ref { name, opacity } => {
            let color = match theme.palette(name) {
                Some(next) if depth < 8 => resolve(theme, next, depth + 1),
                _ => FALLBACK,
            };
            color.with_opacity(*opacity)
        }
    }
}

/// The colours of the full-screen views (editor, log, problems, error),
/// which every theme has: the built-in palette is under each one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pal {
    pub text: Color,
    pub strong: Color,
    pub muted: Color,
    pub accent: Color,
    pub on_accent: Color,
    pub name: Color,
    pub warning: Color,
    pub error: Color,
    pub good: Color,
    pub surface: Color,
    pub border: Color,
}

impl Pal {
    fn new(colors: &Colors) -> Self {
        let c = |name| colors.named(name);
        Self {
            text: c("text"),
            strong: c("strong"),
            muted: c("muted"),
            accent: c("accent"),
            on_accent: c("on_accent"),
            name: c("name"),
            warning: c("warning"),
            error: c("error"),
            good: c("good"),
            surface: c("surface"),
            border: c("border"),
        }
    }
}

/// The font roles every theme has, and the theme's own.
#[derive(Debug, Clone)]
pub(super) struct Faces {
    pub body: Face,
    pub bold: Face,
    pub title: Face,
    pub small: Face,
    pub mono: Face,
    roles: Vec<(String, Face)>,
}

impl Faces {
    pub(super) fn role(&self, name: &str) -> Face {
        self.roles.iter().find(|(n, _)| n == name).map_or(self.body, |&(_, f)| f)
    }
}

/// The screen's background.
#[derive(Debug, Clone)]
pub(super) struct Backdrop {
    pub fill: Fill,
    /// Fitted to the screen.
    pub image: Option<Image>,
    pub overlay: Option<Fill>,
}

impl Backdrop {
    /// One opaque colour for what the background is, for a card that
    /// must hide what is under it: the fill, or a gradient's middle.
    pub(super) fn tone(&self) -> Color {
        let color = match self.fill {
            Fill::Solid(c) => c,
            Fill::Linear { from, to, .. } => mix(from, to),
        };
        over(color, Color::BLACK)
    }

    /// The background as one opaque gradient, if that is all it is: then
    /// translucent panels over it take [`crate::Canvas::fill_rounded_over`]'s
    /// fast path.
    pub(super) fn gradient(&self, area: Rect) -> Option<Gradient> {
        if self.image.is_some() || self.overlay.is_some() {
            return None;
        }
        let (from, to, angle) = match self.fill {
            Fill::Solid(c) => (c, c, 90),
            Fill::Linear { from, to, angle } => (from, to, angle),
        };
        (from.is_opaque() && to.is_opaque()).then_some(Gradient { area, from, to, angle })
    }
}

/// Text in one face and colour.
#[derive(Debug, Clone, Copy)]
pub(super) struct Ink {
    pub face: Face,
    pub color: Color,
    /// As the widget's anchor, unless the theme says.
    pub align: Option<Align>,
}

/// What a text widget shows.
#[derive(Debug, Clone)]
pub(super) enum Content {
    Template(Template),
    Hints { keys: Vec<HintKey>, separator: String },
    Details { fields: Vec<DetailField> },
}

impl Content {
    /// Whether it can change once drawn.
    fn changes(&self) -> bool {
        match self {
            Self::Template(t) => t.depends().any(),
            Self::Hints { .. } | Self::Details { .. } => true,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Bar {
    /// Physical pixels; `None`: the widget's height, or what is left under the text.
    pub height: Option<i32>,
    pub color: Color,
    pub track: Option<Color>,
    pub radius: i32,
}

/// A border's width and colour, physical pixels.
#[derive(Debug, Clone, Copy)]
pub(super) struct Line {
    pub width: i32,
    pub color: Color,
}

#[derive(Debug, Clone)]
pub(super) enum Kind {
    /// An index into [`Scene::menus`].
    Menu(usize),
    Text {
        content: Content,
        ink: Ink,
    },
    Countdown {
        format: Template,
        ink: Option<Ink>,
        bar: Option<Bar>,
    },
    Message {
        face: Face,
        error: Color,
        warning: Color,
        background: Option<Fill>,
        radius: i32,
        padding: i32,
    },
    Image {
        image: Image,
        scaled: Option<Image>,
        opacity: u8,
    },
    Rect {
        fill: Option<Fill>,
        line: Option<Line>,
        radius: i32,
    },
}

/// The snapshot list's card, resolved from the theme's `snapshots`
/// widget, or the defaults when it has none.
#[derive(Debug, Clone)]
pub(super) struct SnapshotLook {
    /// The menu screen is dimmed under the card.
    pub dim: bool,
    pub anchor: Anchor,
    pub offset: [Length; 2],
    /// `Auto`: as wide as fits up to a limit, as tall as the rows need.
    pub size: [Length; 2],
    pub max_width: Option<Length>,
    pub max_height: Option<Length>,
    pub date_format: String,
    pub face: Face,
    /// The palette with the widget's colours in the roles the grid uses:
    /// `text`, `muted` (disabled), `accent` and `on_accent` (selected).
    pub pal: Pal,
    pub background: Fill,
    pub line: Option<Line>,
    pub radius: i32,
    /// Physical pixels.
    pub padding: i32,
}

impl SnapshotLook {
    /// A stand-in until the theme is read.
    fn plain(pal: Pal, face: Face) -> Self {
        Self {
            dim: true,
            anchor: Anchor::Center,
            offset: [Length::Px(0); 2],
            size: [Length::Auto; 2],
            max_width: None,
            max_height: None,
            date_format: String::new(),
            face,
            pal,
            background: Fill::Solid(pal.surface),
            line: None,
            radius: 0,
            padding: 0,
        }
    }
}

/// One widget, ready to place and draw.
#[derive(Debug, Clone)]
pub(super) struct Widget {
    pub kind: Kind,
    pub anchor: Anchor,
    pub offset: [Length; 2],
    pub size: [Length; 2],
    pub max_width: Option<Length>,
    pub max_height: Option<Length>,
    pub at: String,
    /// Where it is, once placed.
    pub rect: Rect,
    /// Drawn over the base layer each time it changes, rather than into it.
    pub live: bool,
    /// What it showed last, to redraw only when that changes.
    pub memo: String,
}

/// An item's colours, font and border in one state.
#[derive(Debug, Clone, Copy)]
pub(super) struct ItemLook {
    pub background: Option<Fill>,
    pub line: Option<Line>,
    pub radius: i32,
    pub text: Color,
    pub subtitle: Color,
    pub face: Face,
    /// Percent of the icon size.
    pub icon_scale: u16,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct BadgeLook {
    pub face: Face,
    pub text: Option<Color>,
    pub background: Option<Fill>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct ScrollLook {
    pub visible: Visibility,
    pub color: Color,
    pub track: Color,
    pub width: i32,
}

/// A menu widget: its items' look, and once placed, where they are.
#[derive(Debug, Clone)]
pub(super) struct MenuBox {
    pub style: Style,
    pub source: Source,
    pub columns: Option<u16>,
    /// Physical pixels from here on.
    pub icon: i32,
    pub label: LabelPos,
    /// A grid tile's width; a list row is as wide as the menu.
    pub item_w: i32,
    pub item_h: i32,
    pub spacing: i32,
    pub pad: i32,
    pub indent: i32,
    pub gap: i32,
    pub normal: ItemLook,
    pub selected: ItemLook,
    pub disabled: ItemLook,
    pub badge: BadgeLook,
    pub bar: ScrollLook,
    pub panel: Option<Fill>,
    pub line: Option<Line>,
    pub radius: i32,
    pub padding: i32,
    /// Placed: the widget's rectangle, the items' viewport in it, the
    /// slots, where each goes before scrolling, and the scroll offset.
    pub rect: Rect,
    pub view: Rect,
    pub slots: Vec<Slot>,
    pub arrangement: Arrangement,
    pub scroll: i32,
    pub scrollbar: Option<Rect>,
    /// The panel is drawn with the items: a live widget lies under it.
    pub panel_live: bool,
}

impl MenuBox {
    pub(super) fn layout(&self) -> MenuStyle {
        match self.style {
            Style::List => MenuStyle::List(layout::List { item_height: self.item_h, spacing: self.spacing }),
            Style::Grid => MenuStyle::Grid(layout::Grid {
                item_width: self.item_w,
                item_height: self.item_h,
                spacing: self.spacing,
                columns: self.columns,
            }),
        }
    }

    pub(super) fn slot_of(&self, entry: usize) -> Option<usize> {
        self.slots.iter().position(|&s| s == Slot::Entry(entry))
    }

    /// An item's rectangle on the screen, scrolled.
    pub(super) fn item_rect(&self, slot: usize) -> Rect {
        let r = self.arrangement.rects.get(slot).copied().unwrap_or_default();
        Rect::new(self.view.x + r.x, self.view.y + r.y - self.scroll, r.w, r.h)
    }

    /// The scroll offset that shows `entry`, if it is in this menu.
    pub(super) fn scroll_for(&self, entry: usize) -> Option<i32> {
        let slot = self.slot_of(entry)?;
        Some(self.arrangement.scroll_to(slot, self.view.h, self.scroll))
    }

    /// What changes when it scrolls: the items and the scrollbar.
    pub(super) fn scrolling_area(&self) -> Rect {
        self.scrollbar.map_or(self.view, |bar| self.view.union(&bar))
    }
}

/// [`layout::MenuLayout`] by value.
#[derive(Debug, Clone, Copy)]
pub(super) enum MenuStyle {
    List(layout::List),
    Grid(layout::Grid),
}

impl MenuStyle {
    pub(super) fn get(&self) -> &dyn layout::MenuLayout {
        match self {
            Self::List(l) => l,
            Self::Grid(g) => g,
        }
    }
}

/// Icons, decoded once and scaled once per size.
#[derive(Debug, Default)]
pub(super) struct Icons {
    /// Where each came from, and the image if it decoded.
    sources: Vec<(String, Option<Image>)>,
    /// For each entry, its source.
    entries: Vec<Option<usize>>,
    scaled: Vec<(usize, u32, Image)>,
}

impl Icons {
    /// The icon of entry `index` at `px` pixels square.
    pub(super) fn get(&mut self, index: usize, px: u32) -> Option<&Image> {
        let source = (*self.entries.get(index)?)?;
        if let Some(i) = self.scaled.iter().position(|&(s, p, _)| s == source && p == px) {
            return Some(&self.scaled[i].2);
        }
        let image = self.sources[source].1.as_ref()?.fit(px.max(1), px.max(1), Fit::Contain).ok()?;
        self.scaled.push((source, px, image));
        self.scaled.last().map(|(_, _, image)| image)
    }

    /// Where entry `index`'s icon comes from.
    #[cfg(test)]
    pub(super) fn source(&self, index: usize) -> Option<&str> {
        let source = (*self.entries.get(index)?)?;
        Some(&self.sources[source].0)
    }

    /// Finds each entry's icon: the entry's own `icon`, then its OS ids,
    /// then a generic one; each name in the theme's icon folders, then
    /// the shared one, then among the built-in icons (DESIGN.md, Icons).
    fn find(entries: &[Entry], dirs: &[String], files: &dyn Files) -> Self {
        let mut icons = Self::default();
        // Paths already tried and not there.
        let mut missing: Vec<String> = Vec::new();
        for entry in entries {
            let mut names: Vec<&str> = Vec::new();
            names.extend(entry.icon.as_deref());
            names.extend(entry.os_ids.iter().map(String::as_str));
            names.push(generic(entry));
            let mut found = None;
            'names: for name in names {
                for dir in dirs.iter().map(String::as_str).chain([ICON_DIR]) {
                    let path = format!("{dir}/{name}.png");
                    if let Some(i) = icons.sources.iter().position(|(p, _)| *p == path) {
                        found = Some(i);
                        break 'names;
                    }
                    if missing.contains(&path) {
                        continue;
                    }
                    match files.read(&path, MAX_IMAGE) {
                        Ok(bytes) => {
                            let image =
                                image::decode(&bytes).inspect_err(|e| warn!("icon {path} cannot be used: {e}")).ok();
                            icons.sources.push((path, image));
                            found = Some(icons.sources.len() - 1);
                            break 'names;
                        }
                        Err(FileError::NotFound) => missing.push(path),
                        Err(e) => {
                            warn!("icon {path} cannot be read: {e}");
                            missing.push(path);
                        }
                    }
                }
                if let Some(bytes) = assets::icon(name) {
                    let key = format!("@icons/{name}");
                    if let Some(i) = icons.sources.iter().position(|(p, _)| *p == key) {
                        found = Some(i);
                    } else {
                        icons.sources.push((key, image::decode(bytes).ok()));
                        found = Some(icons.sources.len() - 1);
                    }
                    break;
                }
            }
            icons.entries.push(found);
        }
        icons
    }
}

/// The last name in an entry's icon chain.
fn generic(entry: &Entry) -> &'static str {
    match entry.kind {
        EntryKind::Linux { .. } | EntryKind::Uki { .. } => "generic-linux",
        EntryKind::FirmwareSetup => "fw-setup",
        EntryKind::Reboot => "reboot",
        EntryKind::Shutdown => "shutdown",
        EntryKind::Efi { .. } => "generic-efi",
    }
}

/// Everything the menu screen and the full-screen views draw with.
#[derive(Debug)]
pub(super) struct Scene {
    pub fonts: Fonts,
    pub faces: Faces,
    pub colors: Colors,
    pub pal: Pal,
    /// Thousandths: 1500 is 1.5x.
    pub scale: u32,
    pub screen: Rect,
    pub backdrop: Backdrop,
    pub widgets: Vec<Widget>,
    pub menus: Vec<MenuBox>,
    pub icons: Icons,
    pub env: Env,
    pub clock: Option<fn() -> Option<Time>>,
    /// Widgets placed for this menu (entries and banner).
    pub placed: bool,
    pub snapshots: SnapshotLook,
}

/// A file a theme names, read whole.
fn read(file: &FileRef, files: &dyn Files, max: usize) -> Result<Vec<u8>, String> {
    match file {
        FileRef::Builtin(name) => assets::builtin(name)
            .map(<[u8]>::to_vec)
            .ok_or_else(|| format!("there is no built-in file @{name} ({})", assets::BUILTIN_NAMES)),
        FileRef::Esp(path) => files.read(path, max).map_err(|e| match e {
            FileError::TooLarge => format!("larger than {} MiB", max >> 20),
            e => e.to_string(),
        }),
    }
}

impl Scene {
    /// Loads what `theme` uses. What fails is replaced or left out, with a
    /// problem saying so in `problems`.
    pub(super) fn new(
        theme: &Theme,
        screen: Rect,
        scale: u32,
        files: &dyn Files,
        entries: &[Entry],
        problems: &mut Vec<Problem>,
    ) -> Result<Self, super::GuiError> {
        let colors = Colors::new(theme);
        let (fonts, faces) = load_fonts(theme, scale, files, problems)?;
        let pal = Pal::new(&colors);
        let snapshots = SnapshotLook::plain(pal, faces.mono);
        let mut scene = Self {
            fonts,
            faces,
            pal,
            colors,
            scale,
            screen,
            backdrop: Backdrop { fill: Fill::Solid(Color::BLACK), image: None, overlay: None },
            widgets: Vec::new(),
            menus: Vec::new(),
            icons: Icons::default(),
            env: Env::default(),
            clock: None,
            placed: false,
            snapshots,
        };
        scene.backdrop = scene.backdrop(&theme.background, files, problems);
        scene.snapshots = scene.snapshot_look(theme);
        let mut sources: Vec<Source> = Vec::new();
        for spec in &theme.widgets {
            let kind = match &spec.kind {
                WidgetKind::Menu(menu) => {
                    // An entry is in one menu: a second menu of the same
                    // source would show the same items.
                    if sources.contains(&menu.source) {
                        warn!("{}: a second menu of the same source is left out", spec.at);
                        continue;
                    }
                    sources.push(menu.source);
                    scene.menus.push(scene.menu_box(menu));
                    Kind::Menu(scene.menus.len() - 1)
                }
                WidgetKind::Label(t) | WidgetKind::Clock(t) => {
                    Kind::Text { content: Content::Template(t.text.clone()), ink: scene.ink(t) }
                }
                WidgetKind::Hints(h) => Kind::Text {
                    content: Content::Hints { keys: h.keys.clone(), separator: h.separator.clone() },
                    ink: scene.ink(&h.style),
                },
                WidgetKind::Details(d) => {
                    Kind::Text { content: Content::Details { fields: d.fields.clone() }, ink: scene.ink(&d.style) }
                }
                WidgetKind::Countdown(c) => Kind::Countdown {
                    format: c.text.text.clone(),
                    ink: c.show_text.then(|| scene.ink(&c.text)),
                    bar: c.bar.as_ref().map(|b| Bar {
                        height: b.height.map(|h| scene.s(h).max(1)),
                        color: scene.colors.get(&b.color),
                        track: b.track.as_ref().map(|t| scene.colors.get(t)),
                        radius: scene.s(b.radius),
                    }),
                },
                WidgetKind::Message(m) => Kind::Message {
                    face: scene.faces.role(&m.font),
                    error: scene.colors.get(&m.error),
                    warning: scene.colors.get(&m.warning),
                    background: m.background.as_ref().map(|p| scene.colors.fill(p)),
                    radius: scene.s(m.radius),
                    padding: scene.s(m.padding),
                },
                WidgetKind::Image(i) => match read(&i.file, files, MAX_IMAGE)
                    .and_then(|bytes| image::decode(&bytes).map_err(|e| e.to_string()))
                {
                    Ok(image) => Kind::Image { image, scaled: None, opacity: (u32::from(i.opacity) * 255 / 100) as u8 },
                    Err(why) => {
                        warn!("{}: {}: {why}", spec.at, i.file);
                        problems.push(Problem::warning(
                            &i.file.to_string(),
                            None,
                            format!("cannot be used as an image ({why}); the theme's image widget is left out"),
                        ));
                        continue;
                    }
                },
                WidgetKind::Rect(r) => Kind::Rect {
                    fill: r.fill.as_ref().map(|p| scene.colors.fill(p)),
                    line: scene.line(&r.border),
                    radius: scene.s(r.border.radius.unwrap_or(0)),
                },
                // Drawn only while the list is open: see `Scene::snapshots`.
                WidgetKind::Snapshots(_) => continue,
            };
            scene.widgets.push(Widget {
                kind,
                anchor: spec.anchor,
                offset: spec.offset,
                size: spec.size,
                max_width: spec.max_width,
                max_height: spec.max_height,
                at: spec.at.clone(),
                rect: Rect::default(),
                live: false,
                memo: String::new(),
            });
        }
        // Problems must show somewhere: a theme without a banner gets one.
        if !theme.widgets.iter().any(|w| matches!(w.kind, WidgetKind::Message(_))) {
            scene.widgets.push(Widget {
                kind: Kind::Message {
                    face: scene.faces.body,
                    error: scene.pal.error,
                    warning: scene.pal.warning,
                    background: Some(Fill::Solid(scene.pal.surface)),
                    radius: scene.s(10),
                    padding: scene.s(14),
                },
                anchor: Anchor::Top,
                offset: [Length::Px(0), Length::Px(16)],
                size: [Length::Percent { percent: 100, px: -64 }, Length::Auto],
                max_width: Some(Length::Px(1100)),
                max_height: None,
                at: "(added: the theme has no message widget)".into(),
                rect: Rect::default(),
                live: false,
                memo: String::new(),
            });
        }
        let mut dirs = theme.icon_dirs.clone();
        dirs.retain(|d| !d.is_empty());
        if scene.menus.iter().any(|m| m.icon > 0) {
            scene.icons = Icons::find(entries, &dirs, files);
        }
        Ok(scene)
    }

    /// Logical to physical pixels.
    pub(super) fn s(&self, logical: i32) -> i32 {
        layout::px(logical, self.scale)
    }

    /// The snapshot list's look: the theme's first `snapshots` widget, or
    /// the defaults.
    fn snapshot_look(&self, theme: &Theme) -> SnapshotLook {
        let fallback = SnapshotsSpec::default();
        let (widget, spec) = match theme.snapshots() {
            Some((w, spec)) => (Some(w), spec),
            None => (None, &fallback),
        };
        let c = |spec: &Option<theme::ColorSpec>, or: Color| spec.as_ref().map_or(or, |c| self.colors.get(c));
        let text = self.colors.get(&spec.color);
        let mut pal = self.pal;
        pal.text = text;
        pal.strong = text;
        pal.muted = c(&spec.disabled.text, self.pal.muted);
        pal.accent = c(&spec.selected.background, self.pal.accent);
        pal.on_accent = c(&spec.selected.text, self.pal.on_accent);
        let size = widget.map_or([Length::Auto; 2], |w| w.size);
        SnapshotLook {
            dim: spec.style == SnapshotStyle::Overlay,
            anchor: widget.map_or(Anchor::Center, |w| w.anchor),
            offset: widget.map_or([Length::Px(0); 2], |w| w.offset),
            size,
            max_width: widget.and_then(|w| w.max_width),
            max_height: widget.and_then(|w| w.max_height),
            date_format: spec.date_format.clone(),
            face: self.faces.role(&spec.font),
            pal,
            background: self.colors.fill(&spec.background),
            line: self.line(&spec.border),
            radius: self.s(spec.border.radius.unwrap_or(0)),
            padding: self.s(spec.padding),
        }
    }

    fn ink(&self, t: &theme::TextSpec) -> Ink {
        Ink { face: self.faces.role(&t.font), color: self.colors.get(&t.color), align: t.align }
    }

    /// A border, if it draws one: a width or a colour set.
    fn line(&self, border: &Border) -> Option<Line> {
        if border.width.is_none() && border.color.is_none() {
            return None;
        }
        let width = self.s(border.width.unwrap_or(1)).max(i32::from(border.width.unwrap_or(1) > 0));
        let color = border.color.as_ref().map_or(self.pal.border, |c| self.colors.get(c));
        (width > 0).then_some(Line { width, color })
    }

    fn backdrop(&self, bg: &Background, files: &dyn Files, problems: &mut Vec<Problem>) -> Backdrop {
        let image = bg.image.as_ref().and_then(|file| {
            let screen = self.screen;
            match read(file, files, MAX_IMAGE).and_then(|bytes| {
                image::decode(&bytes)
                    .and_then(|i| i.fit(screen.w as u32, screen.h as u32, bg.fit))
                    .map_err(|e| e.to_string())
            }) {
                Ok(image) => Some(image),
                Err(why) => {
                    warn!("background.image {file}: {why}");
                    problems.push(Problem::warning(
                        &file.to_string(),
                        None,
                        format!("cannot be used as the background ({why}); the background colour shows alone"),
                    ));
                    None
                }
            }
        });
        // The overlay tints the image; with no image it would only be a
        // second colour over the first.
        let overlay = image.as_ref().and(bg.overlay.as_ref()).map(|p| self.colors.fill(p));
        Backdrop { fill: self.colors.fill(&bg.color), image, overlay }
    }

    fn item_look(&self, style: &ItemStyle, base_face: Face) -> ItemLook {
        ItemLook {
            background: style.background.as_ref().map(|p| self.colors.fill(p)),
            line: self.line(&style.border),
            radius: self.s(style.border.radius.unwrap_or(0)),
            text: style.text.as_ref().map_or(self.pal.text, |c| self.colors.get(c)),
            subtitle: style.subtitle.as_ref().map_or(self.pal.muted, |c| self.colors.get(c)),
            face: style.font.as_deref().map_or(base_face, |f| self.faces.role(f)),
            icon_scale: style.icon_scale.unwrap_or(100).clamp(10, 400),
        }
    }

    fn menu_box(&self, spec: &MenuSpec) -> MenuBox {
        let grid = spec.style == Style::Grid;
        let item = &spec.item;
        let icon = self.s(item.icon_size.unwrap_or(if grid { 96 } else { 0 })).max(0);
        let label = item.label.unwrap_or(if grid { LabelPos::Below } else { LabelPos::Right });
        let pad = self.s(item.padding.unwrap_or(if grid { 12 } else { 16 })).max(0);
        let spacing = self.s(item.spacing.unwrap_or(if grid { 16 } else { 0 })).max(0);
        let indent = self.s(item.indent.unwrap_or(if grid { 0 } else { 26 })).max(0);
        let gap = self.s(if grid { 8 } else { 12 });
        let (normal, selected, disabled) = defaults(spec.style);
        let normal = self.item_look(&spec.normal.or(&normal), self.faces.body);
        let selected = self.item_look(&spec.selected.or(&selected), self.faces.bold);
        let disabled = self.item_look(&spec.disabled.or(&disabled), self.faces.body);
        let line_h = |face: Face| self.fonts.metrics(face).height();
        let text_h = line_h(normal.face).max(line_h(selected.face));
        let below = matches!(label, LabelPos::Below | LabelPos::SelectedOnly);
        let item_h = match item.height {
            Some(h) => self.s(h),
            None if grid => 2 * pad + icon + if below { gap + text_h } else { 0 },
            None => self.s(44).max(icon + self.s(12)).max(text_h + self.s(8)),
        }
        .max(1);
        let item_w = match item.width {
            Some(w) => self.s(w),
            None => match label {
                LabelPos::Right => icon + 2 * pad + self.s(200),
                LabelPos::Hidden => icon + 2 * pad,
                LabelPos::Below | LabelPos::SelectedOnly => (icon + 2 * pad).max(self.s(120)),
            },
        }
        .max(1);
        let bar = &spec.scrollbar;
        MenuBox {
            style: spec.style,
            source: spec.source,
            columns: spec.columns,
            icon,
            label,
            item_w,
            item_h,
            spacing,
            pad,
            indent,
            gap,
            normal,
            selected,
            disabled,
            badge: BadgeLook {
                face: spec.badge.font.as_deref().map_or(self.faces.small, |f| self.faces.role(f)),
                text: spec.badge.text.as_ref().map(|c| self.colors.get(c)),
                background: spec.badge.background.as_ref().map(|p| self.colors.fill(p)),
            },
            bar: ScrollLook {
                visible: bar.visible,
                color: bar.color.as_ref().map_or(self.pal.muted, |c| self.colors.get(c)),
                track: bar.track.as_ref().map_or(self.pal.border.with_opacity(60), |c| self.colors.get(c)),
                width: self.s(bar.width.unwrap_or(6)).max(2),
            },
            panel: spec.background.as_ref().map(|p| self.colors.fill(p)),
            line: self.line(&spec.border),
            radius: self.s(spec.border.radius.unwrap_or(0)),
            padding: self.s(spec.padding).max(0),
            rect: Rect::default(),
            view: Rect::default(),
            slots: Vec::new(),
            arrangement: Arrangement::default(),
            scroll: 0,
            scrollbar: None,
            panel_live: false,
        }
    }

    /// A variable's value for a template. `sample` stands for the
    /// selection; `widest` asks for the widest value, to measure.
    fn value(&self, var: Var, menu: &Menu, sample: Option<&Entry>, widest: bool) -> String {
        let entry = sample.or_else(|| menu.selected_entry());
        match var {
            Var::SelectedTitle => entry.map(|e| e.title.clone()).unwrap_or_default(),
            Var::SelectedSubtitle => entry.and_then(|e| e.subtitle.clone()).unwrap_or_default(),
            Var::SelectedOs => entry.and_then(Entry::os_id).unwrap_or_default().into(),
            Var::SelectedId => entry.map(|e| e.id.as_str().into()).unwrap_or_default(),
            Var::DefaultTitle => menu.default_entry().map(|e| e.title.clone()).unwrap_or_default(),
            Var::Seconds if widest => {
                menu.countdown_progress().map(|(_, total)| total.div_ceil(1000).to_string()).unwrap_or_default()
            }
            Var::Seconds => menu.countdown_secs().map(|s| s.to_string()).unwrap_or_default(),
            Var::Time if widest => "00:00".into(),
            Var::Date if widest => "0000-00-00".into(),
            Var::Time | Var::Date => match self.clock.and_then(|now| now()) {
                Some(t) if var == Var::Time => format!("{:02}:{:02}", t.hour, t.minute),
                Some(t) => format!("{:04}-{:02}-{:02}", t.year, t.month, t.day),
                None => String::new(),
            },
            Var::EntriesCount => menu.entries().iter().filter(|e| !e.is_tool()).count().to_string(),
            Var::SecureBoot => self.env.secure_boot.clone(),
            Var::FirmwareVendor => self.env.firmware_vendor.clone(),
            Var::CatnipVersion => catnip_core::VERSION.into(),
        }
    }

    /// The text a widget shows.
    pub(super) fn render(&self, content: &Content, menu: &Menu, pick: Pick<'_>) -> String {
        let (sample, widest) = match pick {
            Pick::Now => (None, false),
            Pick::Widest(entry) => (entry, true),
        };
        match content {
            Content::Template(t) => t.render(|var| self.value(var, menu, sample, widest)),
            Content::Hints { keys, separator } => hints(menu, keys, separator, widest),
            Content::Details { fields } => {
                sample.or_else(|| menu.selected_entry()).map(|e| details(e, fields)).unwrap_or_default()
            }
        }
    }

    /// The countdown's text and how much of its time is left, in
    /// thousandths; `None` once it has stopped.
    pub(super) fn countdown(&self, format: &Template, menu: &Menu) -> Option<(String, u32)> {
        let (left, total) = menu.countdown_progress()?;
        let text = format.render(|var| self.value(var, menu, None, false));
        Some((text, (left * 1000 / total.max(1)) as u32))
    }

    /// Whether `kind` changes after it is drawn.
    pub(super) fn changes(kind: &Kind) -> bool {
        match kind {
            Kind::Menu(_) | Kind::Countdown { .. } => true,
            Kind::Text { content, .. } => content.changes(),
            Kind::Message { .. } | Kind::Image { .. } | Kind::Rect { .. } => false,
        }
    }
}

/// The item styles a theme's states are merged over.
fn defaults(style: Style) -> (ItemStyle, ItemStyle, ItemStyle) {
    let c = ColorSpec::palette;
    let normal = ItemStyle { text: Some(c("text")), subtitle: Some(c("muted")), ..ItemStyle::default() };
    let disabled = ItemStyle { text: Some(c("muted")), subtitle: Some(c("muted")), ..ItemStyle::default() };
    let selected = match style {
        Style::List => ItemStyle {
            background: Some(Paint::Solid(c("accent"))),
            border: Border { radius: Some(10), ..Border::default() },
            text: Some(c("on_accent")),
            subtitle: Some(ColorSpec::palette_at("on_accent", 70)),
            font: Some("bold".into()),
            icon_scale: None,
        },
        Style::Grid => ItemStyle {
            background: Some(Paint::Solid(c("surface"))),
            border: Border { width: Some(2), color: Some(c("accent")), radius: Some(16) },
            text: Some(c("strong")),
            subtitle: Some(c("muted")),
            font: Some("bold".into()),
            icon_scale: None,
        },
    };
    (normal, selected, disabled)
}

/// Loads each font file once, however many roles use it. One that fails
/// is replaced by the bitmap font.
fn load_fonts(
    theme: &Theme,
    scale: u32,
    files: &dyn Files,
    problems: &mut Vec<Problem>,
) -> Result<(Fonts, Faces), super::GuiError> {
    let mut fonts = Fonts::new();
    // The embedded bitmap font: for missing characters and broken fonts.
    let fallback = match Font::bitmap(assets::FALLBACK_FONT) {
        Ok(font) => Some(fonts.add(font)),
        Err(e) => {
            warn!("the bitmap font cannot be used: {e}");
            None
        }
    };
    if let Some(id) = fallback {
        fonts.set_fallback(id);
    }
    let mut loaded: Vec<(FileRef, FontId)> = Vec::new();
    let mut roles: Vec<(String, Face)> = Vec::new();
    for (role, _) in &theme.fonts {
        if roles.iter().any(|(r, _)| r == role) {
            continue;
        }
        let Some(spec) = theme.font(role) else { continue };
        let px = ((u32::from(spec.size) * scale + 500) / 1000).clamp(6, 400) as u16;
        let font = match loaded.iter().find(|(f, _)| *f == spec.file) {
            Some(&(_, id)) => id,
            None => {
                let bitmap = match &spec.file {
                    FileRef::Builtin(name) => name == "bitmap",
                    FileRef::Esp(path) => path.to_ascii_lowercase().ends_with(".psf"),
                };
                let font = read(&spec.file, files, MAX_FONT).and_then(|bytes| {
                    if bitmap { Font::bitmap(&bytes) } else { Font::truetype(&bytes) }.map_err(String::from)
                });
                let id = match font {
                    Ok(font) => fonts.add(font),
                    Err(why) => {
                        warn!("font {} ({role}): {why}", spec.file);
                        problems.push(Problem::warning(
                            &spec.file.to_string(),
                            None,
                            format!("cannot be used as a font ({why}); the bitmap font is used for `{role}`"),
                        ));
                        fallback.ok_or(super::GuiError::NoFont)?
                    }
                };
                loaded.push((spec.file.clone(), id));
                id
            }
        };
        roles.push((role.clone(), Face { font, px }));
    }
    let role = |name: &str, size: u32| -> Result<Face, super::GuiError> {
        match roles.iter().find(|(n, _)| n == name) {
            Some(&(_, face)) => Ok(face),
            None => {
                let px = ((size * scale + 500) / 1000).clamp(6, 400) as u16;
                fallback.map(|font| Face { font, px }).ok_or(super::GuiError::NoFont)
            }
        }
    };
    let faces = Faces {
        body: role("body", 17)?,
        bold: role("bold", 17)?,
        title: role("title", 26)?,
        small: role("small", 14)?,
        mono: role("mono", 15)?,
        roles,
    };
    Ok((fonts, faces))
}

/// The hint line from the active bindings. `all`: every key that can
/// show, to measure the widest.
fn hints(menu: &Menu, keys: &[HintKey], separator: &str, all: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    for key in keys {
        match key {
            HintKey::Select => {
                parts.push(if menu.moves_sideways() { "Arrows select" } else { "Up/Down select" }.into());
            }
            HintKey::Action(action) => {
                let shown = match action {
                    Action::Edit => all || menu.can_edit(),
                    Action::Problems => all || !menu.problems().is_empty(),
                    Action::Snapshots => all || menu.has_snapshots(),
                    _ => true,
                };
                if shown && let Some(name) = present::key_name(menu, *action) {
                    parts.push(format!("{name} {}", action.label()));
                }
            }
        }
    }
    parts.join(separator)
}

/// The details line for `entry`.
fn details(entry: &Entry, fields: &[DetailField]) -> String {
    let mut parts: Vec<String> = Vec::new();
    for field in fields {
        let part = match (field, &entry.kind) {
            (DetailField::Path, EntryKind::Linux { kernel: path, .. })
            | (DetailField::Path, EntryKind::Uki { path, .. })
            | (DetailField::Path, EntryKind::Efi { path, .. }) => Some(path.to_string()),
            (DetailField::Path, _) => Some(present::describe(entry)),
            (DetailField::Cmdline, EntryKind::Linux { cmdline, .. }) if cmdline.is_empty() => {
                Some("(no command line)".into())
            }
            (DetailField::Cmdline, EntryKind::Linux { cmdline, .. }) => Some(cmdline.clone()),
            (DetailField::Cmdline, EntryKind::Uki { cmdline: Some(c), .. }) => Some(c.clone()),
            (DetailField::Cmdline, EntryKind::Uki { embedded_cmdline: Some(c), .. }) => Some(format!("({c})")),
            (DetailField::Cmdline, EntryKind::Efi { args, .. }) => args.clone(),
            (DetailField::Cmdline, _) => None,
            (DetailField::Version, _) => entry.subtitle.clone(),
            (DetailField::Id, _) => Some(entry.id.as_str().into()),
            (DetailField::Title, _) => Some(entry.title.clone()),
        };
        parts.extend(part.filter(|p| !p.is_empty()));
    }
    parts.join(" ")
}

#[cfg(test)]
pub(super) fn details_for_tests(entry: &Entry, fields: &[DetailField]) -> String {
    details(entry, fields)
}
