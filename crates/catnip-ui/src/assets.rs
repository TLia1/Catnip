//! Files compiled into the binary: the fonts, the logo, the generic icons
//! and the bundled themes. Themes name them with `@`: `"@sans"`, `"@logo"`.
//!
//! The fonts are subsets made by `cargo xtask fonts`; where they come from
//! and their licences are in `assets/fonts/README.md`. The icons are drawn
//! for Catnip (`assets/icons/README.md`).

/// Inter Regular: body text.
pub const SANS: &[u8] = include_bytes!("../../../assets/fonts/Inter-Regular.subset.ttf");
/// Inter SemiBold: titles and the selected entry.
pub const SANS_BOLD: &[u8] = include_bytes!("../../../assets/fonts/Inter-SemiBold.subset.ttf");
/// Noto Sans Mono Regular: the editor, the log and the problem list.
pub const MONO: &[u8] = include_bytes!("../../../assets/fonts/NotoSansMono-Regular.subset.ttf");
/// A 10x20 PSF2 font, used when a TrueType font cannot be (DESIGN.md, Fonts and text).
pub const FALLBACK_FONT: &[u8] = include_bytes!("../../../assets/fonts/fallback-10x20.psf");
/// The default theme's logo, rendered from `assets/logo.svg`.
pub const LOGO: &[u8] = include_bytes!("../../../assets/logo.png");

/// The icons every theme can fall back on, by name (DESIGN.md, Icons).
pub const ICONS: &[(&str, &[u8])] = &[
    ("generic-linux", include_bytes!("../../../assets/icons/generic-linux.png")),
    ("generic-efi", include_bytes!("../../../assets/icons/generic-efi.png")),
    ("windows", include_bytes!("../../../assets/icons/windows.png")),
    ("shell", include_bytes!("../../../assets/icons/shell.png")),
    ("fw-setup", include_bytes!("../../../assets/icons/fw-setup.png")),
    ("reboot", include_bytes!("../../../assets/icons/reboot.png")),
    ("shutdown", include_bytes!("../../../assets/icons/shutdown.png")),
];

/// The bundled themes' `theme.toml`, used when the ESP has no folder of
/// that name.
pub const THEMES: &[(&str, &str)] = &[
    ("default-list", include_str!("../../../themes/default-list/theme.toml")),
    ("default-grid", include_str!("../../../themes/default-grid/theme.toml")),
];

/// A compiled-in file by the name a theme gives it after `@`: `sans`,
/// `sans-bold`, `mono`, `bitmap`, `logo`, or `icons/<name>`.
#[must_use]
pub fn builtin(name: &str) -> Option<&'static [u8]> {
    match name {
        "sans" => Some(SANS),
        "sans-bold" => Some(SANS_BOLD),
        "mono" => Some(MONO),
        "bitmap" => Some(FALLBACK_FONT),
        "logo" => Some(LOGO),
        _ => icon(name.strip_prefix("icons/")?),
    }
}

/// A built-in icon.
#[must_use]
pub fn icon(name: &str) -> Option<&'static [u8]> {
    ICONS.iter().find(|(n, _)| *n == name).map(|(_, bytes)| *bytes)
}

/// The names `builtin` knows, for messages.
pub const BUILTIN_NAMES: &str = "@sans, @sans-bold, @mono, @bitmap, @logo, @icons/<name>";
