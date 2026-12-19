//! Themes: what a `theme.toml` says, as typed values (DESIGN.md, Theme
//! engine).
//!
//! A theme is a palette, a background, fonts and a list of widgets placed
//! by anchor, offset and size. [`load`] reads the files, follows `extends`
//! and merges `[theme_overrides]`; this module holds the result. Colours
//! stay unresolved ([`ColorSpec::Ref`]) until the UI starts, so that a
//! theme which changes `palette.accent` recolours every widget its parent
//! drew in `$accent`.
//!
//! Sizes are logical pixels, multiplied by the display scale.

pub mod load;
mod read;

use alloc::string::String;
use alloc::vec::Vec;

use crate::color::Color;
use crate::image::Fit;
use crate::template::Template;

pub use load::{Loaded, load};

/// The theme format this Catnip reads (`[theme] format`).
pub const FORMAT: i64 = 1;

/// A colour as a theme writes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ColorSpec {
    Literal(Color),
    /// `$accent`, or `$accent/40` for 40 % of its opacity.
    Ref {
        name: String,
        opacity: u8,
    },
}

impl ColorSpec {
    #[must_use]
    pub fn palette(name: &str) -> Self {
        Self::Ref { name: name.into(), opacity: 100 }
    }

    #[must_use]
    pub fn palette_at(name: &str, opacity: u8) -> Self {
        Self::Ref { name: name.into(), opacity }
    }
}

/// A colour or a gradient: backgrounds and fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Paint {
    Solid(ColorSpec),
    /// `{ linear = ["$surface", "$bg"], angle = 90 }`: degrees clockwise
    /// from left-to-right, so 90 runs top to bottom.
    Linear {
        from: ColorSpec,
        to: ColorSpec,
        angle: i32,
    },
}

/// A length along one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Length {
    /// The content's own size.
    #[default]
    Auto,
    /// Logical pixels.
    Px(i32),
    /// A share of the parent (in 1.0 always the screen), plus logical
    /// pixels: `"50%"`, `"100% - 96"`.
    Percent { percent: i32, px: i32 },
}

/// Which point of the screen and of the widget line up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Anchor {
    TopLeft,
    Top,
    TopRight,
    Left,
    #[default]
    Center,
    Right,
    BottomLeft,
    Bottom,
    BottomRight,
}

impl Anchor {
    pub const NAMES: &[(&str, Anchor)] = &[
        ("top-left", Anchor::TopLeft),
        ("top", Anchor::Top),
        ("top-right", Anchor::TopRight),
        ("left", Anchor::Left),
        ("center", Anchor::Center),
        ("right", Anchor::Right),
        ("bottom-left", Anchor::BottomLeft),
        ("bottom", Anchor::Bottom),
        ("bottom-right", Anchor::BottomRight),
    ];

    /// The anchor point along x and y, in halves of the size: 0 is the
    /// left or top edge, 1 the middle, 2 the right or bottom edge.
    #[must_use]
    pub fn halves(self) -> (i32, i32) {
        match self {
            Self::TopLeft => (0, 0),
            Self::Top => (1, 0),
            Self::TopRight => (2, 0),
            Self::Left => (0, 1),
            Self::Center => (1, 1),
            Self::Right => (2, 1),
            Self::BottomLeft => (0, 2),
            Self::Bottom => (1, 2),
            Self::BottomRight => (2, 2),
        }
    }

    /// How text lines up inside a widget placed at this anchor, unless
    /// `align` says otherwise.
    #[must_use]
    pub fn align(self) -> Align {
        match self.halves().0 {
            0 => Align::Left,
            1 => Align::Center,
            _ => Align::Right,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// A file a theme uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileRef {
    /// One compiled into Catnip: `"@sans"`, `"@logo"` (see [`crate::assets::builtin`]).
    Builtin(String),
    /// An absolute path on the ESP, with `/`.
    Esp(String),
}

impl core::fmt::Display for FileRef {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::Builtin(name) => write!(f, "@{name}"),
            Self::Esp(path) => f.write_str(path),
        }
    }
}

/// A font and its size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontSpec {
    pub file: FileRef,
    /// Logical pixels per em.
    pub size: u16,
}

/// A border and the corner radius of what it surrounds. Each part may be
/// left unset, so that `{ radius = 8 }` only rounds the corners.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Border {
    pub width: Option<i32>,
    pub color: Option<ColorSpec>,
    pub radius: Option<i32>,
}

impl Border {
    /// This border's parts where it sets them, `base`'s elsewhere.
    #[must_use]
    pub fn or(&self, base: &Border) -> Border {
        Border {
            width: self.width.or(base.width),
            color: self.color.clone().or_else(|| base.color.clone()),
            radius: self.radius.or(base.radius),
        }
    }
}

/// `[background]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Background {
    /// Under the image, or alone.
    pub color: Paint,
    pub image: Option<FileRef>,
    pub fit: Fit,
    /// A tint over the image, for text contrast.
    pub overlay: Option<Paint>,
}

/// `[handoff]`: the frame Catnip leaves for the OS with `display.handoff`
/// `"color"` or `"image"` (DESIGN.md, Handoff).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HandoffSpec {
    /// Unset: the background's colour if it is one, else `$bg`.
    pub color: Option<ColorSpec>,
    /// A file of the theme's folder, drawn unscaled in the middle. Beside
    /// it, `logo@2x.png` and the like are taken at those scales.
    pub image: Option<FileRef>,
}

/// A loaded theme: every layer of `extends` and the overrides merged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// The folder name it was loaded as (`default-grid`).
    pub id: String,
    /// `[theme] name`.
    pub name: String,
    /// `[palette]`, in file order; a later entry replaces an earlier one.
    pub palette: Vec<(String, ColorSpec)>,
    pub background: Background,
    /// `[fonts]`: role name to font.
    pub fonts: Vec<(String, FontSpec)>,
    /// `[[widget]]`, drawn in this order.
    pub widgets: Vec<Widget>,
    /// Folders holding `<name>.png` icons, the theme's own first, then its
    /// parents' (DESIGN.md, Icons).
    pub icon_dirs: Vec<String>,
    pub handoff: HandoffSpec,
}

impl Theme {
    /// A palette colour by name.
    #[must_use]
    pub fn palette(&self, name: &str) -> Option<&ColorSpec> {
        self.palette.iter().rev().find(|(n, _)| n == name).map(|(_, c)| c)
    }

    /// A font role by name.
    #[must_use]
    pub fn font(&self, role: &str) -> Option<&FontSpec> {
        self.fonts.iter().rev().find(|(n, _)| n == role).map(|(_, f)| f)
    }

    /// The menu widgets.
    pub fn menus(&self) -> impl Iterator<Item = &MenuSpec> {
        self.widgets.iter().filter_map(|w| match &w.kind {
            WidgetKind::Menu(menu) => Some(&**menu),
            _ => None,
        })
    }

    /// The first `snapshots` widget, if the theme has one.
    pub fn snapshots(&self) -> Option<(&Widget, &SnapshotsSpec)> {
        self.widgets.iter().find_map(|w| match &w.kind {
            WidgetKind::Snapshots(spec) => Some((w, spec)),
            _ => None,
        })
    }

    /// A built-in theme (`default-list`, `default-grid`), as
    /// [`load`] reads it when nothing on the ESP replaces it.
    #[must_use]
    pub fn builtin(name: &str) -> Option<Theme> {
        load::builtin(name)
    }

    /// The built-in default: a GRUB-like list.
    #[must_use]
    pub fn default_list() -> Theme {
        load::builtin(load::DEFAULT).expect("the built-in default theme loads")
    }
}

/// One `[[widget]]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Widget {
    pub kind: WidgetKind,
    pub anchor: Anchor,
    /// Added to the anchor point: right and down.
    pub offset: [Length; 2],
    pub size: [Length; 2],
    pub max_width: Option<Length>,
    pub max_height: Option<Length>,
    /// Where it was written, `themes/x/theme.toml:12:1`, for the log.
    pub at: String,
}

impl Widget {
    /// A widget at the centre, sized to its content.
    #[must_use]
    pub fn new(kind: WidgetKind) -> Self {
        Self {
            kind,
            anchor: Anchor::Center,
            offset: [Length::Px(0); 2],
            size: [Length::Auto; 2],
            max_width: None,
            max_height: None,
            at: String::new(),
        }
    }

    /// The `type` it was written with.
    #[must_use]
    pub fn type_name(&self) -> &'static str {
        match &self.kind {
            WidgetKind::Menu(_) => "menu",
            WidgetKind::Label(_) => "label",
            WidgetKind::Image(_) => "image",
            WidgetKind::Rect(_) => "rect",
            WidgetKind::Countdown(_) => "countdown",
            WidgetKind::Clock(_) => "clock",
            WidgetKind::Hints(_) => "hints",
            WidgetKind::Details(_) => "details",
            WidgetKind::Snapshots(_) => "snapshots",
            WidgetKind::Message(_) => "message",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WidgetKind {
    Menu(alloc::boxed::Box<MenuSpec>),
    /// Fixed or templated text.
    Label(TextSpec),
    /// A logo or a decoration.
    Image(ImageSpec),
    /// A panel or a separator.
    Rect(RectSpec),
    /// The time left before the default boots, as text or a bar.
    Countdown(CountdownSpec),
    /// The firmware clock.
    Clock(TextSpec),
    /// The keys, from the active bindings.
    Hints(HintsSpec),
    /// What the selected entry boots.
    Details(DetailsSpec),
    /// How the snapshot list looks when it is open.
    Snapshots(SnapshotsSpec),
    /// The banner for problems with the configuration, entries or theme.
    Message(MessageSpec),
}

/// Text in one font and colour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpec {
    pub text: Template,
    /// A role from `[fonts]`.
    pub font: String,
    pub color: ColorSpec,
    /// How the text lines up inside the widget; by default as its anchor.
    pub align: Option<Align>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageSpec {
    pub file: FileRef,
    /// Percent.
    pub opacity: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RectSpec {
    pub fill: Option<Paint>,
    pub border: Border,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CountdownSpec {
    pub text: TextSpec,
    /// `[widget.bar]`: a bar that shrinks as the time runs out.
    pub bar: Option<BarSpec>,
    /// The text shows too: no bar, or `format` set beside it.
    pub show_text: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarSpec {
    /// Logical pixels; by default the widget's height.
    pub height: Option<i32>,
    pub color: ColorSpec,
    pub track: Option<ColorSpec>,
    pub radius: i32,
}

/// An entry in the hints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HintKey {
    /// The arrows.
    Select,
    Action(catnip_core::key::Action),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HintsSpec {
    pub style: TextSpec,
    pub keys: Vec<HintKey>,
    pub separator: String,
}

/// A part of the details line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetailField {
    /// The kernel, UKI or program, or what a tool does.
    Path,
    Cmdline,
    Version,
    Id,
    Title,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetailsSpec {
    pub style: TextSpec,
    pub fields: Vec<DetailField>,
}

/// Where the snapshot list opens (DESIGN.md, In the menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SnapshotStyle {
    /// A card over the dimmed menu screen: in the middle, unless the
    /// widget sets a size.
    #[default]
    Overlay,
    /// A card where the widget is placed, with the menu screen around it
    /// as it was.
    Panel,
}

/// A row's colours in one state.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowStyle {
    pub background: Option<ColorSpec>,
    pub text: Option<ColorSpec>,
}

/// The snapshot list: a card holding a grid of columns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotsSpec {
    pub style: SnapshotStyle,
    /// As `catnip_core::snapshot::format_date`.
    pub date_format: String,
    /// A font role; columns line up in any font, best in a monospace one.
    pub font: String,
    pub color: ColorSpec,
    pub background: Paint,
    pub border: Border,
    /// Logical pixels between the card's edge and the grid.
    pub padding: i32,
    /// The chosen row: by default `$accent` behind `$on_accent`.
    pub selected: RowStyle,
    /// Snapshots that cannot boot, and the column names: `$muted`.
    pub disabled: RowStyle,
}

impl Default for SnapshotsSpec {
    fn default() -> Self {
        Self {
            style: SnapshotStyle::Overlay,
            date_format: catnip_core::snapshot::DATE_FORMAT.into(),
            font: "mono".into(),
            color: ColorSpec::palette("text"),
            background: Paint::Solid(ColorSpec::palette("surface")),
            border: Border { width: Some(1), color: Some(ColorSpec::palette("border")), radius: Some(14) },
            padding: 22,
            selected: RowStyle {
                background: Some(ColorSpec::palette("accent")),
                text: Some(ColorSpec::palette("on_accent")),
            },
            disabled: RowStyle { background: None, text: Some(ColorSpec::palette("muted")) },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageSpec {
    pub font: String,
    pub error: ColorSpec,
    pub warning: ColorSpec,
    pub background: Option<Paint>,
    pub radius: i32,
    pub padding: i32,
}

/// Which entries a menu shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Source {
    /// The operating systems, and the tools too when no menu shows them.
    #[default]
    Entries,
    /// Firmware setup, reboot, shut down.
    Tools,
}

/// How a menu lays its items out (DESIGN.md, Menu styles in code).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Style {
    /// Rows that scroll; Up and Down move.
    #[default]
    List,
    /// Tiles in rows; the arrows move in two dimensions.
    Grid,
}

/// Where an item's title goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabelPos {
    Below,
    Right,
    Hidden,
    /// Only the selected item's, below it.
    SelectedOnly,
}

/// `[widget.item]`. Unset values take the style's defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemSpec {
    pub width: Option<i32>,
    pub height: Option<i32>,
    /// 0: no icons.
    pub icon_size: Option<i32>,
    pub label: Option<LabelPos>,
    /// Between items.
    pub spacing: Option<i32>,
    /// Inside each item, around its icon and text.
    pub padding: Option<i32>,
    /// How far a sub-entry is indented in a list.
    pub indent: Option<i32>,
}

/// `[widget.item.normal]`, `.selected`, `.disabled`. Unset values come
/// from the normal state, then from the defaults.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ItemStyle {
    pub background: Option<Paint>,
    pub border: Border,
    pub text: Option<ColorSpec>,
    /// The subtitle (a kernel version) and badges' text.
    pub subtitle: Option<ColorSpec>,
    pub font: Option<String>,
    /// The icon's size in percent of `icon_size`.
    pub icon_scale: Option<u16>,
}

impl ItemStyle {
    /// This style's values where set, `base`'s elsewhere.
    #[must_use]
    pub fn or(&self, base: &ItemStyle) -> ItemStyle {
        ItemStyle {
            background: self.background.clone().or_else(|| base.background.clone()),
            border: self.border.or(&base.border),
            text: self.text.clone().or_else(|| base.text.clone()),
            subtitle: self.subtitle.clone().or_else(|| base.subtitle.clone()),
            font: self.font.clone().or_else(|| base.font.clone()),
            icon_scale: self.icon_scale.or(base.icon_scale),
        }
    }
}

/// `[widget.badge]`: the note on an entry out of boot tries.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BadgeSpec {
    pub font: Option<String>,
    pub text: Option<ColorSpec>,
    pub background: Option<Paint>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Visibility {
    /// When there is more than fits.
    #[default]
    Auto,
    Always,
    Never,
}

/// `[widget.scrollbar]`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ScrollbarSpec {
    pub visible: Visibility,
    pub color: Option<ColorSpec>,
    pub track: Option<ColorSpec>,
    pub width: Option<i32>,
}

/// A `menu` widget.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MenuSpec {
    pub source: Source,
    pub style: Style,
    /// Tiles per row in a grid; `None` (`"auto"`) fits as many as the width takes.
    pub columns: Option<u16>,
    pub item: ItemSpec,
    pub normal: ItemStyle,
    pub selected: ItemStyle,
    pub disabled: ItemStyle,
    pub badge: BadgeSpec,
    pub scrollbar: ScrollbarSpec,
    /// A panel behind the items.
    pub background: Option<Paint>,
    pub border: Border,
    /// Between the panel's edge and the items.
    pub padding: i32,
}

/// The display scale in thousandths (`display.scale`): `auto` picks 1 up
/// to 1200 physical pixels tall, 1.5 up to 1800 and 2 above (DESIGN.md,
/// Scaling).
#[must_use]
pub fn scale_permille(setting: catnip_core::config::Scale, height: u32) -> u32 {
    match setting {
        catnip_core::config::Scale::Auto => match height {
            0..=1200 => 1000,
            1201..=1800 => 1500,
            _ => 2000,
        },
        // One conversion per boot; soft-float is fine for that.
        catnip_core::config::Scale::Factor(f) => ((f * 1000.0) as u32).clamp(500, 8000),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use catnip_core::config::Scale;

    #[test]
    fn auto_scale() {
        assert_eq!(scale_permille(Scale::Auto, 768), 1000);
        assert_eq!(scale_permille(Scale::Auto, 1200), 1000);
        assert_eq!(scale_permille(Scale::Auto, 1600), 1500);
        assert_eq!(scale_permille(Scale::Auto, 2160), 2000);
        assert_eq!(scale_permille(Scale::Factor(1.25), 2160), 1250);
    }

    #[test]
    fn anchors() {
        assert_eq!(Anchor::Bottom.halves(), (1, 2));
        assert_eq!(Anchor::TopRight.align(), Align::Right);
        assert_eq!(Anchor::NAMES.len(), 9);
    }
}
