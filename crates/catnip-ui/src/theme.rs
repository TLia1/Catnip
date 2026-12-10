//! The look of the screens: palette, background, fonts and the list's
//! metrics. M4 has one theme, the built-in default list; `theme.toml`
//! files fill the same structure from M5 on (DESIGN.md, Theme engine).
//!
//! Sizes here are logical pixels, multiplied by the display scale.

use crate::assets;
use crate::color::Color;

/// The theme's colours.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    /// The screen, at the bottom of the background gradient.
    pub bg: Color,
    /// The top of the background gradient.
    pub bg_top: Color,
    /// Panels: the list, the editor, dialogs.
    pub surface: Color,
    /// Panel borders and separators.
    pub border: Color,
    pub text: Color,
    /// Titles and typed text.
    pub strong: Color,
    pub muted: Color,
    /// The selection.
    pub accent: Color,
    /// Text on the accent colour.
    pub on_accent: Color,
    /// Parameter names in the command line.
    pub name: Color,
    pub warning: Color,
    pub error: Color,
    /// Preset chips that are on.
    pub good: Color,
}

/// A font and its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FontSpec {
    pub data: &'static [u8],
    /// Logical pixels per em.
    pub size: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fonts {
    pub body: FontSpec,
    /// The selected entry.
    pub bold: FontSpec,
    pub title: FontSpec,
    /// Hints and details.
    pub small: FontSpec,
    /// The editor, the log and the problem list.
    pub mono: FontSpec,
}

/// The entry list (the menu widget with `style = "list"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct List {
    /// The panel's widest, in logical pixels.
    pub max_width: i32,
    pub item_height: i32,
    /// Between the panel's edge and its rows.
    pub padding: i32,
    pub radius: i32,
    /// The selection's corner radius.
    pub item_radius: i32,
    /// How far a sub-entry is indented.
    pub indent: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    pub name: &'static str,
    pub palette: Palette,
    pub fonts: Fonts,
    /// PNG, QOI or BMP, drawn next to the title.
    pub logo: Option<&'static [u8]>,
    pub list: List,
}

impl Theme {
    /// The built-in theme: a GRUB-like list, compiled into the binary.
    #[must_use]
    pub fn default_list() -> Self {
        Self {
            name: "default-list",
            palette: Palette {
                bg: Color::hex(0x11111b),
                bg_top: Color::hex(0x1e1e2e),
                surface: Color::hex(0x181825).with_opacity(88),
                border: Color::hex(0x313244),
                text: Color::hex(0xcdd6f4),
                strong: Color::hex(0xf0f3ff),
                muted: Color::hex(0x7f849c),
                accent: Color::hex(0x89b4fa),
                on_accent: Color::hex(0x11111b),
                name: Color::hex(0x94e2d5),
                warning: Color::hex(0xf9e2af),
                error: Color::hex(0xf38ba8),
                good: Color::hex(0xa6e3a1),
            },
            fonts: Fonts {
                body: FontSpec { data: assets::SANS, size: 17 },
                bold: FontSpec { data: assets::SANS_BOLD, size: 17 },
                title: FontSpec { data: assets::SANS_BOLD, size: 26 },
                small: FontSpec { data: assets::SANS, size: 14 },
                mono: FontSpec { data: assets::MONO, size: 15 },
            },
            logo: Some(assets::LOGO),
            list: List { max_width: 760, item_height: 44, padding: 8, radius: 14, item_radius: 10, indent: 26 },
        }
    }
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
}
