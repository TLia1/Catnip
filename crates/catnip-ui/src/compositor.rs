//! The dirty-rectangle compositor (DESIGN.md, Compositor).
//!
//! The background and everything that never changes on a screen is drawn
//! once into the **base** canvas. To redraw part of the screen, the
//! renderer asks for a rectangle: the compositor copies the base into the
//! back buffer there and clips drawing to it, the renderer draws whatever
//! changes on top, and [`Compositor::present`] copies just the rectangles
//! touched to the display. A selection change is two rows; only a new
//! screen copies everything.

use alloc::vec::Vec;

use crate::canvas::Canvas;
use crate::geom::Rect;

/// Where finished pixels go: the firmware's GOP, or a test's canvas.
pub trait Display {
    /// Copies `rect` of `canvas`, which is the display's size, to the screen.
    fn blit(&mut self, canvas: &Canvas, rect: Rect);
}

/// A [`Display`] that keeps what it was given, for host tests.
#[derive(Debug)]
pub struct Recorder {
    pub screen: Canvas,
    /// Every rectangle blitted, in order.
    pub blits: Vec<Rect>,
}

impl Recorder {
    #[must_use]
    pub fn new(width: u32, height: u32) -> Option<Self> {
        Some(Self { screen: Canvas::new(width, height)?, blits: Vec::new() })
    }
}

impl Display for Recorder {
    fn blit(&mut self, canvas: &Canvas, rect: Rect) {
        self.screen.copy_from(canvas, rect);
        self.blits.push(rect);
    }
}

#[derive(Debug)]
pub struct Compositor {
    base: Canvas,
    back: Canvas,
    dirty: Vec<Rect>,
}

impl Compositor {
    /// Two canvases of the screen's size, or `None` without the memory.
    #[must_use]
    pub fn new(width: u32, height: u32) -> Option<Self> {
        Some(Self { base: Canvas::new(width, height)?, back: Canvas::new(width, height)?, dirty: Vec::new() })
    }

    #[must_use]
    pub fn bounds(&self) -> Rect {
        self.base.bounds()
    }

    /// The static layer, to draw a new screen's background into.
    pub fn base(&mut self) -> &mut Canvas {
        self.base.reset_clip();
        &mut self.base
    }

    /// Starts redrawing `rect`: restores the base there, and returns the
    /// back buffer clipped to it.
    pub fn begin(&mut self, rect: Rect) -> &mut Canvas {
        let rect = rect.intersect(&self.back.bounds());
        self.back.copy_from(&self.base, rect);
        self.back.set_clip(rect);
        if !rect.is_empty() {
            self.dirty.push(rect);
        }
        &mut self.back
    }

    /// The back buffer clipped to `rect`, to draw more into a region that
    /// [`Self::begin`] restored earlier in this frame, without restoring it
    /// again. Outside such a region, a drawing would not reach the screen.
    pub fn more(&mut self, rect: Rect) -> &mut Canvas {
        let rect = rect.intersect(&self.back.bounds());
        debug_assert!(rect.is_empty() || self.dirty.iter().any(|d| d.contains_rect(&rect)), "{rect:?} was not begun");
        self.back.set_clip(rect);
        &mut self.back
    }

    /// The back buffer as it is, for reading in tests.
    #[must_use]
    pub fn back(&self) -> &Canvas {
        &self.back
    }

    /// Copies every rectangle redrawn since the last call to `display`,
    /// overlapping ones merged.
    pub fn present(&mut self, display: &mut dyn Display) {
        let rects = merge(core::mem::take(&mut self.dirty));
        for rect in rects {
            display.blit(&self.back, rect);
        }
    }
}

/// Merges overlapping or touching rectangles until none overlap, so no
/// pixel is sent twice. Few rectangles change per frame, so quadratic is fine.
fn merge(mut rects: Vec<Rect>) -> Vec<Rect> {
    let mut merged = true;
    while merged {
        merged = false;
        'outer: for i in 0..rects.len() {
            for j in i + 1..rects.len() {
                if rects[i].inset(-1).overlaps(&rects[j]) {
                    let joined = rects[i].union(&rects[j]);
                    // Join only when that wastes little: the union is not
                    // much larger than the two together.
                    if joined.area() <= (rects[i].area() + rects[j].area()) * 2 || rects[i].overlaps(&rects[j]) {
                        rects[i] = joined;
                        rects.swap_remove(j);
                        merged = true;
                        break 'outer;
                    }
                }
            }
        }
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Color;

    #[test]
    fn redraws_only_what_changed() {
        let mut comp = Compositor::new(100, 100).unwrap();
        comp.base().fill(Rect::new(0, 0, 100, 100), Color::BLACK);
        let mut screen = Recorder::new(100, 100).unwrap();
        comp.begin(comp.bounds());
        comp.present(&mut screen);
        assert_eq!(screen.blits, [Rect::new(0, 0, 100, 100)]);

        screen.blits.clear();
        let back = comp.begin(Rect::new(10, 10, 20, 20));
        back.fill(Rect::new(0, 0, 100, 100), Color::WHITE);
        comp.present(&mut screen);
        assert_eq!(screen.blits, [Rect::new(10, 10, 20, 20)]);
        assert_eq!(screen.screen.pixel(15, 15), Color::WHITE.premul());
        assert_eq!(screen.screen.pixel(5, 5), Color::BLACK.premul());

        // Redrawing restores the base first.
        screen.blits.clear();
        comp.begin(Rect::new(10, 10, 5, 5));
        comp.present(&mut screen);
        assert_eq!(screen.screen.pixel(12, 12), Color::BLACK.premul());
        assert_eq!(screen.screen.pixel(20, 20), Color::WHITE.premul());
    }

    #[test]
    fn merging() {
        let rects = merge(alloc::vec![Rect::new(0, 0, 10, 10), Rect::new(5, 5, 10, 10), Rect::new(50, 50, 5, 5)]);
        assert_eq!(rects.len(), 2);
        assert!(rects.contains(&Rect::new(0, 0, 15, 15)));
        // Far apart: kept apart.
        let rects = merge(alloc::vec![Rect::new(0, 0, 10, 10), Rect::new(0, 80, 10, 10)]);
        assert_eq!(rects.len(), 2);
    }
}
