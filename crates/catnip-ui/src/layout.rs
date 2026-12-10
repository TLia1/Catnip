//! Placing widgets and laying out menus (DESIGN.md, Layout and Menu styles
//! in code). Pure arithmetic on rectangles in physical pixels, so all of
//! it is tested on the host.
//!
//! A widget's position is the anchor point on the screen, plus its
//! offset, minus the same anchor point on the widget: `anchor = "bottom"`
//! centres it and sits it on the bottom edge. A menu then lays out its
//! items inside its own rectangle with a [`MenuLayout`].

use alloc::vec::Vec;

use crate::geom::Rect;
use crate::theme::{Anchor, Length};

/// Logical pixels to physical ones, at `scale` thousandths.
#[must_use]
pub fn px(logical: i32, scale: u32) -> i32 {
    let p = i64::from(logical) * i64::from(scale);
    ((p + if p < 0 { -500 } else { 500 }) / 1000) as i32
}

/// A length in physical pixels, a percentage being of `parent` physical
/// pixels; `None` for `auto`.
#[must_use]
pub fn resolve(length: Length, parent: i32, scale: u32) -> Option<i32> {
    match length {
        Length::Auto => None,
        Length::Px(n) => Some(px(n, scale)),
        Length::Percent { percent, px: extra } => {
            Some((i64::from(parent) * i64::from(percent) / 100) as i32 + px(extra, scale))
        }
    }
}

/// Where a `w` x `h` widget anchored at `anchor` and moved by `offset` goes.
#[must_use]
pub fn place(anchor: Anchor, offset: (i32, i32), size: (i32, i32), screen: Rect) -> Rect {
    let (ax, ay) = anchor.halves();
    let x = screen.x + screen.w * ax / 2 + offset.0 - size.0 * ax / 2;
    let y = screen.y + screen.h * ay / 2 + offset.1 - size.1 * ay / 2;
    Rect::new(x, y, size.0.max(0), size.1.max(0))
}

/// `rect` kept on the screen: moved back inside, then cut to fit. The
/// second value says whether it had to be.
#[must_use]
pub fn clamp(rect: Rect, screen: Rect) -> (Rect, bool) {
    let w = rect.w.min(screen.w);
    let h = rect.h.min(screen.h);
    let x = rect.x.clamp(screen.x, screen.right() - w);
    let y = rect.y.clamp(screen.y, screen.bottom() - h);
    let out = Rect::new(x, y, w, h);
    (out, out != rect)
}

/// One place in a menu: an entry (by its index in the menu), or the gap
/// between the operating systems and the tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Slot {
    Entry(usize),
    Separator,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    pub const ALL: [Direction; 4] = [Direction::Up, Direction::Down, Direction::Left, Direction::Right];
}

/// Where a menu's items go, relative to the top-left of its content and
/// before scrolling.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Arrangement {
    /// One per slot; a separator in a grid takes no room.
    pub rects: Vec<Rect>,
    /// The slots of each row, top to bottom, left to right.
    pub rows: Vec<Vec<usize>>,
    /// The width and height everything takes.
    pub width: i32,
    pub height: i32,
}

impl Arrangement {
    /// The row holding `slot`.
    #[must_use]
    pub fn row_of(&self, slot: usize) -> Option<usize> {
        self.rows.iter().position(|row| row.contains(&slot))
    }

    /// The scroll offset that shows `slot` in a view `height` tall,
    /// moving as little as possible from `scroll`.
    #[must_use]
    pub fn scroll_to(&self, slot: usize, height: i32, scroll: i32) -> i32 {
        let max = (self.height - height).max(0);
        let Some(rect) = self.rects.get(slot) else { return scroll.clamp(0, max) };
        let scroll = if rect.y < scroll {
            rect.y
        } else if rect.bottom() > scroll + height {
            rect.bottom() - height
        } else {
            scroll
        };
        scroll.clamp(0, max)
    }

    /// The height of the first `rows` rows, gaps between them included.
    #[must_use]
    pub fn rows_height(&self, rows: usize) -> i32 {
        let Some(last) = rows.checked_sub(1).and_then(|r| self.rows.get(r)) else { return 0 };
        last.iter().map(|&s| self.rects[s].bottom()).max().unwrap_or(0)
    }
}

/// A menu style (DESIGN.md, Menu styles in code): where items go, and
/// which item each arrow key moves to.
pub trait MenuLayout {
    /// The items' rectangles for content `width` pixels wide.
    fn arrange(&self, slots: &[Slot], width: i32) -> Arrangement;
    /// The slot an arrow moves to from `from`, or `None` at an edge.
    fn navigate(&self, arrangement: &Arrangement, slots: &[Slot], from: usize, dir: Direction) -> Option<usize>;
    /// The content's own width for `slots`: as wide as it needs, no wider
    /// than `max`. `item_width` gives a list row's.
    fn natural_width(&self, slots: &[Slot], max: i32, item_width: &dyn Fn(usize) -> i32) -> i32;
}

/// The previous or next entry in slot order, skipping separators.
fn step(slots: &[Slot], from: usize, forward: bool) -> Option<usize> {
    if forward {
        (from + 1..slots.len()).find(|&s| matches!(slots[s], Slot::Entry(_)))
    } else {
        (0..from).rev().find(|&s| matches!(slots[s], Slot::Entry(_)))
    }
}

/// Rows that scroll; Up and Down move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct List {
    pub item_height: i32,
    pub spacing: i32,
}

impl MenuLayout for List {
    fn arrange(&self, slots: &[Slot], width: i32) -> Arrangement {
        let mut arrangement = Arrangement { width, ..Arrangement::default() };
        let mut y = 0;
        for slot in 0..slots.len() {
            arrangement.rects.push(Rect::new(0, y, width, self.item_height));
            arrangement.rows.push(alloc::vec![slot]);
            y += self.item_height + self.spacing;
        }
        arrangement.height = (y - self.spacing).max(0);
        arrangement
    }

    fn navigate(&self, _: &Arrangement, slots: &[Slot], from: usize, dir: Direction) -> Option<usize> {
        match dir {
            Direction::Up => step(slots, from, false),
            Direction::Down => step(slots, from, true),
            Direction::Left | Direction::Right => None,
        }
    }

    fn natural_width(&self, slots: &[Slot], max: i32, item_width: &dyn Fn(usize) -> i32) -> i32 {
        (0..slots.len()).map(item_width).max().unwrap_or(0).min(max)
    }
}

/// Tiles in rows; the arrows move in two dimensions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Grid {
    pub item_width: i32,
    pub item_height: i32,
    pub spacing: i32,
    /// Tiles per row; `None` fits as many as the width takes.
    pub columns: Option<u16>,
}

impl Grid {
    fn columns(&self, width: i32) -> usize {
        match self.columns {
            Some(n) => usize::from(n.max(1)),
            None => ((width + self.spacing) / (self.item_width + self.spacing).max(1)).max(1) as usize,
        }
    }

    /// Runs of entries: a separator starts a new one.
    fn runs(slots: &[Slot]) -> Vec<Vec<usize>> {
        let mut runs = alloc::vec![Vec::new()];
        for (s, slot) in slots.iter().enumerate() {
            match slot {
                Slot::Entry(_) => runs.last_mut().expect("never empty").push(s),
                Slot::Separator => runs.push(Vec::new()),
            }
        }
        runs.retain(|r| !r.is_empty());
        runs
    }
}

impl MenuLayout for Grid {
    fn arrange(&self, slots: &[Slot], width: i32) -> Arrangement {
        let columns = self.columns(width);
        let mut arrangement =
            Arrangement { rects: alloc::vec![Rect::default(); slots.len()], ..Arrangement::default() };
        let mut y = 0;
        for run in Self::runs(slots) {
            for row in run.chunks(columns) {
                let n = row.len() as i32;
                let row_width = n * self.item_width + (n - 1) * self.spacing;
                // Each row centred, as a row of icons is.
                let mut x = ((width - row_width) / 2).max(0);
                for &slot in row {
                    arrangement.rects[slot] = Rect::new(x, y, self.item_width, self.item_height);
                    x += self.item_width + self.spacing;
                }
                arrangement.width = arrangement.width.max(row_width);
                arrangement.rows.push(row.to_vec());
                y += self.item_height + self.spacing;
            }
        }
        arrangement.width = arrangement.width.max(width);
        arrangement.height = (y - self.spacing).max(0);
        arrangement
    }

    fn navigate(&self, arrangement: &Arrangement, slots: &[Slot], from: usize, dir: Direction) -> Option<usize> {
        match dir {
            Direction::Left => step(slots, from, false),
            Direction::Right => step(slots, from, true),
            Direction::Up | Direction::Down => {
                let row = arrangement.row_of(from)?;
                let target = if dir == Direction::Up { row.checked_sub(1)? } else { row + 1 };
                nearest_x(arrangement, arrangement.rows.get(target)?, centre_x(&arrangement.rects[from]))
            }
        }
    }

    fn natural_width(&self, slots: &[Slot], max: i32, _: &dyn Fn(usize) -> i32) -> i32 {
        let widest = Self::runs(slots).iter().map(Vec::len).max().unwrap_or(0) as i32;
        let fit = self.columns(max) as i32;
        let n = widest.min(fit).max(1);
        (n * self.item_width + (n - 1) * self.spacing).min(max)
    }
}

fn centre_x(rect: &Rect) -> i32 {
    rect.x + rect.w / 2
}

/// The slot of `row` whose centre is nearest `x`.
#[must_use]
pub fn nearest_x(arrangement: &Arrangement, row: &[usize], x: i32) -> Option<usize> {
    row.iter().copied().min_by_key(|&s| (centre_x(&arrangement.rects[s]) - x).abs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    #[test]
    fn anchors_and_offsets() {
        let screen = Rect::new(0, 0, 1000, 800);
        assert_eq!(place(Anchor::TopLeft, (10, 20), (100, 50), screen), Rect::new(10, 20, 100, 50));
        assert_eq!(place(Anchor::Center, (0, 0), (100, 50), screen), Rect::new(450, 375, 100, 50));
        assert_eq!(place(Anchor::Bottom, (0, -64), (200, 30), screen), Rect::new(400, 706, 200, 30));
        assert_eq!(place(Anchor::BottomRight, (-10, -10), (100, 50), screen), Rect::new(890, 740, 100, 50));
        assert_eq!(place(Anchor::Right, (0, 0), (100, 50), screen), Rect::new(900, 375, 100, 50));
    }

    #[test]
    fn lengths() {
        assert_eq!(resolve(Length::Px(40), 0, 1500), Some(60));
        assert_eq!(resolve(Length::Px(-3), 0, 1500), Some(-5));
        assert_eq!(resolve(Length::Percent { percent: 50, px: 0 }, 1920, 2000), Some(960));
        assert_eq!(resolve(Length::Percent { percent: 100, px: -96 }, 1920, 2000), Some(1728));
        assert_eq!(resolve(Length::Auto, 1920, 1000), None);
    }

    #[test]
    fn clamped_to_the_screen() {
        let screen = Rect::new(0, 0, 640, 480);
        assert_eq!(clamp(Rect::new(10, 10, 100, 100), screen), (Rect::new(10, 10, 100, 100), false));
        assert_eq!(clamp(Rect::new(600, -20, 100, 100), screen), (Rect::new(540, 0, 100, 100), true));
        assert_eq!(clamp(Rect::new(-50, 0, 800, 600), screen), (Rect::new(0, 0, 640, 480), true));
    }

    fn slots(entries: usize, tools: usize) -> Vec<Slot> {
        let mut out: Vec<Slot> = (0..entries).map(Slot::Entry).collect();
        if tools > 0 {
            out.push(Slot::Separator);
            out.extend((entries..entries + tools).map(Slot::Entry));
        }
        out
    }

    #[test]
    fn list_rows_and_moves() {
        let list = List { item_height: 44, spacing: 0 };
        let s = slots(3, 2);
        let a = list.arrange(&s, 500);
        assert_eq!(a.rects[1], Rect::new(0, 44, 500, 44));
        assert_eq!(a.height, 6 * 44);
        assert_eq!(list.navigate(&a, &s, 2, Direction::Down), Some(4), "over the separator");
        assert_eq!(list.navigate(&a, &s, 4, Direction::Up), Some(2));
        assert_eq!(list.navigate(&a, &s, 0, Direction::Up), None);
        assert_eq!(list.navigate(&a, &s, 5, Direction::Down), None);
        assert_eq!(list.navigate(&a, &s, 1, Direction::Right), None);
        assert_eq!(list.natural_width(&s, 300, &|slot| 100 + slot as i32 * 50), 300);
        assert_eq!(list.natural_width(&s, 900, &|slot| 100 + slot as i32 * 50), 350);
    }

    #[test]
    fn grid_rows_wrap_and_centre() {
        let grid = Grid { item_width: 100, item_height: 120, spacing: 20, columns: None };
        let s = slots(5, 0);
        // (100 + 20) * 2 + 100 = 340: three to a row.
        let a = grid.arrange(&s, 340);
        assert_eq!(a.rows, vec![vec![0, 1, 2], vec![3, 4]]);
        assert_eq!(a.rects[0], Rect::new(0, 0, 100, 120));
        // The second row of two is centred: (340 - 220) / 2.
        assert_eq!(a.rects[3], Rect::new(60, 140, 100, 120));
        assert_eq!(a.height, 260);
        assert_eq!(grid.navigate(&a, &s, 0, Direction::Right), Some(1));
        assert_eq!(grid.navigate(&a, &s, 2, Direction::Right), Some(3), "on to the next row");
        assert_eq!(grid.navigate(&a, &s, 3, Direction::Left), Some(2));
        assert_eq!(grid.navigate(&a, &s, 0, Direction::Down), Some(3), "the nearest below");
        assert_eq!(grid.navigate(&a, &s, 2, Direction::Down), Some(4));
        // Halfway between two: the first.
        assert_eq!(grid.navigate(&a, &s, 4, Direction::Up), Some(1));
        assert_eq!(grid.navigate(&a, &s, 1, Direction::Up), None);
        assert_eq!(grid.navigate(&a, &s, 3, Direction::Down), None);
        assert_eq!(grid.natural_width(&s, 2000, &|_| 0), 5 * 100 + 4 * 20);
        assert_eq!(grid.natural_width(&s, 340, &|_| 0), 340);
    }

    #[test]
    fn grid_tools_start_a_row_and_columns_can_be_fixed() {
        let grid = Grid { item_width: 100, item_height: 100, spacing: 10, columns: Some(2) };
        let s = slots(3, 2);
        let a = grid.arrange(&s, 1000);
        assert_eq!(a.rows, vec![vec![0, 1], vec![2], vec![4, 5]]);
        assert!(a.rects[3].is_empty(), "the separator takes no room");
        assert_eq!(grid.navigate(&a, &s, 2, Direction::Right), Some(4));
        assert_eq!(grid.navigate(&a, &s, 2, Direction::Down), Some(4));
    }

    #[test]
    fn scrolling_shows_the_selection() {
        let list = List { item_height: 40, spacing: 0 };
        let s = slots(10, 0);
        let a = list.arrange(&s, 100);
        assert_eq!(a.scroll_to(0, 120, 0), 0);
        assert_eq!(a.scroll_to(4, 120, 0), 80);
        assert_eq!(a.scroll_to(3, 120, 80), 80, "already visible");
        assert_eq!(a.scroll_to(1, 120, 80), 40);
        assert_eq!(a.scroll_to(9, 120, 0), 280);
        assert_eq!(a.scroll_to(9, 1000, 50), 0, "everything fits");
        assert_eq!(a.rows_height(3), 120);
        assert_eq!(a.rows_height(0), 0);
    }
}
