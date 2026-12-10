//! Fonts and single-line text: TrueType through `fontdue`, PSF bitmap fonts
//! as the fallback (DESIGN.md, Fonts and text).
//!
//! Glyphs are rasterised on first use into a cache keyed by font, size and
//! character, then blended in the text colour. Layout is left to right with
//! kerning, cutting with an ellipsis and wrapping at spaces; there is no
//! shaping and no right-to-left. Pen positions are kept in 1/64 pixel so
//! no floating point runs per character once a glyph is cached.

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use crate::canvas::Canvas;
use crate::color::Color;
use crate::psf::Psf;

/// A loaded font.
pub enum Font {
    TrueType(alloc::boxed::Box<fontdue::Font>),
    Bitmap(Psf),
}

impl core::fmt::Debug for Font {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::TrueType(font) => write!(f, "TrueType({:?})", font.name()),
            Self::Bitmap(psf) => write!(f, "Bitmap({}x{})", psf.width(), psf.height()),
        }
    }
}

impl Font {
    /// A TrueType or OpenType (glyf) font.
    pub fn truetype(bytes: &[u8]) -> Result<Self, &'static str> {
        check_full_name(bytes)?;
        let settings = fontdue::FontSettings {
            // Substitutions add every glyph GSUB reaches to what is
            // parsed up front; Catnip does no shaping.
            load_substitutions: false,
            ..fontdue::FontSettings::default()
        };
        fontdue::Font::from_bytes(bytes, settings).map(|f| Self::TrueType(alloc::boxed::Box::new(f)))
    }

    /// A PSF1 or PSF2 bitmap font.
    pub fn bitmap(bytes: &[u8]) -> Result<Self, &'static str> {
        Psf::parse(bytes).map(Self::Bitmap)
    }

    fn has(&self, c: char) -> bool {
        match self {
            Self::TrueType(f) => f.has_glyph(c),
            Self::Bitmap(p) => p.glyph(c).is_some(),
        }
    }
}

/// fontdue decodes a font's full name (the first Unicode `name` record
/// with ID 4) as UTF-16 without checking it: a broken one panics, or in a
/// build without overflow checks, Catnip's release build, makes an invalid
/// `char`. Fonts will come from the ESP, so that record is checked first,
/// found the way fontdue finds it: the `name` table of the first face.
/// Only that table is parsed, not a whole `ttf_parser::Face`, which is
/// 1.6 KB and copied about while parsing, too much for the firmware stack
/// of a Catnip chainloaded by another.
fn check_full_name(bytes: &[u8]) -> Result<(), &'static str> {
    // Whatever stops ttf-parser here stops fontdue too, with its own error.
    let Some(names) = ttf_parser::RawFace::parse(bytes, 0)
        .ok()
        .and_then(|raw| raw.table(ttf_parser::Tag::from_bytes(b"name")))
        .and_then(ttf_parser::name::Table::parse)
    else {
        return Ok(());
    };
    let full_name = names.names.into_iter().find(|n| n.name_id == ttf_parser::name_id::FULL_NAME && n.is_unicode());
    let Some(name) = full_name else { return Ok(()) };
    let (units, odd) = name.name.as_chunks::<2>();
    if odd.is_empty() && char::decode_utf16(units.iter().map(|&u| u16::from_be_bytes(u))).all(|c| c.is_ok()) {
        Ok(())
    } else {
        Err("the font's full name is not valid UTF-16")
    }
}

/// Which font of a [`Fonts`] set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FontId(u16);

/// A font at a size in physical pixels (the em size for TrueType).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Face {
    pub font: FontId,
    pub px: u16,
}

/// Vertical metrics of a face, in pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineMetrics {
    /// From the top of a line to the baseline.
    pub ascent: i32,
    /// From the baseline to the bottom of a line.
    pub descent: i32,
}

impl LineMetrics {
    #[must_use]
    pub fn height(&self) -> i32 {
        self.ascent + self.descent
    }
}

#[derive(Debug)]
struct Glyph {
    /// Advance in 1/64 pixel.
    advance: i32,
    /// The mask's offset from the pen position on the baseline: right, and up.
    left: i32,
    top: i32,
    width: usize,
    mask: Vec<u8>,
}

/// The fonts a theme uses, a fallback for missing characters, and the cache
/// of rasterised glyphs.
#[derive(Debug, Default)]
pub struct Fonts {
    fonts: Vec<Font>,
    fallback: Option<FontId>,
    glyphs: BTreeMap<(FontId, u16, char), Glyph>,
}

/// The pen in 1/64 pixel, rounded to a pixel.
fn px(fixed: i32) -> i32 {
    fixed.saturating_add(32) >> 6
}

/// The most a glyph may measure, in pixels, at `size` pixels to the em:
/// its box on either side, its offset from the pen, its advance, kerning,
/// ascent and descent. Beyond that a font is broken, or made to break
/// things, and the value is cut or the glyph left out.
fn reach(size: u16) -> i32 {
    4 * i32::from(size) + 16
}

/// The most cells a glyph's bitmap may have. fontdue indexes its raster
/// with `f32` arithmetic, exact only below 2^24 cells; past 2^31 the index
/// wraps and it writes out of bounds.
const MAX_GLYPH_CELLS: usize = 1 << 22;

fn to_fixed(v: f32) -> i32 {
    (v * 64.0) as i32
}

impl Fonts {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, font: Font) -> FontId {
        self.fonts.push(font);
        FontId((self.fonts.len() - 1) as u16)
    }

    /// The font that draws characters the others lack (the bitmap font).
    pub fn set_fallback(&mut self, font: FontId) {
        self.fallback = Some(font);
    }

    #[must_use]
    pub fn font(&self, id: FontId) -> &Font {
        &self.fonts[id.0 as usize]
    }

    /// The scale a bitmap font is drawn at for an em size of `px`.
    fn bitmap_scale(psf: &Psf, px: u16) -> u32 {
        ((u32::from(px) + psf.height() / 2) / psf.height()).max(1)
    }

    #[must_use]
    pub fn metrics(&self, face: Face) -> LineMetrics {
        match self.font(face.font) {
            Font::TrueType(f) => match f.horizontal_line_metrics(f32::from(face.px)) {
                Some(m) => {
                    let reach = reach(face.px);
                    LineMetrics {
                        ascent: (m.ascent as i32).clamp(0, reach) + 1,
                        descent: (-m.descent as i32).clamp(0, reach) + 1,
                    }
                }
                None => LineMetrics { ascent: i32::from(face.px), descent: i32::from(face.px) / 4 },
            },
            Font::Bitmap(p) => {
                let s = Self::bitmap_scale(p, face.px) as i32;
                let ascent = (p.height() as i32 * 4 + 4) / 5;
                LineMetrics { ascent: ascent * s, descent: (p.height() as i32 - ascent) * s }
            }
        }
    }

    /// The font that draws `c` in `face`: its own, the fallback, or its own
    /// "missing" glyph.
    fn pick(&self, face: Face, c: char) -> FontId {
        if self.font(face.font).has(c) {
            return face.font;
        }
        match self.fallback {
            Some(fallback) if self.font(fallback).has(c) => fallback,
            _ => face.font,
        }
    }

    fn glyph(&mut self, font: FontId, size: u16, c: char) -> &Glyph {
        self.glyphs.entry((font, size, c)).or_insert_with(|| match &self.fonts[font.0 as usize] {
            Font::TrueType(f) => {
                let reach = reach(size);
                let m = f.metrics(c, f32::from(size));
                let advance = to_fixed(m.advance_width).clamp(-reach * 64, reach * 64);
                let fits = |v: usize| v <= reach as usize;
                let near = |v: i32| v.abs() <= reach;
                if !(fits(m.width)
                    && fits(m.height)
                    && m.width * m.height <= MAX_GLYPH_CELLS
                    && near(m.xmin)
                    && near(m.ymin))
                {
                    // Drawn as nothing, rather than as megabytes of raster.
                    return Glyph { advance, left: 0, top: 0, width: 0, mask: Vec::new() };
                }
                let (m, mask) = f.rasterize(c, f32::from(size));
                Glyph { advance, left: m.xmin, top: m.ymin + m.height as i32, width: m.width, mask }
            }
            Font::Bitmap(p) => {
                let s = Self::bitmap_scale(p, size);
                let index = p.glyph(c).or_else(|| p.glyph('\u{FFFD}')).unwrap_or(0);
                let ascent = (p.height() as i32 * 4 + 4) / 5;
                let width = (p.width() * s) as usize;
                let cells = width * (p.height() * s) as usize;
                Glyph {
                    advance: width as i32 * 64,
                    left: 0,
                    top: ascent * s as i32,
                    width,
                    mask: if cells <= MAX_GLYPH_CELLS { p.mask(index, s) } else { Vec::new() },
                }
            }
        })
    }

    /// Kerning between two characters drawn in the same font, in 1/64 pixel.
    fn kern(&self, font: FontId, size: u16, left: char, right: char) -> i32 {
        match self.font(font) {
            Font::TrueType(f) => {
                let reach = reach(size) * 64;
                f.horizontal_kern(left, right, f32::from(size)).map_or(0, |k| to_fixed(k).clamp(-reach, reach))
            }
            Font::Bitmap(_) => 0,
        }
    }

    /// Walks `text`, calling `f` with each character, its font and its pen
    /// position (1/64 pixel); returns the final pen position.
    fn walk(&mut self, face: Face, text: &str, mut f: impl FnMut(&mut Self, char, FontId, i32)) -> i32 {
        let mut pen: i32 = 0;
        let mut previous: Option<(char, FontId)> = None;
        for c in text.chars() {
            let c = if c.is_control() { ' ' } else { c };
            let font = self.pick(face, c);
            if let Some((p, pf)) = previous
                && pf == font
            {
                pen = pen.saturating_add(self.kern(font, face.px, p, c));
            }
            f(self, c, font, pen);
            pen = pen.saturating_add(self.glyph(font, face.px, c).advance);
            previous = Some((c, font));
        }
        pen
    }

    /// The advance of `c` in 1/64 pixel: a cell of a mono font.
    pub fn advance(&mut self, face: Face, c: char) -> i32 {
        let font = self.pick(face, c);
        self.glyph(font, face.px, c).advance
    }

    /// The width of `text` in pixels.
    pub fn measure(&mut self, face: Face, text: &str) -> i32 {
        px(self.walk(face, text, |_, _, _, _| {}))
    }

    /// Draws `text` with its baseline's left end at `x`, `baseline`.
    /// Returns its width.
    pub fn draw(&mut self, canvas: &mut Canvas, face: Face, x: i32, baseline: i32, text: &str, color: Color) -> i32 {
        let end = self.walk(face, text, |fonts, c, font, pen| {
            let g = fonts.glyph(font, face.px, c);
            if g.width > 0 {
                let left = x.saturating_add(px(pen)).saturating_add(g.left);
                canvas.draw_mask(&g.mask, g.width, left, baseline.saturating_sub(g.top), color);
            }
        });
        px(end)
    }

    /// `text` cut to `max` pixels wide, ending in an ellipsis if it was cut.
    pub fn ellipsize(&mut self, face: Face, text: &str, max: i32) -> String {
        if self.measure(face, text) <= max {
            return text.into();
        }
        let ellipsis = if self.font(face.font).has('…') { "…" } else { "..." };
        let room = max - self.measure(face, ellipsis);
        // The longest prefix that leaves room for the ellipsis.
        let chars: Vec<char> = text.chars().collect();
        let (mut lo, mut hi) = (0, chars.len());
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let prefix: String = chars[..mid].iter().collect();
            if self.measure(face, &prefix) <= room {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let mut out: String = chars[..lo].iter().collect();
        let trimmed = out.trim_end().len();
        out.truncate(trimmed);
        if room >= 0 {
            out.push_str(ellipsis);
        }
        out
    }

    /// `text` broken into lines at most `max` pixels wide, at spaces where
    /// possible. Always at least one line.
    pub fn wrap(&mut self, face: Face, text: &str, max: i32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut line = String::new();
        for word in text.split(' ') {
            let candidate = if line.is_empty() { String::from(word) } else { alloc::format!("{line} {word}") };
            if self.measure(face, &candidate) <= max {
                line = candidate;
                continue;
            }
            if !line.is_empty() {
                lines.push(core::mem::take(&mut line));
            }
            // A word longer than a line is cut where it overflows.
            let mut rest = String::from(word);
            while self.measure(face, &rest) > max && rest.chars().count() > 1 {
                let mut cut = String::new();
                for c in rest.chars() {
                    cut.push(c);
                    if self.measure(face, &cut) > max {
                        cut.pop();
                        break;
                    }
                }
                if cut.is_empty() {
                    cut.extend(rest.chars().next());
                }
                rest = rest[cut.len()..].into();
                lines.push(cut);
            }
            line = rest;
        }
        lines.push(line);
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::assets;

    fn fonts() -> (Fonts, FontId, FontId) {
        let mut fonts = Fonts::new();
        let sans = fonts.add(Font::truetype(assets::SANS).unwrap());
        let psf = fonts.add(Font::bitmap(assets::FALLBACK_FONT).unwrap());
        fonts.set_fallback(psf);
        (fonts, sans, psf)
    }

    #[test]
    fn bundled_fonts_load() {
        for bytes in [assets::SANS, assets::SANS_BOLD, assets::MONO] {
            let Font::TrueType(font) = Font::truetype(bytes).unwrap() else { panic!() };
            assert!(font.has_glyph('A') && font.has_glyph('é') && font.has_glyph('…'));
            assert!(!font.has_glyph('\u{4E2D}'));
        }
    }

    #[test]
    fn a_broken_full_name_is_refused() {
        // The full name's UTF-16 in the bundled mono font, overwritten.
        let face = ttf_parser::Face::parse(assets::MONO, 0).unwrap();
        let name = face.names().into_iter().find(|n| n.name_id == ttf_parser::name_id::FULL_NAME && n.is_unicode());
        let name = name.unwrap().name;
        let at = name.as_ptr() as usize - assets::MONO.as_ptr() as usize;
        assert!(name.len() >= 4);
        let with = |units: [u8; 4]| {
            let mut bytes = assets::MONO.to_vec();
            bytes[at..at + 4].copy_from_slice(&units);
            Font::truetype(&bytes)
        };
        // A high surrogate and no low one (what the fuzzer found), and a
        // lone low surrogate.
        assert!(with([0xD8, 0x00, 0x00, 0x41]).is_err());
        assert!(with([0xDC, 0x00, 0x00, 0x41]).is_err());
        // A real pair is fine.
        assert!(with([0xD8, 0x3D, 0xDE, 0x00]).is_ok());
    }

    #[test]
    fn giant_glyphs_are_left_out() {
        // The bundled mono font with 16 units to the em instead of 1000:
        // every glyph 62 times its size, as in the fuzzer's fonts. fontdue
        // would rasterise 'A' at 40 px into millions of cells.
        let face = ttf_parser::Face::parse(assets::MONO, 0).unwrap();
        let head = face.raw_face().table(ttf_parser::Tag::from_bytes(b"head")).unwrap();
        let at = head.as_ptr() as usize - assets::MONO.as_ptr() as usize + 18;
        let mut bytes = assets::MONO.to_vec();
        bytes[at..at + 2].copy_from_slice(&16u16.to_be_bytes());
        let mut fonts = Fonts::new();
        let id = fonts.add(Font::truetype(&bytes).unwrap());
        let face = Face { font: id, px: 40 };
        let mut canvas = Canvas::new(64, 64).unwrap();
        let width = fonts.draw(&mut canvas, face, 0, 40, "AA", Color::WHITE);
        // Nothing drawn, every value within reach of the em.
        assert!(canvas.pixels().iter().all(|&p| p == 0));
        assert!(width.abs() <= 2 * reach(40));
        let m = fonts.metrics(face);
        assert!(m.ascent <= reach(40) + 1 && m.descent <= reach(40) + 1);
    }

    #[test]
    fn kerning_applies() {
        let (mut fonts, sans, _) = fonts();
        let face = Face { font: sans, px: 40 };
        let pair = fonts.measure(face, "AV");
        let apart = fonts.measure(face, "A") + fonts.measure(face, "V");
        assert!(pair < apart, "{pair} {apart}");
    }

    #[test]
    fn measure_draw_and_fallback() {
        let (mut fonts, sans, psf) = fonts();
        let face = Face { font: sans, px: 18 };
        let mut canvas = Canvas::new(200, 40).unwrap();
        let width = fonts.draw(&mut canvas, face, 2, 30, "Catnip", Color::WHITE);
        assert_eq!(width, fonts.measure(face, "Catnip"));
        assert!(canvas.pixels().iter().any(|&p| p != 0));
        // Not in Inter, but in the bitmap font: drawn from it.
        let only_bitmap = ('\u{2500}'..='\u{257F}')
            .find(|&c| !fonts.font(sans).has(c) && fonts.font(psf).has(c))
            .expect("a box-drawing character only the bitmap font has");
        assert_eq!(fonts.pick(face, only_bitmap), psf);
        // In neither: Inter's own missing-glyph box.
        assert_eq!(fonts.pick(face, '\u{4E2D}'), sans);
        let m = fonts.metrics(face);
        assert!(m.ascent > 12 && m.descent > 2, "{m:?}");
        let bitmap = fonts.metrics(Face { font: psf, px: 40 });
        assert_eq!(bitmap, LineMetrics { ascent: 32, descent: 8 });
    }

    #[test]
    fn ellipsize_and_wrap() {
        let (mut fonts, sans, _) = fonts();
        let face = Face { font: sans, px: 16 };
        assert_eq!(fonts.ellipsize(face, "short", 500), "short");
        let cut = fonts.ellipsize(face, "a rather long entry title that does not fit", 120);
        assert!(cut.ends_with('…') && fonts.measure(face, &cut) <= 120, "{cut}");
        let lines = fonts.wrap(face, "the quick brown fox jumps over the lazy dog", 100);
        assert!(lines.len() > 2, "{lines:?}");
        assert!(lines.iter().all(|l| fonts.measure(face, l) <= 100), "{lines:?}");
        assert_eq!(lines.join(" "), "the quick brown fox jumps over the lazy dog");
        let long = fonts.wrap(face, "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d", 80);
        assert!(long.len() > 2 && long.concat() == "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d");
        assert_eq!(fonts.wrap(face, "", 50), alloc::vec![String::new()]);
    }
}
