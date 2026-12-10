//! PC Screen Font (PSF1 and PSF2): the bitmap font Catnip falls back to
//! when a TrueType font cannot be used (DESIGN.md, Fonts and text).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// A bitmap font: fixed-size glyphs, one bit per pixel.
#[derive(Debug, Clone)]
pub struct Psf {
    width: u32,
    height: u32,
    /// Bytes per glyph row.
    row_bytes: usize,
    glyphs: Vec<u8>,
    count: usize,
    /// Characters to glyph numbers; without a table, glyph n is character n.
    map: Option<BTreeMap<char, usize>>,
}

const PSF1_MAGIC: [u8; 2] = [0x36, 0x04];
const PSF2_MAGIC: [u8; 4] = [0x72, 0xB5, 0x4A, 0x86];

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

impl Psf {
    /// Parses a PSF1 or PSF2 file.
    pub fn parse(b: &[u8]) -> Result<Self, &'static str> {
        if b.starts_with(&PSF2_MAGIC) {
            Self::parse2(b)
        } else if b.starts_with(&PSF1_MAGIC) {
            Self::parse1(b)
        } else {
            Err("not a PSF font")
        }
    }

    fn parse1(b: &[u8]) -> Result<Self, &'static str> {
        let mode = *b.get(2).ok_or("truncated PSF font")?;
        let height = u32::from(*b.get(3).ok_or("truncated PSF font")?);
        let count = if mode & 1 != 0 { 512 } else { 256 };
        let size = height as usize * count;
        let glyphs = b.get(4..4 + size).ok_or("truncated PSF font")?.to_vec();
        let map = if mode & 2 != 0 {
            let mut map = BTreeMap::new();
            let mut glyph = 0;
            let mut sequence = false;
            for &pair in b[4 + size..].as_chunks::<2>().0 {
                match u16::from_le_bytes(pair) {
                    0xFFFF => {
                        glyph += 1;
                        sequence = false;
                    }
                    0xFFFE => sequence = true,
                    unit if !sequence => {
                        if let Some(c) = char::from_u32(u32::from(unit)) {
                            map.entry(c).or_insert(glyph);
                        }
                    }
                    _ => {}
                }
            }
            Some(map)
        } else {
            None
        };
        if height == 0 {
            return Err("PSF font with zero height");
        }
        Ok(Self { width: 8, height, row_bytes: 1, glyphs, count, map })
    }

    fn parse2(b: &[u8]) -> Result<Self, &'static str> {
        let field = |i: usize| u32_at(b, 4 + 4 * i).ok_or("truncated PSF font");
        let (header, flags, count, glyph_bytes, height, width) =
            (field(1)? as usize, field(2)?, field(3)? as usize, field(4)? as usize, field(5)?, field(6)?);
        if width == 0 || height == 0 || width > 64 || height > 128 || count == 0 || count > 65536 {
            return Err("PSF font with an unusable size");
        }
        let row_bytes = width.div_ceil(8) as usize;
        if glyph_bytes != row_bytes * height as usize {
            return Err("PSF glyph size does not match its width and height");
        }
        let end = header.checked_add(count * glyph_bytes).ok_or("truncated PSF font")?;
        let glyphs = b.get(header..end).ok_or("truncated PSF font")?.to_vec();
        let map = if flags & 1 != 0 {
            let mut map = BTreeMap::new();
            let mut glyph = 0;
            let table = &b[end..];
            let mut at = 0;
            while at < table.len() && glyph < count {
                match table[at] {
                    0xFF => {
                        glyph += 1;
                        at += 1;
                    }
                    // A sequence (0xFE …) runs to the glyph's end: skip it.
                    0xFE => {
                        while at < table.len() && table[at] != 0xFF {
                            at += 1;
                        }
                    }
                    first => {
                        let len = match first {
                            0x00..=0x7F => 1,
                            0xC0..=0xDF => 2,
                            0xE0..=0xEF => 3,
                            0xF0..=0xF7 => 4,
                            _ => 1,
                        };
                        if let Some(c) = table
                            .get(at..at + len)
                            .and_then(|s| core::str::from_utf8(s).ok())
                            .and_then(|s| s.chars().next())
                        {
                            map.entry(c).or_insert(glyph);
                        }
                        at += len;
                    }
                }
            }
            Some(map)
        } else {
            None
        };
        Ok(Self { width, height, row_bytes, glyphs, count, map })
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    /// The glyph number for `c`, if the font has one.
    #[must_use]
    pub fn glyph(&self, c: char) -> Option<usize> {
        match &self.map {
            Some(map) => map.get(&c).copied(),
            None => Some(c as usize).filter(|&g| g < self.count),
        }
    }

    /// Glyph `index` as a coverage mask (0 or 255), `scale` times its size.
    #[must_use]
    pub fn mask(&self, index: usize, scale: u32) -> Vec<u8> {
        let (w, h, s) = (self.width as usize, self.height as usize, scale.max(1) as usize);
        let mut out = alloc::vec![0u8; w * s * h * s];
        let size = self.row_bytes * h;
        let Some(bits) = self.glyphs.get(index * size..(index + 1) * size) else { return out };
        for y in 0..h * s {
            for x in 0..w * s {
                let (gx, gy) = (x / s, y / s);
                if bits[gy * self.row_bytes + gx / 8] & (0x80 >> (gx % 8)) != 0 {
                    out[y * w * s + x] = 255;
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundled_fallback() {
        let psf = Psf::parse(crate::assets::FALLBACK_FONT).unwrap();
        assert_eq!((psf.width(), psf.height()), (10, 20));
        let a = psf.glyph('A').unwrap();
        assert!(psf.mask(a, 1).contains(&255));
        assert_eq!(psf.mask(a, 2).len(), 20 * 40);
        assert!(psf.glyph('é').is_some());
        assert_eq!(psf.glyph('\u{FFFD}'), Some(0));
        assert_eq!(psf.glyph('\u{4E2D}'), None);
    }

    #[test]
    fn psf1_without_a_table() {
        let mut b = alloc::vec![0x36, 0x04, 0, 8];
        b.extend(core::iter::repeat_n(0u8, 8 * 256));
        b[4 + 8 * 65] = 0xFF; // first row of 'A'
        let psf = Psf::parse(&b).unwrap();
        let mask = psf.mask(psf.glyph('A').unwrap(), 1);
        assert_eq!(&mask[..8], &[255; 8]);
        assert_eq!(psf.glyph('\u{100}'), None);
        assert!(Psf::parse(&b[..100]).is_err());
        assert!(Psf::parse(b"nope").is_err());
    }
}
