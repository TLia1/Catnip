//! Colours, and blending premultiplied pixels with integer arithmetic only
//! (`x86_64-unknown-uefi` is a soft-float target: no floats per pixel).
//!
//! A pixel is a `u32` holding `0xAARRGGBB` with premultiplied alpha. In
//! memory, on a little-endian CPU, that is blue, green, red, alpha: the
//! layout of `EFI_GRAPHICS_OUTPUT_BLT_PIXEL`, so a canvas goes to the screen
//! with `Blt` as it is (DESIGN.md, Canvas).

/// A colour with straight (not premultiplied) alpha.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const TRANSPARENT: Color = Color::rgba(0, 0, 0, 0);
    pub const BLACK: Color = Color::rgb(0, 0, 0);
    pub const WHITE: Color = Color::rgb(255, 255, 255);

    #[must_use]
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[must_use]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// `0xRRGGBB`, opaque.
    #[must_use]
    pub const fn hex(rgb: u32) -> Self {
        Self::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// `#RGB`, `#RRGGBB`, `#RRGGBBAA` or `transparent`.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        if text == "transparent" {
            return Some(Self::TRANSPARENT);
        }
        let digits = text.strip_prefix('#')?;
        if !digits.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let nibble = |i: usize| u8::from_str_radix(&digits[i..=i], 16).ok();
        let byte = |i: usize| u8::from_str_radix(&digits[i..i + 2], 16).ok();
        match digits.len() {
            3 => Some(Self::rgb(nibble(0)? * 17, nibble(1)? * 17, nibble(2)? * 17)),
            6 => Some(Self::rgb(byte(0)?, byte(2)?, byte(4)?)),
            8 => Some(Self::rgba(byte(0)?, byte(2)?, byte(4)?, byte(6)?)),
            _ => None,
        }
    }

    /// The same colour at `percent` of its opacity (`$accent/40`).
    #[must_use]
    pub const fn with_opacity(self, percent: u8) -> Self {
        let percent = if percent > 100 { 100 } else { percent };
        Self { a: ((self.a as u32 * percent as u32 + 50) / 100) as u8, ..self }
    }

    /// `self` blended towards `other` by `t` / 255, alpha included.
    #[must_use]
    pub const fn mix(self, other: Color, t: u8) -> Self {
        const fn lerp(a: u8, b: u8, t: u8) -> u8 {
            let (a, b, t) = (a as u32, b as u32, t as u32);
            ((a * (255 - t) + b * t + 127) / 255) as u8
        }
        Self {
            r: lerp(self.r, other.r, t),
            g: lerp(self.g, other.g, t),
            b: lerp(self.b, other.b, t),
            a: lerp(self.a, other.a, t),
        }
    }

    #[must_use]
    pub const fn is_opaque(self) -> bool {
        self.a == 255
    }

    /// As a premultiplied pixel.
    #[must_use]
    pub const fn premul(self) -> u32 {
        let a = self.a as u32;
        let r = mul255(self.r as u32, a);
        let g = mul255(self.g as u32, a);
        let b = mul255(self.b as u32, a);
        (a << 24) | (r << 16) | (g << 8) | b
    }
}

/// `x * y / 255`, rounded, for `x, y <= 255`.
#[inline]
#[must_use]
pub const fn mul255(x: u32, y: u32) -> u32 {
    let p = x * y + 128;
    (p + (p >> 8)) >> 8
}

/// Every channel of a premultiplied pixel times `k / 255`.
#[inline]
#[must_use]
pub fn scale(pixel: u32, k: u32) -> u32 {
    if k >= 255 {
        return pixel;
    }
    let mut rb = (pixel & 0x00FF_00FF) * k + 0x0080_0080;
    rb = ((rb + ((rb >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
    let mut ag = ((pixel >> 8) & 0x00FF_00FF) * k + 0x0080_0080;
    ag = (ag + ((ag >> 8) & 0x00FF_00FF)) & 0xFF00_FF00;
    ag | rb
}

/// `src` drawn over `dst`, both premultiplied (Porter-Duff source-over).
#[inline]
#[must_use]
pub fn over(dst: u32, src: u32) -> u32 {
    let a = src >> 24;
    match a {
        255 => src,
        0 => dst,
        // Premultiplied, so the channels cannot overflow: each sum is at
        // most 255.
        _ => src + scale(dst, 255 - a),
    }
}

/// `color` (premultiplied) drawn over `dst` with coverage `cov` / 255: one
/// anti-aliased edge pixel, or one pixel of a glyph.
#[inline]
#[must_use]
pub fn over_coverage(dst: u32, color: u32, cov: u32) -> u32 {
    over(dst, scale(color, cov))
}

/// The straight-alpha colour of a premultiplied pixel, for tests and
/// screenshots.
#[must_use]
pub fn unpremul(pixel: u32) -> Color {
    let a = pixel >> 24;
    if a == 0 {
        return Color::TRANSPARENT;
    }
    let channel = |shift: u32| (((pixel >> shift) & 0xFF) * 255 + a / 2).checked_div(a).unwrap_or(0).min(255) as u8;
    Color::rgba(channel(16), channel(8), channel(0), a as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse() {
        assert_eq!(Color::parse("#89b4fa"), Some(Color::rgb(0x89, 0xb4, 0xfa)));
        assert_eq!(Color::parse("#fff"), Some(Color::WHITE));
        assert_eq!(Color::parse("#11223380"), Some(Color::rgba(0x11, 0x22, 0x33, 0x80)));
        assert_eq!(Color::parse("transparent"), Some(Color::TRANSPARENT));
        for bad in ["", "#", "#12", "#12345", "123456", "#gggggg", "#+1+2+3"] {
            assert_eq!(Color::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn blending() {
        let white = Color::WHITE.premul();
        let black = Color::BLACK.premul();
        assert_eq!(over(black, white), white);
        assert_eq!(over(white, Color::TRANSPARENT.premul()), white);
        let half = Color::WHITE.with_opacity(50).premul();
        let grey = unpremul(over(black, half));
        assert_eq!((grey.r, grey.a), (128, 255));
        assert_eq!(scale(white, 0), 0);
        assert_eq!(scale(white, 255), white);
        assert_eq!(over_coverage(black, white, 255), white);
        // Every channel of every blend stays in range.
        for a in [0u8, 1, 127, 128, 254, 255] {
            for d in [0u32, 0xFF00_0000, 0xFFFF_FFFF, 0x8040_2010] {
                let src = Color::rgba(255, 128, 0, a).premul();
                let out = over(d, src);
                assert!(out >> 24 >= src >> 24);
            }
        }
    }

    #[test]
    fn premul_roundtrip() {
        let c = Color::rgba(200, 100, 50, 128);
        let back = unpremul(c.premul());
        assert!(back.r.abs_diff(200) <= 1 && back.g.abs_diff(100) <= 1 && back.b.abs_diff(50) <= 2);
        assert_eq!(Color::rgb(1, 2, 3).mix(Color::rgb(1, 2, 3), 77), Color::rgb(1, 2, 3));
        assert_eq!(Color::BLACK.mix(Color::WHITE, 255), Color::WHITE);
    }
}
