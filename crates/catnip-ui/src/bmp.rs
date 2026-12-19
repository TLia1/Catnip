//! BMP: Windows bitmaps with 1, 4, 8, 16, 24 or 32 bits per pixel, either
//! uncompressed or with bit-field masks. RLE compression is not read.

use alloc::vec::Vec;

use crate::Image;
use crate::canvas::try_pixels;
use crate::image::{ImageError, check_size, premultiply};

const INVALID: ImageError = ImageError::Invalid("broken BMP file");

fn u16_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?)))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// One channel described by a bit mask: where it starts and how wide it is.
#[derive(Clone, Copy)]
struct Channel {
    shift: u32,
    bits: u32,
}

impl Channel {
    fn from_mask(mask: u32) -> Option<Self> {
        if mask == 0 {
            return None;
        }
        let shift = mask.trailing_zeros();
        let bits = (mask >> shift).trailing_ones();
        // A mask with holes is not a channel. (`bits` may be 32.)
        if (mask >> shift).checked_shr(bits).unwrap_or(0) != 0 {
            return None;
        }
        // Past 16 bits, the top 16 are plenty.
        let extra = bits.saturating_sub(16);
        Some(Self { shift: shift + extra, bits: bits - extra })
    }

    /// The channel's value in `pixel`, widened to 8 bits.
    fn get(self, pixel: u32) -> u8 {
        let max = (1u32 << self.bits) - 1;
        let v = (pixel >> self.shift) & max;
        ((v * 255 + max / 2) / max) as u8
    }
}

pub fn decode(b: &[u8]) -> Result<Image, ImageError> {
    let bmp = Bmp::parse(b)?;
    let mut pixels = try_pixels(bmp.len).ok_or(ImageError::OutOfMemory)?;
    bmp.each(|i, [r, g, bl, a]| {
        let alpha = u32::from(a);
        pixels[i] = (alpha << 24) | (premultiply(r, a) << 16) | (premultiply(g, a) << 8) | premultiply(bl, a);
    })?;
    Ok(Image::from_pixels(bmp.width, bmp.height, pixels))
}

/// A BMP as the firmware draws its logo (EDK2's `TranslateBmpToGopBlt`):
/// every pixel opaque, whatever its alpha says. Straight RGBA, four bytes
/// a pixel, for the handoff frame ([`crate::handoff`]).
pub fn decode_opaque(b: &[u8]) -> Result<(u32, u32, Vec<u8>), ImageError> {
    let bmp = Bmp::parse(b)?;
    let mut rgba = Vec::new();
    rgba.try_reserve_exact(bmp.len * 4).map_err(|_| ImageError::OutOfMemory)?;
    rgba.resize(bmp.len * 4, 0);
    bmp.each(|i, [r, g, bl, _]| rgba[i * 4..i * 4 + 4].copy_from_slice(&[r, g, bl, 255]))?;
    Ok((bmp.width, bmp.height, rgba))
}

/// Red, green, blue and alpha, where the file has bit masks.
type Channels = (Option<Channel>, Option<Channel>, Option<Channel>, Option<Channel>);

/// A BMP file's header, checked, and its pixel data.
struct Bmp<'a> {
    width: u32,
    height: u32,
    len: usize,
    bpp: u32,
    top_down: bool,
    stride: usize,
    data: &'a [u8],
    palette: Vec<[u8; 4]>,
    channels: Option<Channels>,
}

impl<'a> Bmp<'a> {
    fn parse(b: &'a [u8]) -> Result<Self, ImageError> {
        let offset = u32_at(b, 10).ok_or(INVALID)? as usize;
        let header = u32_at(b, 14).ok_or(INVALID)? as usize;
        if !matches!(header, 40 | 52 | 56 | 108 | 124) {
            return Err(ImageError::Invalid("unsupported BMP header (OS/2 or very old)"));
        }
        let width = u32_at(b, 18).ok_or(INVALID)? as i32;
        let height = u32_at(b, 22).ok_or(INVALID)? as i32;
        let bpp = u16_at(b, 28).ok_or(INVALID)?;
        let compression = u32_at(b, 30).ok_or(INVALID)?;
        let colors_used = u32_at(b, 46).ok_or(INVALID)?;
        if width <= 0 || height == 0 || height == i32::MIN {
            return Err(INVALID);
        }
        let top_down = height < 0;
        let (w, h) = (width as u32, height.unsigned_abs());
        let len = check_size(w, h)?;

        // Bit fields: in the header from V2 on, or just after a 40-byte header.
        let masks = match compression {
            0 => None,
            3 | 6 => {
                let at = 14 + 40;
                let red = u32_at(b, at).ok_or(INVALID)?;
                let green = u32_at(b, at + 4).ok_or(INVALID)?;
                let blue = u32_at(b, at + 8).ok_or(INVALID)?;
                let alpha = if header >= 56 || compression == 6 { u32_at(b, at + 12).unwrap_or(0) } else { 0 };
                Some((red, green, blue, alpha))
            }
            _ => return Err(ImageError::Invalid("compressed BMP files are not supported")),
        };
        let masks = match (masks, bpp) {
            (Some(m), 16 | 32) => Some(m),
            (Some(_), _) => return Err(INVALID),
            (None, 16) => Some((0x7C00, 0x03E0, 0x001F, 0)),
            (None, _) => None,
        };

        let palette: Vec<[u8; 4]> = if bpp <= 8 {
            let count = if colors_used == 0 { 1usize << bpp } else { (colors_used as usize).min(256) };
            let at = 14 + header + if compression == 3 && header == 40 { 12 } else { 0 };
            (0..count)
                .map(|i| b.get(at + i * 4..at + i * 4 + 4).map(|c| [c[2], c[1], c[0], 255]).ok_or(INVALID))
                .collect::<Result<_, _>>()?
        } else {
            Vec::new()
        };
        if !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
            return Err(ImageError::Invalid("unsupported BMP bit depth"));
        }

        let stride = (u64::from(bpp) * u64::from(w)).div_ceil(32) as usize * 4;
        let data = b.get(offset..).ok_or(INVALID)?;
        if data.len() < stride * h as usize {
            return Err(ImageError::Invalid("the BMP file is cut short"));
        }
        let channels = masks.map(|(r, g, bl, a)| {
            (Channel::from_mask(r), Channel::from_mask(g), Channel::from_mask(bl), Channel::from_mask(a))
        });
        Ok(Self { width: w, height: h, len, bpp, top_down, stride, data, palette, channels })
    }

    /// Calls `put` with each pixel's index, top row first, and its straight RGBA.
    fn each(&self, mut put: impl FnMut(usize, [u8; 4])) -> Result<(), ImageError> {
        let (w, h, bpp) = (self.width as usize, self.height as usize, self.bpp);
        for y in 0..h {
            let src_row = if self.top_down { y } else { h - 1 - y };
            let row = &self.data[src_row * self.stride..(src_row + 1) * self.stride];
            for x in 0..w {
                let pixel = match bpp {
                    1 | 4 | 8 => {
                        let bit = x * bpp as usize;
                        let byte = row[bit / 8];
                        let index = (byte >> (8 - bpp as usize - bit % 8)) & ((1u16 << bpp) - 1) as u8;
                        *self.palette.get(index as usize).ok_or(INVALID)?
                    }
                    24 => [row[x * 3 + 2], row[x * 3 + 1], row[x * 3], 255],
                    _ => {
                        let pixel = if bpp == 16 {
                            u16_at(row, x * 2).ok_or(INVALID)?
                        } else {
                            u32_at(row, x * 4).ok_or(INVALID)?
                        };
                        match self.channels {
                            Some((r, g, bl, a)) => [
                                r.map_or(0, |c| c.get(pixel)),
                                g.map_or(0, |c| c.get(pixel)),
                                bl.map_or(0, |c| c.get(pixel)),
                                a.map_or(255, |c| c.get(pixel)),
                            ],
                            // Plain 32-bit: blue, green, red and an unused byte.
                            None => [(pixel >> 16) as u8, (pixel >> 8) as u8, pixel as u8, 255],
                        }
                    }
                };
                put(y * w + x, pixel);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;
    use alloc::vec;

    /// A BMP with a 40-byte header around `pixels`, `bpp` bits each.
    fn bmp(w: i32, h: i32, bpp: u16, compression: u32, extra: &[u8], pixels: &[u8]) -> Vec<u8> {
        let offset = 14 + 40 + extra.len();
        let mut b = vec![b'B', b'M'];
        b.extend(((offset + pixels.len()) as u32).to_le_bytes());
        b.extend([0; 4]);
        b.extend((offset as u32).to_le_bytes());
        b.extend(40u32.to_le_bytes());
        b.extend(w.to_le_bytes());
        b.extend(h.to_le_bytes());
        b.extend(1u16.to_le_bytes());
        b.extend(bpp.to_le_bytes());
        b.extend(compression.to_le_bytes());
        b.extend([0; 20]);
        b.extend(extra);
        b.extend(pixels);
        b
    }

    #[test]
    fn depths() {
        // 24-bit, bottom-up: the first row in the file is the bottom one.
        let image = decode(&bmp(1, 2, 24, 0, &[], &[0, 0, 255, 0, 0, 255, 0, 0])).unwrap();
        assert_eq!(image.pixels(), &[Color::rgb(0, 255, 0).premul(), Color::rgb(255, 0, 0).premul()]);
        // 32-bit with an alpha mask, top-down.
        let masks: Vec<u8> = [0x00FF_0000u32, 0xFF00, 0xFF].iter().flat_map(|m| m.to_le_bytes()).collect();
        let image = decode(&bmp(1, -1, 32, 3, &masks, &[10, 20, 30, 99])).unwrap();
        assert_eq!(image.pixels(), &[Color::rgb(30, 20, 10).premul()]);
        // 8-bit with a two-colour palette.
        let palette = [0, 0, 0, 0, 255, 255, 255, 0];
        let mut b = bmp(2, 1, 8, 0, &palette, &[1, 0, 0, 0]);
        b[46] = 2; // colours used
        let image = decode(&b).unwrap();
        assert_eq!(image.pixels(), &[Color::WHITE.premul(), Color::BLACK.premul()]);
        // 1-bit.
        let mut b = bmp(3, 1, 1, 0, &palette, &[0b1010_0000, 0, 0, 0]);
        b[46] = 2;
        let image = decode(&b).unwrap();
        assert_eq!(image.pixels(), &[Color::WHITE.premul(), Color::BLACK.premul(), Color::WHITE.premul()]);
        // 16-bit 5-5-5 by default.
        let image = decode(&bmp(1, 1, 16, 0, &[], &[0x00, 0x7C, 0, 0])).unwrap();
        assert_eq!(image.pixels(), &[Color::rgb(255, 0, 0).premul()]);
        // A channel mask covering all 32 bits (the fuzzer's): read from its
        // top 16 bits, and nothing overflows.
        let masks: Vec<u8> = [u32::MAX, 0, 0].iter().flat_map(|m| m.to_le_bytes()).collect();
        let image = decode(&bmp(1, 1, 32, 3, &masks, &[0, 0, 0x80, 0xFF])).unwrap();
        assert_eq!(image.pixels(), &[Color::rgb(255, 0, 0).premul()]);
        let image = decode(&bmp(1, 1, 32, 3, &masks, &[0xFF, 0xFF, 0x7F, 0x00])).unwrap();
        assert_eq!(image.pixels(), &[Color::rgb(0, 0, 0).premul()]);
    }

    #[test]
    fn opaque_as_the_firmware_draws_it() {
        // 32-bit with an alpha mask that says transparent: drawn opaque.
        let masks: Vec<u8> = [0x00FF_0000u32, 0xFF00, 0xFF, 0xFF00_0000].iter().flat_map(|m| m.to_le_bytes()).collect();
        let mut b = bmp(2, -1, 32, 3, &masks, &[10, 20, 30, 0, 40, 50, 60, 128]);
        b[14..18].copy_from_slice(&56u32.to_le_bytes());
        assert_eq!(decode(&b).unwrap().pixels()[0] >> 24, 0, "the image decoder keeps the alpha");
        assert_eq!(decode_opaque(&b).unwrap(), (2, 1, vec![30, 20, 10, 255, 60, 50, 40, 255]));
        assert!(decode_opaque(b"BM").is_err());
    }

    #[test]
    fn broken_files_are_errors() {
        assert!(decode(b"BM").is_err());
        assert!(decode(&bmp(4, 4, 24, 0, &[], &[0; 10])).is_err(), "cut short");
        assert!(decode(&bmp(1, 1, 24, 1, &[], &[0; 4])).is_err(), "RLE");
        assert!(decode(&bmp(0, 1, 24, 0, &[], &[0; 4])).is_err());
        assert!(decode(&bmp(1, 1, 7, 0, &[], &[0; 4])).is_err());
        assert!(decode(&bmp(100_000, 1, 24, 0, &[], &[0; 4])).is_err());
    }
}
