//! The handoff frame (DESIGN.md, Handoff): the last frame Catnip shows
//! before the OS, made to be drawn again, pixel for pixel, by a splash
//! that starts later (Mlem). One colour, and at most one picture,
//! unscaled, blended with one formula on 8-bit sRGB values with straight
//! alpha:
//!
//! ```text
//! out = (picture × alpha + colour × (255 − alpha) + 127) / 255
//! ```
//!
//! Nothing that two implementations could do differently: no scaling, no
//! gamma, no premultiplied alpha. So the pictures are decoded here into
//! straight RGBA, not with [`crate::image`], and only from files whose
//! decoding leaves no choice: PNG with 8 bits per channel (or a palette),
//! and the firmware's BMP, opaque as the firmware draws it.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use catnip_core::handoff::{Bgrt, Frame, Mode, Placed, Rect, Source};
use catnip_core::sha256;

use crate::canvas::Canvas;
use crate::color::Color;
use crate::files::{FileError, Files};
use crate::image::{ImageError, check_size};
use crate::theme::{ColorSpec, FileRef, Paint, Theme};

/// The largest picture file read.
pub const MAX_FILE: usize = 16 << 20;
/// The largest scale with a picture of its own: `logo@4x.png`.
pub const MAX_SCALE: u32 = 4;

/// A picture of the handoff frame: straight RGBA, four bytes a pixel.
#[derive(Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl core::fmt::Debug for Picture {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Picture({}x{})", self.width, self.height)
    }
}

/// A theme's picture: a PNG with 8 bits per channel, or with a palette.
/// Others are refused: a 16-bit channel or a grey of 1 to 4 bits can be
/// brought to 8 bits in more than one way, and a `tRNS` chunk outside a
/// palette is not read by every decoder.
pub fn decode_png(bytes: &[u8]) -> Result<Picture, ImageError> {
    use minipng::{BitDepth, ColorType};
    let invalid = |_: minipng::Error| ImageError::Invalid("broken PNG data");
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err(ImageError::Invalid("not a PNG file"));
    }
    let header = minipng::decode_png_header(bytes).map_err(invalid)?;
    let indexed = header.color_type() == ColorType::Indexed;
    if !indexed && header.bit_depth() != BitDepth::Eight {
        return Err(ImageError::Invalid("the handoff picture needs 8 bits per channel"));
    }
    if !indexed && has_chunk(bytes, b"tRNS") {
        return Err(ImageError::Invalid("the handoff picture cannot have a tRNS chunk: give it an alpha channel"));
    }
    let len = check_size(header.width(), header.height())?;
    let need = header.required_bytes_rgba8bpc();
    let mut buf = Vec::new();
    buf.try_reserve_exact(need).map_err(|_| ImageError::OutOfMemory)?;
    buf.resize(need, 0);
    let mut data = minipng::decode_png(bytes, &mut buf).map_err(invalid)?;
    data.convert_to_rgba8bpc().map_err(invalid)?;
    let rgba = data.pixels().get(..len * 4).ok_or(ImageError::Invalid("broken PNG data"))?.to_vec();
    Ok(Picture { width: data.width(), height: data.height(), rgba })
}

/// Whether a PNG file has a chunk of that type before its image data.
fn has_chunk(png: &[u8], kind: &[u8; 4]) -> bool {
    let mut at = 8;
    while let Some(head) = png.get(at..at + 8) {
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        if &head[4..8] == kind {
            return true;
        }
        if &head[4..8] == b"IDAT" {
            return false;
        }
        at = at.saturating_add(12).saturating_add(length);
    }
    false
}

/// The firmware's logo: a BMP, every pixel opaque.
pub fn decode_bmp(bytes: &[u8]) -> Result<Picture, ImageError> {
    let (width, height, rgba) = crate::bmp::decode_opaque(bytes)?;
    Ok(Picture { width, height, rgba })
}

/// One channel of a picture's pixel over the colour.
#[must_use]
pub fn blend(picture: u8, alpha: u8, colour: u8) -> u8 {
    let (p, a, c) = (u32::from(picture), u32::from(alpha), u32::from(colour));
    ((p * a + c * (255 - a) + 127) / 255) as u8
}

/// `[handoff] color`; unset, the background's colour if it is one, else
/// `$bg`. Its alpha is ignored: the frame is opaque.
#[must_use]
pub fn theme_colour(theme: &Theme) -> Color {
    let spec = match (&theme.handoff.color, &theme.background.color) {
        (Some(spec), _) | (None, Paint::Solid(spec)) => spec.clone(),
        (None, Paint::Linear { .. }) => ColorSpec::palette("bg"),
    };
    let colour = crate::gui::colour_of(theme, &spec);
    Color::rgb(colour.r, colour.g, colour.b)
}

/// The files of a handoff picture, the one for scale 1 first:
/// `logo.png`, `logo@2x.png` up to `logo@4x.png`.
#[must_use]
pub fn variants(path: &str) -> Vec<(u32, String)> {
    let name_at = path.rfind('/').map_or(0, |slash| slash + 1);
    let (stem, extension) = match path[name_at..].rfind('.') {
        Some(dot) if dot > 0 => path.split_at(name_at + dot),
        _ => (path, ""),
    };
    let mut out = Vec::from([(1, String::from(path))]);
    out.extend((2..=MAX_SCALE).map(|scale| (scale, format!("{stem}@{scale}x{extension}"))));
    out
}

/// What the handoff frame is decided from.
pub struct Inputs<'a> {
    pub mode: Mode,
    pub theme: &'a Theme,
    /// The display scale, in thousandths ([`crate::theme::scale_permille`]).
    pub scale_permille: u32,
    pub files: &'a dyn Files,
    /// The BGRT and its image's bytes, if the firmware has one.
    pub bgrt: Option<(Bgrt, &'a [u8])>,
    /// The mode the firmware left, before Catnip set its own.
    pub firmware_mode: Option<(u32, u32)>,
    /// The mode Catnip leaves.
    pub screen: (u32, u32),
}

impl core::fmt::Debug for Inputs<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Inputs")
            .field("mode", &self.mode)
            .field("theme", &self.theme.id)
            .field("bgrt", &self.bgrt.map(|(bgrt, _)| bgrt))
            .field("firmware_mode", &self.firmware_mode)
            .field("screen", &self.screen)
            .finish_non_exhaustive()
    }
}

/// The handoff frame and its picture, and what kept a picture out of it:
/// for the log, since a problem costs the picture, never the boot.
#[derive(Debug)]
pub struct Decided {
    pub frame: Frame,
    pub picture: Option<Picture>,
    pub notes: Vec<String>,
}

/// Decides the handoff frame.
#[must_use]
pub fn decide(inputs: &Inputs<'_>) -> Decided {
    let mut notes = Vec::new();
    let (colour, picture) = match inputs.mode {
        Mode::Black => (Color::BLACK, None),
        Mode::Color => (theme_colour(inputs.theme), None),
        Mode::Image => (theme_colour(inputs.theme), theme_picture(inputs, &mut notes)),
        Mode::Firmware => (Color::BLACK, firmware_logo(inputs, &mut notes)),
    };
    let colour = (u32::from(colour.r) << 16) | (u32::from(colour.g) << 8) | u32::from(colour.b);
    let (placed, picture) = match picture {
        Some((placed, picture)) => (Some(placed), Some(picture)),
        None => (None, None),
    };
    Decided { frame: Frame { drew: true, mode: inputs.screen, colour, picture: placed }, picture, notes }
}

/// The theme's picture for this scale, or the nearest smaller one, in the
/// middle of the screen.
fn theme_picture(inputs: &Inputs<'_>, notes: &mut Vec<String>) -> Option<(Placed, Picture)> {
    let Some(FileRef::Esp(path)) = &inputs.theme.handoff.image else {
        notes.push("the theme has no [handoff] image: the colour alone".into());
        return None;
    };
    let scale = (inputs.scale_permille / 1000).clamp(1, MAX_SCALE);
    let mut found = None;
    for (_, candidate) in variants(path).into_iter().take(scale as usize).rev() {
        match inputs.files.read(&candidate, MAX_FILE) {
            Ok(bytes) => {
                found = Some((candidate, bytes));
                break;
            }
            Err(FileError::NotFound) => {}
            Err(e) => notes.push(format!("{candidate}: {e}")),
        }
    }
    let Some((path, bytes)) = found else {
        notes.push(format!("{path}: not found"));
        return None;
    };
    let picture = match decode_png(&bytes) {
        Ok(picture) => picture,
        Err(e) => {
            notes.push(format!("{path}: {e}"));
            return None;
        }
    };
    let Some(rect) = Rect::centred((picture.width, picture.height), inputs.screen) else {
        notes.push(format!("{path}: {}x{} is larger than the screen", picture.width, picture.height));
        return None;
    };
    Some((Placed { source: Source::Theme, rect, sha256: sha256::digest(&bytes) }, picture))
}

/// The firmware's logo, where the BGRT says, or centred.
fn firmware_logo(inputs: &Inputs<'_>, notes: &mut Vec<String>) -> Option<(Placed, Picture)> {
    let Some((bgrt, bytes)) = inputs.bgrt else {
        notes.push("the firmware has no BGRT: black".into());
        return None;
    };
    if bgrt.image_type != 0 {
        notes.push(format!("the BGRT's image is of type {}, not a BMP", bgrt.image_type));
        return None;
    }
    let picture = match decode_bmp(bytes) {
        Ok(picture) => picture,
        Err(e) => {
            notes.push(format!("the firmware's logo: {e}"));
            return None;
        }
    };
    let Some(rect) = bgrt.place((picture.width, picture.height), inputs.firmware_mode, inputs.screen) else {
        notes.push(format!("the firmware's logo, {}x{}, is larger than the screen", picture.width, picture.height));
        return None;
    };
    Some((Placed { source: Source::FirmwareLogo, rect, sha256: sha256::digest(bytes) }, picture))
}

/// Draws the frame on a canvas of its mode's size: every pixel opaque.
pub fn paint(canvas: &mut Canvas, frame: &Frame, picture: Option<&Picture>) {
    let colour = frame.colour;
    let (r, g, b) = ((colour >> 16) as u8, (colour >> 8) as u8, colour as u8);
    canvas.reset_clip();
    canvas.clear(Color::rgb(r, g, b));
    let (Some(placed), Some(picture)) = (&frame.picture, picture) else { return };
    let rect = placed.rect;
    let width = canvas.width() as usize;
    if !rect.inside((canvas.width(), canvas.height())) || (rect.width, rect.height) != (picture.width, picture.height) {
        return;
    }
    let pixels = canvas.pixels_mut();
    for y in 0..rect.height as usize {
        let row = &picture.rgba[y * rect.width as usize * 4..(y + 1) * rect.width as usize * 4];
        let start = (rect.y as usize + y) * width + rect.x as usize;
        for (out, p) in pixels[start..start + rect.width as usize].iter_mut().zip(row.as_chunks::<4>().0) {
            let a = p[3];
            *out = 0xFF00_0000
                | (u32::from(blend(p[0], a, r)) << 16)
                | (u32::from(blend(p[1], a, g)) << 8)
                | u32::from(blend(p[2], a, b));
        }
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec;

    use super::*;
    use crate::files::MemFiles;

    /// A PNG of `width`×`height` RGBA pixels, uncompressed (stored deflate blocks).
    pub fn png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
        let mut raw = Vec::new();
        for row in rgba.chunks(width as usize * 4) {
            raw.push(0);
            raw.extend_from_slice(row);
        }
        let mut zlib = vec![0x78, 0x01];
        for (i, block) in raw.chunks(65535).enumerate() {
            let last = (i + 1) * 65535 >= raw.len();
            zlib.push(u8::from(last));
            zlib.extend((block.len() as u16).to_le_bytes());
            zlib.extend((!(block.len() as u16)).to_le_bytes());
            zlib.extend_from_slice(block);
        }
        let (mut a, mut b) = (1u32, 0u32);
        for byte in &raw {
            a = (a + u32::from(*byte)) % 65521;
            b = (b + a) % 65521;
        }
        zlib.extend(((b << 16) | a).to_be_bytes());
        let mut ihdr = Vec::new();
        ihdr.extend(width.to_be_bytes());
        ihdr.extend(height.to_be_bytes());
        ihdr.extend([8, 6, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [(b"IHDR", ihdr), (b"IDAT", zlib), (b"IEND", Vec::new())] {
            out.extend((data.len() as u32).to_be_bytes());
            let mut crc_input = kind.to_vec();
            crc_input.extend(&data);
            out.extend(kind);
            out.extend(&data);
            out.extend(crc32(&crc_input).to_be_bytes());
        }
        out
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }

    #[test]
    fn the_formula() {
        assert_eq!(blend(255, 255, 0), 255);
        assert_eq!(blend(255, 0, 7), 7);
        assert_eq!(blend(255, 128, 0), 128);
        assert_eq!(blend(200, 100, 30), 97);
    }

    #[test]
    fn variants_of_a_picture() {
        let names: Vec<String> = variants("/EFI/catnip/themes/x/logo.png").into_iter().map(|(_, p)| p).collect();
        assert_eq!(names[1], "/EFI/catnip/themes/x/logo@2x.png");
        assert_eq!(names.len(), 4);
        assert_eq!(variants("/a.b/logo")[1].1, "/a.b/logo@2x");
    }

    #[test]
    fn png_with_8_bits_only() {
        let file = png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 128]);
        let picture = decode_png(&file).unwrap();
        assert_eq!((picture.width, picture.height, &picture.rgba[..]), (2, 1, &[255, 0, 0, 255, 0, 0, 255, 128][..]));
        let mut sixteen = file.clone();
        sixteen[24] = 16;
        assert!(decode_png(&sixteen).is_err());
        assert!(decode_png(b"BM").is_err());
    }

    fn theme_with_logo() -> Theme {
        let mut theme = Theme::default_list();
        theme.handoff.image = Some(FileRef::Esp("/t/logo.png".into()));
        theme.handoff.color = Some(ColorSpec::Literal(Color::rgba(10, 20, 30, 40)));
        theme
    }

    #[test]
    fn an_image_in_the_middle_at_its_scale() {
        let one = png(2, 2, &[255, 255, 255, 128].repeat(4));
        let two = png(4, 4, &[0, 0, 0, 255].repeat(16));
        let files = MemFiles::default().with("/t/logo.png", one.clone()).with("/t/logo@2x.png", two.clone());
        let theme = theme_with_logo();
        let inputs = |scale_permille| Inputs {
            mode: Mode::Image,
            theme: &theme,
            scale_permille,
            files: &files,
            bgrt: None,
            firmware_mode: None,
            screen: (10, 6),
        };
        let decided = decide(&inputs(1500));
        let placed = decided.frame.picture.unwrap();
        assert_eq!(placed.rect, Rect { x: 4, y: 2, width: 2, height: 2 });
        assert_eq!(placed.sha256, sha256::digest(&one));
        assert_eq!(decided.frame.colour, 0x0a141e, "opaque");
        let decided = decide(&inputs(2000));
        assert_eq!(decided.frame.picture.unwrap().rect, Rect { x: 3, y: 1, width: 4, height: 4 });
        // 3x falls back to 2x.
        assert_eq!(decide(&inputs(3000)).frame.picture.unwrap().sha256, sha256::digest(&two));

        let mut canvas = Canvas::new(10, 6).unwrap();
        let decided = decide(&inputs(1000));
        paint(&mut canvas, &decided.frame, decided.picture.as_ref());
        assert_eq!(canvas.pixel(0, 0), 0xFF0A_141E);
        let mixed = |c: u8| u32::from(blend(255, 128, c));
        assert_eq!(canvas.pixel(4, 2), 0xFF00_0000 | (mixed(10) << 16) | (mixed(20) << 8) | mixed(30));
        assert_eq!(canvas.pixel(6, 2), 0xFF0A_141E);
    }

    #[test]
    fn problems_cost_the_picture() {
        let theme = theme_with_logo();
        let files = MemFiles::default().with("/t/logo.png", b"not a png".to_vec());
        let inputs = Inputs {
            mode: Mode::Image,
            theme: &theme,
            scale_permille: 1000,
            files: &files,
            bgrt: None,
            firmware_mode: None,
            screen: (10, 6),
        };
        let decided = decide(&inputs);
        assert_eq!((decided.frame.picture, decided.notes.len()), (None, 1));
        let decided = decide(&Inputs { mode: Mode::Firmware, ..inputs });
        assert_eq!(decided.frame.colour, 0);
        assert_eq!(decided.notes, ["the firmware has no BGRT: black"]);
    }

    #[test]
    fn colours_of_a_theme() {
        let mut theme = Theme::default_list();
        // A gradient: $bg.
        assert_eq!(theme_colour(&theme), Color::hex(0x11111b));
        theme.background.color = Paint::Solid(ColorSpec::Literal(Color::hex(0x123456)));
        assert_eq!(theme_colour(&theme), Color::hex(0x123456));
    }
}
