//! Files compiled into the binary: the default theme's fonts and logo.
//!
//! The fonts are subsets made by `cargo xtask fonts`; where they come from
//! and their licences are in `assets/fonts/README.md`.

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
