//! Decoded images: PNG, QOI and BMP, premultiplied, scaled once to the size
//! they are drawn at (DESIGN.md, Images).
//!
//! Every decoder reads untrusted files from the ESP, so each is fuzzed, and
//! [`decode`] refuses images over [`MAX_SIDE`] pixels a side or
//! [`MAX_BYTES`] decoded before allocating anything. Running out of memory
//! is an error, not a crash: the caller drops the image and keeps the text.

use alloc::vec::Vec;
use core::fmt;

use crate::canvas::try_pixels;
use crate::color::{Color, mul255};

/// The longest side Catnip decodes.
pub const MAX_SIDE: u32 = 8192;
/// The most memory one decoded image may take.
pub const MAX_BYTES: usize = 128 * 1024 * 1024;

/// Why an image could not be used.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageError {
    /// Not PNG, QOI or BMP.
    UnknownFormat,
    /// A PNG, QOI or BMP file that is broken or uses a feature Catnip does
    /// not read (such as interlaced PNG).
    Invalid(&'static str),
    /// Over [`MAX_SIDE`] or [`MAX_BYTES`], or empty.
    TooLarge {
        width: u32,
        height: u32,
    },
    OutOfMemory,
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownFormat => f.write_str("not a PNG, QOI or BMP image"),
            Self::Invalid(why) => write!(f, "invalid image: {why}"),
            Self::TooLarge { width, height } => {
                write!(f, "{width}x{height} is too large (at most {MAX_SIDE}x{MAX_SIDE} and {} MiB)", MAX_BYTES >> 20)
            }
            Self::OutOfMemory => f.write_str("out of memory"),
        }
    }
}

/// A premultiplied image, `0xAARRGGBB` per pixel, `width` per row.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Image").field("width", &self.width).field("height", &self.height).finish_non_exhaustive()
    }
}

/// How an image fills an area (`background.fit`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Fit {
    /// Scaled to cover the whole area, cropped evenly on the sides that overflow.
    #[default]
    Cover,
    /// Scaled to fit inside the area, centred.
    Contain,
    /// Scaled to the area's exact size, aspect ratio ignored.
    Stretch,
    /// At its own size, centred, cropped if larger.
    Center,
    /// At its own size, repeated from the top-left corner.
    Tile,
}

impl Fit {
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "cover" => Self::Cover,
            "contain" => Self::Contain,
            "stretch" => Self::Stretch,
            "center" => Self::Center,
            "tile" => Self::Tile,
            _ => return None,
        })
    }
}

/// Checks a size against the limits before anything is allocated.
pub(crate) fn check_size(width: u32, height: u32) -> Result<usize, ImageError> {
    let too_large = ImageError::TooLarge { width, height };
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(too_large);
    }
    let len = width as usize * height as usize;
    if len * 4 > MAX_BYTES {
        return Err(too_large);
    }
    Ok(len)
}

/// Decodes a PNG, QOI or BMP file, recognised by its first bytes.
pub fn decode(bytes: &[u8]) -> Result<Image, ImageError> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        decode_png(bytes)
    } else if bytes.starts_with(b"qoif") {
        decode_qoi(bytes)
    } else if bytes.starts_with(b"BM") {
        crate::bmp::decode(bytes)
    } else {
        Err(ImageError::UnknownFormat)
    }
}

fn decode_png(bytes: &[u8]) -> Result<Image, ImageError> {
    let invalid = |e: minipng::Error| ImageError::Invalid(png_error(&e));
    let header = minipng::decode_png_header(bytes).map_err(invalid)?;
    check_size(header.width(), header.height())?;
    let need = header.required_bytes_rgba8bpc();
    if need > MAX_BYTES + MAX_BYTES / 2 {
        return Err(ImageError::TooLarge { width: header.width(), height: header.height() });
    }
    let mut buf = Vec::new();
    buf.try_reserve_exact(need).map_err(|_| ImageError::OutOfMemory)?;
    buf.resize(need, 0);
    let mut data = minipng::decode_png(bytes, &mut buf).map_err(invalid)?;
    data.convert_to_rgba8bpc().map_err(invalid)?;
    Image::from_rgba(data.width(), data.height(), data.pixels())
}

fn png_error(e: &minipng::Error) -> &'static str {
    use minipng::Error as E;
    match e {
        E::UnsupportedInterlace => "interlaced PNG is not supported",
        E::NotPng => "not a PNG file",
        E::UnexpectedEof | E::UnexpectedEob | E::BadChunkSize => "the PNG file is cut short",
        E::BadAdlerChecksum => "bad checksum in the PNG data",
        _ => "broken PNG data",
    }
}

fn decode_qoi(bytes: &[u8]) -> Result<Image, ImageError> {
    let invalid = |_: qoi::Error| ImageError::Invalid("broken QOI data");
    let mut decoder = qoi::Decoder::new(bytes).map_err(invalid)?.with_channels(qoi::Channels::Rgba);
    let header = *decoder.header();
    let len = check_size(header.width, header.height)?;
    let mut buf = Vec::new();
    buf.try_reserve_exact(len * 4).map_err(|_| ImageError::OutOfMemory)?;
    buf.resize(len * 4, 0);
    decoder.decode_to_buf(&mut buf).map_err(invalid)?;
    Image::from_rgba(header.width, header.height, &buf)
}

impl Image {
    /// An image from straight-alpha RGBA bytes, four per pixel.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Result<Self, ImageError> {
        let len = check_size(width, height)?;
        if rgba.len() < len * 4 {
            return Err(ImageError::Invalid("fewer pixels than the size says"));
        }
        let mut pixels = try_pixels(len).ok_or(ImageError::OutOfMemory)?;
        for (p, &[r, g, b, a]) in pixels.iter_mut().zip(rgba.as_chunks::<4>().0) {
            *p = Color::rgba(r, g, b, a).premul();
        }
        Ok(Self { width, height, pixels })
    }

    /// An image from premultiplied pixels.
    pub(crate) fn from_pixels(width: u32, height: u32, pixels: Vec<u32>) -> Self {
        debug_assert_eq!(pixels.len(), width as usize * height as usize);
        Self { width, height, pixels }
    }

    #[must_use]
    pub fn width(&self) -> u32 {
        self.width
    }

    #[must_use]
    pub fn height(&self) -> u32 {
        self.height
    }

    #[must_use]
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// The image resampled to `width` x `height`: averaging the covered
    /// area when shrinking, bilinear when enlarging, each axis on its own.
    pub fn scaled(&self, width: u32, height: u32) -> Result<Image, ImageError> {
        let len = check_size(width, height)?;
        if width == self.width && height == self.height {
            return Ok(self.clone());
        }
        let xs = weights(self.width, width);
        let ys = weights(self.height, height);
        // Rows first, into an image `width` wide and as tall as the source.
        let mut wide = try_pixels(width as usize * self.height as usize).ok_or(ImageError::OutOfMemory)?;
        for y in 0..self.height as usize {
            let src = &self.pixels[y * self.width as usize..(y + 1) * self.width as usize];
            for (x, taps) in xs.iter().enumerate() {
                wide[y * width as usize + x] = resample(taps.iter().map(|&(i, w)| (src[i as usize], w)));
            }
        }
        let mut out = try_pixels(len).ok_or(ImageError::OutOfMemory)?;
        for (y, taps) in ys.iter().enumerate() {
            for x in 0..width as usize {
                out[y * width as usize + x] =
                    resample(taps.iter().map(|&(i, w)| (wide[i as usize * width as usize + x], w)));
            }
        }
        Ok(Image { width, height, pixels: out })
    }

    /// The image laid into an area `width` x `height` as `fit` says, as an
    /// image exactly that size (transparent where the image does not reach).
    pub fn fit(&self, width: u32, height: u32, fit: Fit) -> Result<Image, ImageError> {
        let len = check_size(width, height)?;
        let (w, h) = (u64::from(self.width), u64::from(self.height));
        let (aw, ah) = (u64::from(width), u64::from(height));
        let scaled = match fit {
            Fit::Stretch => return self.scaled(width, height),
            Fit::Center | Fit::Tile => self.clone(),
            Fit::Cover | Fit::Contain => {
                // Compare the aspect ratios w/h and aw/ah without dividing.
                let wider = w * ah > aw * h;
                let fit_width = wider == (fit == Fit::Contain);
                let (sw, sh) = if fit_width { (aw, (h * aw).div_ceil(w)) } else { ((w * ah).div_ceil(h), ah) };
                self.scaled(sw.clamp(1, u64::from(MAX_SIDE)) as u32, sh.clamp(1, u64::from(MAX_SIDE)) as u32)?
            }
        };
        let mut out = try_pixels(len).ok_or(ImageError::OutOfMemory)?;
        let (sw, sh) = (scaled.width as i64, scaled.height as i64);
        let (ox, oy) = if fit == Fit::Tile { (0, 0) } else { ((aw as i64 - sw) / 2, (ah as i64 - sh) / 2) };
        for y in 0..ah as i64 {
            for x in 0..aw as i64 {
                let (mut sx, mut sy) = (x - ox, y - oy);
                if fit == Fit::Tile {
                    sx %= sw;
                    sy %= sh;
                } else if sx < 0 || sy < 0 || sx >= sw || sy >= sh {
                    continue;
                }
                out[(y * aw as i64 + x) as usize] = scaled.pixels[(sy * sw + sx) as usize];
            }
        }
        Ok(Image { width, height, pixels: out })
    }
}

/// Sums weighted pixels; the weights add up to 65536.
fn resample(taps: impl Iterator<Item = (u32, u32)>) -> u32 {
    let mut acc = [0u32; 4];
    for (pixel, w) in taps {
        for (i, a) in acc.iter_mut().enumerate() {
            *a += ((pixel >> (i * 8)) & 0xFF) * w;
        }
    }
    let mut out = 0;
    for (i, a) in acc.iter().enumerate() {
        out |= (((a + 32768) >> 16).min(255)) << (i * 8);
    }
    // Rounding can leave a channel just above alpha; keep it premultiplied.
    let alpha = out >> 24;
    let clamp = |c: u32| c.min(alpha);
    (alpha << 24) | (clamp((out >> 16) & 0xFF) << 16) | (clamp((out >> 8) & 0xFF) << 8) | clamp(out & 0xFF)
}

/// For each output pixel along one axis, the source pixels it takes and
/// their weights, which add up to 65536.
fn weights(src: u32, dst: u32) -> Vec<Vec<(u32, u32)>> {
    let mut all = Vec::with_capacity(dst as usize);
    let (s, d) = (u64::from(src), u64::from(dst));
    for i in 0..d {
        let mut taps = Vec::new();
        if dst <= src {
            // Box filter: output pixel i covers [i*s, (i+1)*s) in units
            // where each source pixel is d wide.
            let (lo, hi) = (i * s, (i + 1) * s);
            let mut j = lo / d;
            while j * d < hi && j < s {
                let overlap = hi.min((j + 1) * d) - lo.max(j * d);
                taps.push((j as u32, (overlap * 65536 / s) as u32));
                j += 1;
            }
        } else {
            // Bilinear: the output pixel's centre in source coordinates,
            // in 1/65536 of a pixel.
            let pos = ((2 * i + 1) * s * 65536).saturating_sub(d * 65536) / (2 * d);
            let j = (pos >> 16).min(s - 1);
            let frac = (pos & 0xFFFF) as u32;
            let next = (j + 1).min(s - 1);
            taps.push((j as u32, 65536 - frac));
            if frac > 0 {
                taps.push((next as u32, frac));
            }
        }
        // Truncation loses a little; give it to the largest tap.
        let total: u32 = taps.iter().map(|&(_, w)| w).sum();
        if let Some(max) = taps.iter_mut().max_by_key(|(_, w)| *w) {
            max.1 += 65536u32.saturating_sub(total);
        }
        all.push(taps);
    }
    all
}

/// Premultiplies one straight-alpha channel.
pub(crate) fn premultiply(channel: u8, alpha: u8) -> u32 {
    mul255(u32::from(channel), u32::from(alpha))
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn solid(w: u32, h: u32, c: Color) -> Image {
        Image::from_pixels(w, h, vec![c.premul(); (w * h) as usize])
    }

    #[test]
    fn broken_deflate_streams_are_errors() {
        // From the fuzzer (fuzz/seeds/image): minipng 1.0.0 panicked on
        // both; third_party/minipng refuses them.
        // Code lengths that do not fit their code.
        const OVERSUBSCRIBED: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
            0x00, 0x80, 0x00, 0x00, 0x00, 0x80, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x54, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xed, 0x9d, 0x4f, 0x8a, 0xd3, 0xd2, 0x42, 0x27, 0xf1, 0x30, 0x42,
            0x4d, 0x46, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x8c, 0x36, 0x00, 0x71, 0x6f, 0x69, 0x66, 0x00, 0x00, 0x01,
            0x06, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x2c, 0xed, 0x03, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0xd9, 0xff, 0xff, 0xff, 0xbd, 0xb2, 0x32, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x97, 0xa6, 0x66, 0x6b, 0x04, 0x1e, 0x00, 0x00, 0x00, 0x14, 0x87, 0x3f, 0x8c, 0x1e, 0x45, 0x4e, 0x44, 0xae,
            0x42, 0x60, 0x82,
        ];
        // More code lengths than deflate has codes.
        const TOO_MANY_CODES: &[u8] = &[
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00,
            0x00, 0x80, 0x00, 0x00, 0x00, 0x80, 0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x54, 0x49, 0x44, 0x41, 0x54, 0x78, 0xda, 0xda, 0xda, 0xda, 0xff, 0xff, 0xff, 0x00, 0x00, 0x00, 0xff, 0xff,
            0xda, 0x00, 0x3b, 0xda, 0xda, 0xda, 0xda, 0x7e, 0x7e, 0x47, 0x7e, 0x7e, 0x7e, 0x7e, 0x8d, 0x74, 0x70, 0x02,
            0x00, 0x54, 0x42, 0x90, 0xc0, 0x7c, 0x33, 0x00, 0x94, 0x09, 0x06, 0x42, 0x15, 0x04, 0x7e, 0x7e, 0x7e, 0x7e,
            0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0x7e, 0xd7, 0x7e, 0x7e, 0x7e,
            0xda, 0xda, 0xda, 0xda, 0xda, 0xda, 0xda, 0xda, 0xda, 0xda, 0xda, 0xda, 0x00, 0x00, 0x00, 0x00, 0x00, 0xff,
            0xff, 0x42, 0x25, 0x4d, 0x4a, 0x00, 0x08, 0x53, 0x5c, 0x40, 0x10, 0x50,
        ];
        assert!(decode(OVERSUBSCRIBED).is_err());
        assert!(decode(TOO_MANY_CODES).is_err());
    }

    #[test]
    fn limits_come_first() {
        assert_eq!(check_size(0, 10), Err(ImageError::TooLarge { width: 0, height: 10 }));
        assert!(check_size(8192, 4096).is_ok());
        assert!(check_size(8193, 1).is_err());
        assert!(check_size(8192, 8192).is_err(), "256 MiB decoded");
        assert_eq!(decode(b"GIF89a"), Err(ImageError::UnknownFormat));
        assert!(matches!(decode(b"\x89PNG\r\n\x1a\n"), Err(ImageError::Invalid(_))));
        assert!(matches!(decode(b"qoif"), Err(ImageError::Invalid(_))));
    }

    #[test]
    fn qoi_roundtrip() {
        let rgba: Vec<u8> = (0..16u8).flat_map(|i| [i * 16, 255 - i * 16, 7, 255]).collect();
        let encoded = qoi::encode_to_vec(&rgba, 4, 4).unwrap();
        let image = decode(&encoded).unwrap();
        assert_eq!((image.width(), image.height()), (4, 4));
        assert_eq!(image.pixels()[5], Color::rgba(80, 175, 7, 255).premul());
    }

    #[test]
    fn png_decodes() {
        // A 2x1 RGBA PNG: one opaque red pixel and one half-transparent green one.
        let png = crate::testdata::png_2x1();
        let image = decode(&png).unwrap();
        assert_eq!((image.width(), image.height()), (2, 1));
        assert_eq!(image.pixels()[0], Color::rgb(255, 0, 0).premul());
        assert_eq!(image.pixels()[1], Color::rgba(0, 255, 0, 128).premul());
    }

    #[test]
    fn scaling_keeps_colours() {
        let red = Color::rgb(255, 0, 0);
        for (w, h) in [(1, 1), (3, 7), (100, 1), (37, 64)] {
            let image = solid(10, 13, red).scaled(w, h).unwrap();
            assert!(image.pixels().iter().all(|&p| p == red.premul()), "{w}x{h}");
        }
        // A black and white checkerboard averages to grey when halved.
        let mut px = Vec::new();
        for y in 0..4 {
            for x in 0..4 {
                px.push(if (x + y) % 2 == 0 { Color::WHITE } else { Color::BLACK }.premul());
            }
        }
        let half = Image::from_pixels(4, 4, px).scaled(2, 2).unwrap();
        let grey = crate::color::unpremul(half.pixels()[0]);
        assert!(grey.r.abs_diff(128) <= 1, "{grey:?}");
        // Enlarging a gradient keeps it monotonic.
        let ramp = Image::from_pixels(2, 1, vec![Color::BLACK.premul(), Color::WHITE.premul()]);
        let big = ramp.scaled(10, 1).unwrap();
        let reds: Vec<u8> = big.pixels().iter().map(|&p| crate::color::unpremul(p).r).collect();
        assert!(reds.windows(2).all(|w| w[0] <= w[1]), "{reds:?}");
        assert_eq!((reds[0], reds[9]), (0, 255));
    }

    #[test]
    fn fit_modes() {
        let wide = solid(40, 10, Color::WHITE);
        let contain = wide.fit(20, 20, Fit::Contain).unwrap();
        // 20x5 in the middle: rows 7..12 drawn, the rest transparent.
        assert_eq!(contain.pixels()[0], 0);
        assert_eq!(contain.pixels()[10 * 20 + 10], Color::WHITE.premul());
        let cover = wide.fit(20, 20, Fit::Cover).unwrap();
        assert!(cover.pixels().iter().all(|&p| p == Color::WHITE.premul()));
        let center = wide.fit(20, 20, Fit::Center).unwrap();
        assert_eq!(center.pixels()[0], 0);
        assert_eq!(center.pixels()[10 * 20], Color::WHITE.premul());
        let tile = solid(3, 3, Color::WHITE).fit(10, 10, Fit::Tile).unwrap();
        assert!(tile.pixels().iter().all(|&p| p == Color::WHITE.premul()));
        assert_eq!(Fit::parse("tile"), Some(Fit::Tile));
        assert_eq!(Fit::parse("fill"), None);
    }
}
