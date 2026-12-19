//! The software canvas: premultiplied pixels in RAM, in the byte order of
//! `EFI_GRAPHICS_OUTPUT_BLT_PIXEL` (DESIGN.md, Canvas).
//!
//! Every operation is clipped to the canvas and to its clip rectangle,
//! which the compositor narrows to the rectangle it is redrawing. Nothing
//! here uses floating point: the UEFI target emulates it in software.

use alloc::vec::Vec;

use crate::color::{self, Color};
use crate::geom::Rect;
use crate::image::Image;

/// A grid of premultiplied pixels, `0xAARRGGBB`, `width` per row.
#[derive(Clone, PartialEq, Eq)]
pub struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    clip: Rect,
}

impl core::fmt::Debug for Canvas {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Canvas").field("width", &self.width).field("height", &self.height).finish_non_exhaustive()
    }
}

/// Allocates `len` zeroed pixels, or `None` when memory runs out: the
/// caller then drops images and keeps the text (DESIGN.md, Images).
pub(crate) fn try_pixels(len: usize) -> Option<Vec<u32>> {
    let mut pixels = Vec::new();
    pixels.try_reserve_exact(len).ok()?;
    pixels.resize(len, 0);
    Some(pixels)
}

impl Canvas {
    /// A transparent canvas, or `None` if it is too large to allocate.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Option<Self> {
        let len = usize::try_from(u64::from(width) * u64::from(height)).ok()?;
        if i32::try_from(width).is_err() || i32::try_from(height).is_err() {
            return None;
        }
        Some(Self { width, height, pixels: try_pixels(len)?, clip: Rect::new(0, 0, width as i32, height as i32) })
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
    pub fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width as i32, self.height as i32)
    }

    /// The pixels, row after row with no padding.
    #[must_use]
    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    /// The pixels to write, premultiplied, row after row.
    pub fn pixels_mut(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    #[must_use]
    pub fn pixel(&self, x: i32, y: i32) -> u32 {
        if self.bounds().contains(x, y) { self.pixels[self.index(x, y)] } else { 0 }
    }

    /// Restricts drawing to `rect` (and the canvas).
    pub fn set_clip(&mut self, rect: Rect) {
        self.clip = rect.intersect(&self.bounds());
    }

    pub fn reset_clip(&mut self) {
        self.clip = self.bounds();
    }

    #[must_use]
    pub fn clip(&self) -> Rect {
        self.clip
    }

    fn index(&self, x: i32, y: i32) -> usize {
        y as usize * self.width as usize + x as usize
    }

    /// Replaces every pixel in the clip with `color`, without blending.
    pub fn clear(&mut self, color: Color) {
        let pixel = color.premul();
        let clip = self.clip;
        self.span_rows(clip, |row| row.fill(pixel));
    }

    /// Runs `f` on the part of each row of `rect` inside the clip.
    fn span_rows(&mut self, rect: Rect, mut f: impl FnMut(&mut [u32])) {
        let r = rect.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let start = self.index(r.x, y);
            f(&mut self.pixels[start..start + r.w as usize]);
        }
    }

    /// Fills `rect` with `color`, blending when it is translucent.
    pub fn fill(&mut self, rect: Rect, color: Color) {
        let pixel = color.premul();
        if color.is_opaque() {
            self.span_rows(rect, |row| row.fill(pixel));
        } else if color.a > 0 {
            self.span_rows(rect, |row| blend_span(row, pixel));
        }
    }

    /// Blends one pixel with coverage `cov` / 255, if inside the clip.
    #[inline]
    fn plot(&mut self, x: i32, y: i32, pixel: u32, cov: u32) {
        if cov > 0 && self.clip.contains(x, y) {
            let i = self.index(x, y);
            self.pixels[i] = color::over_coverage(self.pixels[i], pixel, cov);
        }
    }

    /// Fills `rect` with corners rounded to `radius`, anti-aliased.
    pub fn fill_rounded(&mut self, rect: Rect, radius: i32, color: Color) {
        let r = clamp_radius(rect, radius);
        if r == 0 {
            self.fill(rect, color);
            return;
        }
        let pixel = color.premul();
        let opaque = color.is_opaque();
        let rows = rect.intersect(&self.clip);
        for y in rows.y..rows.bottom() {
            let in_corner_rows = y < rect.y + r || y >= rect.bottom() - r;
            let (solid_left, solid_right) =
                if in_corner_rows { (rect.x + r, rect.right() - r) } else { (rect.x, rect.right()) };
            if in_corner_rows {
                for x in rect.x..solid_left {
                    self.plot(x, y, pixel, rounded_coverage(rect, r, x, y));
                }
                for x in solid_right..rect.right() {
                    self.plot(x, y, pixel, rounded_coverage(rect, r, x, y));
                }
            }
            let span = Rect::new(solid_left, y, solid_right - solid_left, 1);
            if opaque {
                self.span_rows(span, |row| row.fill(pixel));
            } else {
                self.span_rows(span, |row| blend_span(row, pixel));
            }
        }
    }

    /// `fill_rounded(rect, radius, color)` where the canvas holds `below`,
    /// an opaque gradient, under `rect`: the same picture give or take a
    /// level of rounding, many times faster on a large card. The inside is
    /// drawn as `below` with its colours blended with `color`, lined up
    /// with it (same steps, same dithering), and only the corners are
    /// blended pixel by pixel.
    pub fn fill_rounded_over(&mut self, rect: Rect, radius: i32, color: Color, below: &Gradient) {
        if color.is_opaque() || !below.from.is_opaque() || !below.to.is_opaque() {
            self.fill_rounded(rect, radius, color);
            return;
        }
        let r = clamp_radius(rect, radius);
        let pixel = color.premul();
        let blend = |c: Color| color::unpremul(color::over(c.premul(), pixel));
        let (from, to) = (blend(below.from), blend(below.to));
        let clip = self.clip;
        let inside = [
            Rect::new(rect.x, rect.y + r, rect.w, rect.h - 2 * r),
            Rect::new(rect.x + r, rect.y, rect.w - 2 * r, r),
            Rect::new(rect.x + r, rect.bottom() - r, rect.w - 2 * r, r),
        ];
        for part in inside {
            self.clip = clip.intersect(&part);
            self.gradient(below.area, from, to, below.angle);
        }
        let corners = [
            Rect::new(rect.x, rect.y, r, r),
            Rect::new(rect.right() - r, rect.y, r, r),
            Rect::new(rect.x, rect.bottom() - r, r, r),
            Rect::new(rect.right() - r, rect.bottom() - r, r, r),
        ];
        for corner in corners {
            self.clip = clip.intersect(&corner);
            self.fill_rounded(rect, radius, color);
        }
        self.clip = clip;
    }

    /// A border `width` pixels wide inside `rect`, its outer corners rounded
    /// to `radius`.
    pub fn stroke_rounded(&mut self, rect: Rect, radius: i32, width: i32, color: Color) {
        if width <= 0 || rect.is_empty() {
            return;
        }
        let width = width.min(rect.w / 2 + 1).min(rect.h / 2 + 1);
        let outer_r = clamp_radius(rect, radius);
        let inner = rect.inset(width);
        let inner_r = clamp_radius(inner, outer_r - width);
        let pixel = color.premul();
        let band = outer_r.max(width);
        let rows = rect.intersect(&self.clip);
        for y in rows.y..rows.bottom() {
            let edge_row = y < rect.y + band || y >= rect.bottom() - band;
            let spans: [(i32, i32); 2] = if edge_row {
                [(rect.x, rect.right()), (0, 0)]
            } else {
                [(rect.x, rect.x + band), (rect.right() - band, rect.right())]
            };
            for (from, to) in spans {
                for x in from.max(rows.x)..to.min(rows.right()) {
                    let outer = rounded_coverage(rect, outer_r, x, y);
                    let hole = if inner.is_empty() { 0 } else { rounded_coverage(inner, inner_r, x, y) };
                    self.plot(x, y, pixel, outer.saturating_sub(hole));
                }
            }
        }
    }

    /// A linear gradient over `rect` from `from` to `to`. `angle` is the
    /// direction it runs, in degrees clockwise from left-to-right: 90 runs
    /// top to bottom. Ordered dithering keeps dark gradients from banding.
    pub fn gradient(&mut self, rect: Rect, from: Color, to: Color, angle: i32) {
        let r = rect.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        let (dx, dy) = direction(angle);
        // Project the corners to find the gradient's extent along (dx, dy).
        let corners =
            [(rect.x, rect.y), (rect.right(), rect.y), (rect.x, rect.bottom()), (rect.right(), rect.bottom())];
        let dots = corners.map(|(x, y)| i64::from(x) * dx + i64::from(y) * dy);
        let lo = *dots.iter().min().unwrap_or(&0);
        let hi = *dots.iter().max().unwrap_or(&1);
        let span = (hi - lo).max(1);
        let (a, b) = (from.premul(), to.premul());
        let lut: [u32; 256] = core::array::from_fn(|t| lerp_pixel(a, b, t as u32));
        let opaque = from.is_opaque() && to.is_opaque();
        // t in 1/65536 of the way, stepped along each row.
        let step = dx * 65536 / span;
        for y in r.y..r.bottom() {
            let mut t = (i64::from(r.x) * dx + i64::from(y) * dy - lo) * 65536 / span;
            let dither = &BAYER[(y & 3) as usize];
            let start = self.index(r.x, y);
            let row = &mut self.pixels[start..start + r.w as usize];
            if step == 0 && opaque {
                // Top to bottom, the usual background: each row repeats the
                // dither's four pixels.
                let pattern: [u32; 4] = core::array::from_fn(|k| lut[level(t, dither[(r.x as usize + k) & 3])]);
                let (quads, rest) = row.as_chunks_mut::<4>();
                quads.fill(pattern);
                for (p, &q) in rest.iter_mut().zip(&pattern) {
                    *p = q;
                }
                continue;
            }
            for (i, p) in row.iter_mut().enumerate() {
                let t8 = level(t, dither[(r.x as usize + i) & 3]);
                *p = if opaque { lut[t8] } else { color::over(*p, lut[t8]) };
                t += step;
            }
        }
    }

    /// A linear gradient over `rect` with its corners rounded to `radius`:
    /// a panel or a tile filled with a gradient. The inside is drawn as
    /// [`Self::gradient`] draws it, the corners pixel by pixel.
    pub fn gradient_rounded(&mut self, rect: Rect, radius: i32, from: Color, to: Color, angle: i32) {
        let r = clamp_radius(rect, radius);
        let clip = self.clip;
        let inside = [
            Rect::new(rect.x, rect.y + r, rect.w, rect.h - 2 * r),
            Rect::new(rect.x + r, rect.y, rect.w - 2 * r, r),
            Rect::new(rect.x + r, rect.bottom() - r, rect.w - 2 * r, r),
        ];
        for part in inside {
            self.clip = clip.intersect(&part);
            self.gradient(rect, from, to, angle);
        }
        self.clip = clip;
        if r == 0 {
            return;
        }
        let (dx, dy) = direction(angle);
        let corners =
            [(rect.x, rect.y), (rect.right(), rect.y), (rect.x, rect.bottom()), (rect.right(), rect.bottom())];
        let dots = corners.map(|(x, y)| i64::from(x) * dx + i64::from(y) * dy);
        let lo = *dots.iter().min().unwrap_or(&0);
        let span = (*dots.iter().max().unwrap_or(&1) - lo).max(1);
        let (a, b) = (from.premul(), to.premul());
        let squares = [
            Rect::new(rect.x, rect.y, r, r),
            Rect::new(rect.right() - r, rect.y, r, r),
            Rect::new(rect.x, rect.bottom() - r, r, r),
            Rect::new(rect.right() - r, rect.bottom() - r, r, r),
        ];
        for square in squares {
            let area = square.intersect(&clip);
            for y in area.y..area.bottom() {
                for x in area.x..area.right() {
                    let t = (i64::from(x) * dx + i64::from(y) * dy - lo) * 65536 / span;
                    let pixel = lerp_pixel(a, b, level(t, 8) as u32);
                    self.plot(x, y, pixel, rounded_coverage(rect, r, x, y));
                }
            }
        }
    }

    /// Draws `image` with its top-left corner at `x`, `y`, at `opacity` / 255.
    pub fn draw_image(&mut self, image: &Image, x: i32, y: i32, opacity: u8) {
        let dest = Rect::new(x, y, image.width() as i32, image.height() as i32).intersect(&self.clip);
        if dest.is_empty() || opacity == 0 {
            return;
        }
        let k = u32::from(opacity);
        let src = image.pixels();
        let stride = image.width() as usize;
        for row in dest.y..dest.bottom() {
            let sy = (row - y) as usize;
            let sx = (dest.x - x) as usize;
            let src_row = &src[sy * stride + sx..sy * stride + sx + dest.w as usize];
            let start = self.index(dest.x, row);
            for (d, &s) in self.pixels[start..start + dest.w as usize].iter_mut().zip(src_row) {
                *d = color::over(*d, color::scale(s, k));
            }
        }
    }

    /// Draws a coverage mask (one byte per pixel, `mask_w` per row) in
    /// `color`, its top-left corner at `x`, `y`: a glyph.
    pub fn draw_mask(&mut self, mask: &[u8], mask_w: usize, x: i32, y: i32, color: Color) {
        if mask_w == 0 {
            return;
        }
        let mask_h = mask.len() / mask_w;
        let dest = Rect::new(x, y, mask_w as i32, mask_h as i32).intersect(&self.clip);
        if dest.is_empty() || color.a == 0 {
            return;
        }
        let pixel = color.premul();
        for row in dest.y..dest.bottom() {
            let my = (row - y) as usize;
            let mx = (dest.x - x) as usize;
            let src = &mask[my * mask_w + mx..my * mask_w + mx + dest.w as usize];
            let start = self.index(dest.x, row);
            for (d, &cov) in self.pixels[start..start + dest.w as usize].iter_mut().zip(src) {
                if cov > 0 {
                    *d = color::over_coverage(*d, pixel, u32::from(cov));
                }
            }
        }
    }

    /// Copies `rect` from `src`, a canvas of the same size, ignoring the clip.
    pub fn copy_from(&mut self, src: &Canvas, rect: Rect) {
        if src.width != self.width || src.height != self.height {
            return;
        }
        let r = rect.intersect(&self.bounds());
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            let start = self.index(r.x, y);
            let end = start + r.w as usize;
            self.pixels[start..end].copy_from_slice(&src.pixels[start..end]);
        }
    }
}

/// A 4x4 ordered-dither matrix, values 0..16.
/// A linear gradient, as [`Canvas::gradient`] draws it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gradient {
    pub area: Rect,
    pub from: Color,
    pub to: Color,
    /// Degrees clockwise from left-to-right: 90 runs top to bottom.
    pub angle: i32,
}

/// The gradient's step (0..=255) at `t` / 65536 of the way, after up to
/// one step of Bayer offset (`dither` / 16), rounded down.
fn level(t: i64, dither: u32) -> usize {
    let d = i64::from(dither) * 16;
    ((t.clamp(0, 65536) * 255 + d * 256) >> 16).clamp(0, 255) as usize
}

/// Blends `pixel` over each pixel of `row`. What it covers is mostly a
/// background that repeats a few values (a dithered gradient row alternates
/// two), so the last two results are kept.
fn blend_span(row: &mut [u32], pixel: u32) {
    let mut seen = [(0, color::over(0, pixel)), (u32::MAX, color::over(u32::MAX, pixel))];
    for p in row {
        let below = *p;
        *p = if below == seen[0].0 {
            seen[0].1
        } else if below == seen[1].0 {
            seen[1].1
        } else {
            let out = color::over(below, pixel);
            seen[1] = seen[0];
            seen[0] = (below, out);
            out
        };
    }
}

const BAYER: [[u32; 4]; 4] = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]];

/// `a` towards `b` by `t` / 255, channel by channel.
fn lerp_pixel(a: u32, b: u32, t: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let ca = (a >> shift) & 0xFF;
        let cb = (b >> shift) & 0xFF;
        let c = (ca * (255 - t) + cb * t + 127) / 255;
        out |= c << shift;
    }
    out
}

/// A unit vector for `degrees`, scaled to 1024, without floats.
fn direction(degrees: i32) -> (i64, i64) {
    // sin(0..=90 degrees) * 1024, every 5 degrees; linear in between.
    const SIN: [i64; 19] =
        [0, 89, 178, 265, 350, 433, 512, 587, 658, 724, 784, 839, 887, 928, 962, 989, 1008, 1020, 1024];
    let d = degrees.rem_euclid(360);
    let sin_q = |a: i32| -> i64 {
        // a in 0..=90
        let i = (a / 5) as usize;
        let frac = i64::from(a % 5);
        if i >= 18 { SIN[18] } else { SIN[i] + (SIN[i + 1] - SIN[i]) * frac / 5 }
    };
    let sin = |a: i32| -> i64 {
        match a {
            0..=90 => sin_q(a),
            91..=180 => sin_q(180 - a),
            181..=270 => -sin_q(a - 180),
            _ => -sin_q(360 - a),
        }
    };
    let cos = |a: i32| sin((a + 90).rem_euclid(360));
    (cos(d), sin(d))
}

/// The radius, no more than half the shorter side.
fn clamp_radius(rect: Rect, radius: i32) -> i32 {
    radius.clamp(0, (rect.w.min(rect.h) / 2).max(0))
}

/// How much of pixel `x`, `y` lies inside `rect` with corners rounded to
/// `r`, from 0 to 255. Exact enough at 1/16 pixel.
fn rounded_coverage(rect: Rect, r: i32, x: i32, y: i32) -> u32 {
    if !rect.contains(x, y) {
        return 0;
    }
    if r == 0 {
        return 255;
    }
    // The centre of the corner circle nearest to the pixel, if the pixel
    // is in a corner square; in sixteenths of a pixel.
    let cx = if x < rect.x + r {
        rect.x + r
    } else if x >= rect.right() - r {
        rect.right() - r
    } else {
        return 255;
    };
    let cy = if y < rect.y + r {
        rect.y + r
    } else if y >= rect.bottom() - r {
        rect.bottom() - r
    } else {
        return 255;
    };
    let px = i64::from(x) * 16 + 8;
    let py = i64::from(y) * 16 + 8;
    let dx = px - i64::from(cx) * 16;
    let dy = py - i64::from(cy) * 16;
    let d = isqrt((dx * dx + dy * dy) as u64) as i64;
    let edge = i64::from(r) * 16 - d + 8;
    (edge.clamp(0, 16) * 255 / 16) as u32
}

/// The integer square root.
pub(crate) fn isqrt(n: u64) -> u64 {
    if n < 2 {
        return n;
    }
    let mut x = n;
    let mut y = x.div_ceil(2);
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(w: u32, h: u32) -> Canvas {
        let mut c = Canvas::new(w, h).unwrap();
        c.clear(Color::BLACK);
        c
    }

    #[test]
    fn fill_is_clipped() {
        let mut c = canvas(10, 10);
        c.set_clip(Rect::new(2, 2, 4, 4));
        c.fill(Rect::new(0, 0, 10, 10), Color::WHITE);
        assert_eq!(c.pixel(1, 1), Color::BLACK.premul());
        assert_eq!(c.pixel(2, 2), Color::WHITE.premul());
        assert_eq!(c.pixel(5, 5), Color::WHITE.premul());
        assert_eq!(c.pixel(6, 6), Color::BLACK.premul());
        c.reset_clip();
        c.fill(Rect::new(-5, -5, 7, 7), Color::WHITE);
        assert_eq!(c.pixel(0, 0), Color::WHITE.premul());
    }

    #[test]
    fn rounded_corners_are_smooth() {
        let mut c = canvas(40, 40);
        c.fill_rounded(Rect::new(0, 0, 40, 40), 10, Color::WHITE);
        // The very corner stays black; the centre and the middle of an edge are white.
        assert_eq!(c.pixel(0, 0), Color::BLACK.premul());
        assert_eq!(c.pixel(20, 20), Color::WHITE.premul());
        assert_eq!(c.pixel(20, 0), Color::WHITE.premul());
        // On the arc, a partial pixel.
        let edge = crate::color::unpremul(c.pixel(2, 3)).r;
        assert!(edge > 0 && edge < 255, "{edge}");
        // Symmetric.
        assert_eq!(c.pixel(2, 3), c.pixel(37, 36));
        assert_eq!(c.pixel(2, 3), c.pixel(3, 2));
        assert_eq!(c.pixel(2, 5), c.pixel(37, 5));
    }

    #[test]
    fn stroke_leaves_the_inside() {
        let mut c = canvas(30, 30);
        c.stroke_rounded(Rect::new(0, 0, 30, 30), 8, 2, Color::WHITE);
        assert_eq!(c.pixel(15, 0), Color::WHITE.premul());
        assert_eq!(c.pixel(15, 1), Color::WHITE.premul());
        assert_eq!(c.pixel(15, 2), Color::BLACK.premul());
        assert_eq!(c.pixel(15, 15), Color::BLACK.premul());
        assert_eq!(c.pixel(0, 15), Color::WHITE.premul());
    }

    #[test]
    fn gradient_runs_its_way() {
        let mut c = canvas(4, 256);
        c.gradient(c.bounds(), Color::BLACK, Color::WHITE, 90);
        let top = crate::color::unpremul(c.pixel(0, 0)).r;
        let bottom = crate::color::unpremul(c.pixel(0, 255)).r;
        assert!(top < 4 && bottom > 250, "{top} {bottom}");
        // Left to right.
        let mut c = canvas(256, 2);
        c.gradient(c.bounds(), Color::BLACK, Color::WHITE, 0);
        assert!(crate::color::unpremul(c.pixel(0, 0)).r < 4);
        assert!(crate::color::unpremul(c.pixel(255, 0)).r > 250);
        assert_eq!(direction(90), (0, 1024));
        assert_eq!(direction(180), (-1024, 0));
        assert_eq!(direction(-90), (0, -1024));
    }

    #[test]
    fn a_vertical_gradient_dithers_like_any_other() {
        // Odd sizes and offsets: the fast path's four-pixel pattern must
        // line up with the dither wherever the rectangle starts and ends.
        let (from, to) = (Color::hex(0x1e1e2e), Color::hex(0x11111b));
        let rect = Rect::new(3, 2, 33, 19);
        let mut c = canvas(37, 23);
        c.gradient(rect, from, to, 90);
        let (a, b) = (from.premul(), to.premul());
        for y in rect.y..rect.bottom() {
            let t = i64::from(y - rect.y) * 65536 / i64::from(rect.h);
            for x in rect.x..rect.right() {
                let want = lerp_pixel(a, b, level(t, BAYER[(y & 3) as usize][(x & 3) as usize]) as u32);
                assert_eq!(c.pixel(x, y), want, "at ({x}, {y})");
            }
        }
        assert_eq!(c.pixel(2, 2), Color::BLACK.premul());
        assert_eq!(c.pixel(36, 2), Color::BLACK.premul());
    }

    #[test]
    fn translucent_fills_blend_every_pixel() {
        let mut c = canvas(41, 7);
        c.gradient(c.bounds(), Color::rgb(10, 200, 30), Color::rgb(250, 20, 90), 30);
        let below = c.pixels().to_vec();
        let card = Color::hex(0x181825).with_opacity(88);
        c.fill_rounded(c.bounds().inset(1), 3, card);
        c.fill(Rect::new(0, 0, 41, 1), card);
        for y in 0..7 {
            for x in 0..41 {
                let i = (y * 41 + x) as usize;
                let inside = y == 0 || ((4..37).contains(&x) && (1..6).contains(&y));
                if inside {
                    assert_eq!(c.pixel(x, y), color::over(below[i], card.premul()), "at ({x}, {y})");
                }
            }
        }
    }

    #[test]
    fn a_card_on_a_gradient_is_drawn_as_one() {
        for (w, h, angle) in [(53, 47, 90), (64, 40, 30), (20, 20, 90)] {
            let below =
                Gradient { area: Rect::new(0, 0, w, h), from: Color::hex(0x1e1e2e), to: Color::hex(0x11111b), angle };
            let card = Rect::new(3, 4, w - 7, h - 9);
            let color = Color::hex(0x181825).with_opacity(88);
            let mut plain = canvas(w as u32, h as u32);
            plain.gradient(below.area, below.from, below.to, below.angle);
            let mut slow = plain.clone();
            slow.fill_rounded(card, 9, color);
            // The clip cuts through the card's right edge, and is kept.
            let clip = Rect::new(0, 0, w - 6, h);
            let mut fast = plain.clone();
            fast.set_clip(clip);
            fast.fill_rounded_over(card, 9, color, &below);
            assert_eq!(fast.clip(), clip);
            for y in 0..h {
                for x in 0..w {
                    if !clip.contains(x, y) {
                        assert_eq!(fast.pixel(x, y), plain.pixel(x, y), "clipped, at ({x}, {y})");
                        continue;
                    }
                    let (a, b) = (color::unpremul(slow.pixel(x, y)), color::unpremul(fast.pixel(x, y)));
                    let close = [(a.r, b.r), (a.g, b.g), (a.b, b.b)].iter().all(|(p, q)| p.abs_diff(*q) <= 1);
                    assert!(close, "{w}x{h} at ({x}, {y}): {a:?} vs {b:?}");
                }
            }
        }
    }

    #[test]
    fn rounded_gradients_round_their_corners() {
        let mut c = canvas(40, 40);
        c.clear(Color::BLACK);
        let (from, to) = (Color::rgb(200, 0, 0), Color::rgb(0, 0, 200));
        c.gradient_rounded(Rect::new(0, 0, 40, 40), 10, from, to, 90);
        // The corner is left out, the edges' middles are the ends.
        assert_eq!(c.pixel(0, 0), Color::BLACK.premul());
        assert!(color::unpremul(c.pixel(20, 0)).r > 180);
        assert!(color::unpremul(c.pixel(20, 39)).b > 180);
        // Anti-aliased: some corner pixel is part covered.
        let partial = (0..10).any(|i| {
            let p = color::unpremul(c.pixel(i, 2));
            p.r > 0 && p.r < 150
        });
        assert!(partial);
    }

    #[test]
    fn masks_and_images_blend() {
        let mut c = canvas(4, 4);
        c.draw_mask(&[255, 128, 0, 0], 2, 1, 1, Color::WHITE);
        assert_eq!(c.pixel(1, 1), Color::WHITE.premul());
        assert_eq!(crate::color::unpremul(c.pixel(2, 1)).r, 128);
        assert_eq!(c.pixel(1, 2), Color::BLACK.premul());
        let image = Image::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 0]).unwrap();
        c.draw_image(&image, 3, 3, 255);
        assert_eq!(c.pixel(3, 3), Color::rgb(255, 0, 0).premul());
        // Off the edge: nothing breaks.
        c.draw_image(&image, -1, -1, 255);
        c.draw_mask(&[255; 9], 3, 3, 3, Color::WHITE);
    }

    #[test]
    fn copy_between_canvases() {
        let mut a = canvas(5, 5);
        let mut b = canvas(5, 5);
        b.fill(b.bounds(), Color::WHITE);
        a.copy_from(&b, Rect::new(1, 1, 2, 2));
        assert_eq!(a.pixel(1, 1), Color::WHITE.premul());
        assert_eq!(a.pixel(3, 3), Color::BLACK.premul());
    }

    #[test]
    fn square_roots() {
        for n in [0u64, 1, 2, 3, 4, 15, 16, 17, 1 << 40, u64::from(u32::MAX)] {
            let r = isqrt(n);
            assert!(r * r <= n && (r + 1) * (r + 1) > n, "{n}");
        }
    }
}
