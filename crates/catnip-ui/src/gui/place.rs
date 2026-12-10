//! Placing the menu screen's widgets (DESIGN.md, Layout): each widget's
//! size, from the theme or measured, then its rectangle from its anchor
//! and offset, kept on the screen; each menu's items inside it; which
//! widgets are redrawn as they change; and where the arrow keys lead.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use catnip_core::entry::Entry;
use catnip_core::menu::{self, Menu, Neighbours};
use catnip_core::present;
use log::warn;

use crate::geom::Rect;
use crate::layout::{self, Direction, Slot};
use crate::theme::{LabelPos, Length, Source, Style, Visibility};

use super::look::{Content, Kind, MenuBox, Scene};

/// What a template is rendered for.
#[derive(Debug, Clone, Copy)]
pub(super) enum Pick<'a> {
    /// The screen as it is.
    Now,
    /// The widest it can be: this entry selected (or none), the countdown
    /// at its start, every hint shown, the clock at `00:00`.
    Widest(Option<&'a Entry>),
}

/// The slots of a menu showing `source`. The entries menu shows the tools
/// too, after a gap, when no menu of its own does.
fn slots(entries: &[Entry], source: Source, tools_menu: bool) -> Vec<Slot> {
    let indices = |tools: bool| {
        entries.iter().enumerate().filter(move |(_, e)| e.is_tool() == tools).map(|(i, _)| Slot::Entry(i))
    };
    match source {
        Source::Tools => indices(true).collect(),
        Source::Entries if tools_menu => indices(false).collect(),
        Source::Entries => {
            menu::list_rows(entries).into_iter().map(|r| r.map_or(Slot::Separator, Slot::Entry)).collect()
        }
    }
}

impl Scene {
    /// Places every widget for `menu`'s entries and banner.
    pub(super) fn place(&mut self, menu: &Menu) {
        let tools_menu = self.menus.iter().any(|m| m.source == Source::Tools);
        for m in &mut self.menus {
            m.slots = slots(menu.entries(), m.source, tools_menu);
        }
        for i in 0..self.widgets.len() {
            self.place_widget(i, menu);
        }
        // A widget over a live one must be redrawn with it, after it, so
        // it is live too; and a menu's panel over a live widget is drawn
        // with the menu's items rather than into the base.
        let mut live: Vec<Rect> = Vec::new();
        for w in &mut self.widgets {
            let under_live = live.iter().any(|r| r.overlaps(&w.rect));
            if let Kind::Menu(mi) = w.kind {
                self.menus[mi].panel_live = under_live;
            }
            w.live = Scene::changes(&w.kind) || under_live;
            if w.live && !w.rect.is_empty() {
                live.push(w.rect);
            }
            w.memo = String::new();
        }
        self.placed = true;
    }

    /// The widest a text widget can be, in pixels.
    fn widest(&mut self, content: &Content, face: crate::font::Face, menu: &Menu) -> i32 {
        let per_entry = match content {
            Content::Template(t) => t.depends().selection,
            Content::Details { .. } => true,
            Content::Hints { .. } => false,
        };
        let texts: Vec<String> = if per_entry && !menu.entries().is_empty() {
            menu.entries().iter().map(|e| self.render(content, menu, Pick::Widest(Some(e)))).collect()
        } else {
            vec![self.render(content, menu, Pick::Widest(menu.selected_entry()))]
        };
        texts.iter().map(|t| self.fonts.measure(face, t)).max().unwrap_or(0)
    }

    fn place_widget(&mut self, i: usize, menu: &Menu) {
        let screen = self.screen;
        let scale = self.scale;
        let res = |l: Length, parent: i32| layout::resolve(l, parent, scale);
        let w = &self.widgets[i];
        let max_w = w.max_width.and_then(|l| res(l, screen.w)).unwrap_or(screen.w).clamp(0, screen.w);
        let max_h = w.max_height.and_then(|l| res(l, screen.h)).unwrap_or(screen.h).clamp(0, screen.h);
        let (fixed_w, fixed_h) = (res(w.size[0], screen.w), res(w.size[1], screen.h));
        let offset = (res(w.offset[0], screen.w).unwrap_or(0), res(w.offset[1], screen.h).unwrap_or(0));
        let (anchor, kind) = (w.anchor, w.kind.clone_shape());
        let (width, height) = match kind {
            Shape::Menu(mi) => self.size_menu(mi, menu, fixed_w, fixed_h, max_w, max_h),
            Shape::Text => {
                let Kind::Text { content, ink } = &self.widgets[i].kind else { unreachable!() };
                let (content, face) = (content.clone(), ink.face);
                let h = self.fonts.metrics(face).height();
                (fixed_w.unwrap_or_else(|| self.widest(&content, face, menu)), fixed_h.unwrap_or(h))
            }
            Shape::Countdown => {
                let Kind::Countdown { format, ink, bar } = &self.widgets[i].kind else { unreachable!() };
                let (format, ink, bar) = (format.clone(), *ink, *bar);
                let text_h = ink.map_or(0, |ink| self.fonts.metrics(ink.face).height());
                let bar_h =
                    bar.map_or(0, |b| b.height.unwrap_or(self.s(6)) + if ink.is_some() { self.s(6) } else { 0 });
                let auto_w = match ink {
                    Some(ink) => self.widest(&Content::Template(format), ink.face, menu),
                    None => self.s(240),
                };
                (fixed_w.unwrap_or(auto_w), fixed_h.unwrap_or(text_h + bar_h))
            }
            Shape::Message => {
                let Kind::Message { face, padding, .. } = self.widgets[i].kind else { unreachable!() };
                let text = present::banner(menu).map(|(_, t)| t).unwrap_or_default();
                let auto_w = self.fonts.measure(face, &text) + 2 * padding + self.s(8);
                (fixed_w.unwrap_or(auto_w), fixed_h.unwrap_or(self.fonts.metrics(face).height() + padding))
            }
            Shape::Image(iw, ih) => {
                let natural = (layout::px(iw, scale), layout::px(ih, scale));
                match (fixed_w, fixed_h) {
                    (Some(w), Some(h)) => (w, h),
                    (Some(w), None) => (w, (i64::from(w) * i64::from(ih) / i64::from(iw.max(1))) as i32),
                    (None, Some(h)) => ((i64::from(h) * i64::from(iw) / i64::from(ih.max(1))) as i32, h),
                    (None, None) => natural,
                }
            }
            Shape::Rect => (fixed_w.unwrap_or(0), fixed_h.unwrap_or(0)),
        };
        // A menu keeps one whole row, whatever `max_height` says.
        let max_h = if matches!(kind, Shape::Menu(_)) { screen.h } else { max_h };
        let size = (width.clamp(0, max_w), height.clamp(0, max_h));
        let (rect, moved) = layout::clamp(layout::place(anchor, offset, size, screen), screen);
        if moved && !self.placed && size.0 > 0 && size.1 > 0 {
            warn!(
                "{}: the widget does not fit on the {}x{} screen; moved inside",
                self.widgets[i].at, screen.w, screen.h
            );
        }
        self.widgets[i].rect = rect;
        match kind {
            Shape::Menu(mi) => self.fit_menu(mi, rect, menu),
            Shape::Image(..) => self.scale_image(i),
            _ => {}
        }
    }

    fn scale_image(&mut self, i: usize) {
        let rect = self.widgets[i].rect;
        if let Kind::Image { image, scaled, .. } = &mut self.widgets[i].kind {
            let (w, h) = (rect.w as u32, rect.h as u32);
            if scaled.as_ref().is_some_and(|s| s.width() == w && s.height() == h) {
                return;
            }
            *scaled = if w == 0 || h == 0 {
                None
            } else {
                image.fit(w, h, crate::image::Fit::Contain).inspect_err(|e| warn!("image: {e}")).ok()
            };
        }
    }

    /// The widest a list item is: its title in the selected face, the
    /// subtitle and the badge.
    fn item_width(&mut self, m: &MenuBox, entry: &Entry) -> i32 {
        let mut w = 2 * m.pad + if entry.parent.is_some() { m.indent } else { 0 };
        if m.icon > 0 {
            w += m.icon + m.gap;
        }
        if m.label != LabelPos::Hidden {
            w += self.fonts.measure(m.selected.face, &entry.title).max(self.fonts.measure(m.normal.face, &entry.title));
            if let Some(subtitle) = &entry.subtitle {
                w += m.gap + self.fonts.measure(self.faces.small, subtitle);
            }
            if let Some(count) = present::snapshot_count(entry) {
                w += m.gap + self.fonts.measure(self.faces.small, &count);
            }
            if entry.is_bad() {
                w += m.gap + self.fonts.measure(m.badge.face, super::paint::NO_TRIES);
            }
        }
        w
    }

    fn size_menu(
        &mut self,
        mi: usize,
        menu: &Menu,
        fixed_w: Option<i32>,
        fixed_h: Option<i32>,
        max_w: i32,
        max_h: i32,
    ) -> (i32, i32) {
        let m = self.menus[mi].clone();
        let pad2 = 2 * m.padding;
        if m.slots.is_empty() {
            // Nothing to show: the entries menu says so in one row; an
            // empty tools menu takes no room.
            return match m.source {
                Source::Entries => (fixed_w.unwrap_or(self.s(480)), fixed_h.unwrap_or(m.item_h + pad2)),
                Source::Tools => (0, 0),
            };
        }
        let width = match fixed_w {
            Some(w) => w,
            None => {
                let widths: Vec<i32> = m
                    .slots
                    .iter()
                    .map(|slot| match slot {
                        Slot::Entry(e) => self.item_width(&m, &menu.entries()[*e]),
                        Slot::Separator => 0,
                    })
                    .collect();
                let style = m.layout();
                let bar = if m.bar.visible == Visibility::Always { m.bar.width + m.gap } else { 0 };
                style.get().natural_width(&m.slots, max_w - pad2 - bar, &|slot| widths[slot]) + pad2 + bar
            }
        }
        .min(max_w);
        let height = match fixed_h {
            Some(h) => h,
            None => {
                let arrangement = m.layout().get().arrange(&m.slots, width - pad2);
                if arrangement.height + pad2 <= max_h {
                    arrangement.height + pad2
                } else {
                    // Whole rows only, and at least one.
                    let rows = (1..=arrangement.rows.len())
                        .take_while(|&k| arrangement.rows_height(k) + pad2 <= max_h)
                        .last()
                        .unwrap_or(1);
                    arrangement.rows_height(rows) + pad2
                }
            }
        };
        (width, height)
    }

    /// Lays a menu's items out in its final rectangle.
    fn fit_menu(&mut self, mi: usize, rect: Rect, menu: &Menu) {
        let m = &mut self.menus[mi];
        m.rect = rect;
        m.view = if rect.w > 2 * m.padding && rect.h > 2 * m.padding { rect.inset(m.padding) } else { Rect::default() };
        let style = m.layout();
        m.arrangement = style.get().arrange(&m.slots, m.view.w);
        let overflows = m.arrangement.height > m.view.h;
        let bar = match m.bar.visible {
            Visibility::Always => true,
            Visibility::Auto => overflows,
            Visibility::Never => false,
        };
        m.scrollbar = None;
        if bar && m.view.w > m.bar.width + m.gap {
            m.scrollbar = Some(Rect::new(m.view.right() - m.bar.width, m.view.y, m.bar.width, m.view.h));
            m.view.w -= m.bar.width + m.gap;
            m.arrangement = style.get().arrange(&m.slots, m.view.w);
        }
        m.scroll = 0;
        if let Some(scroll) = m.scroll_for(menu.selected()) {
            m.scroll = scroll;
        }
        if m.style == Style::List {
            // Rows are as wide as the view, not wider.
            let w = m.view.w;
            for r in &mut m.arrangement.rects {
                r.w = w;
            }
        }
    }

    /// Scrolls each menu to the selection; the areas that changed.
    pub(super) fn scroll(&mut self, menu: &Menu) -> Vec<Rect> {
        let mut changed = Vec::new();
        for m in &mut self.menus {
            if let Some(scroll) = m.scroll_for(menu.selected())
                && scroll != m.scroll
            {
                m.scroll = scroll;
                changed.push(m.scrolling_area());
            }
        }
        changed
    }

    /// Where each arrow leads from each entry, or `None` for one list,
    /// where the menu steps through the entries itself.
    pub(super) fn neighbours(&self, entries: usize) -> Option<Vec<Neighbours>> {
        if self.menus.len() <= 1 && self.menus.iter().all(|m| m.style == Style::List) {
            return None;
        }
        let mut table = vec![Neighbours::default(); entries];
        for (mi, m) in self.menus.iter().enumerate() {
            let style = m.layout();
            for (slot, s) in m.slots.iter().enumerate() {
                let Slot::Entry(e) = *s else { continue };
                if e >= entries {
                    continue;
                }
                for dir in Direction::ALL {
                    let target = style
                        .get()
                        .navigate(&m.arrangement, &m.slots, slot, dir)
                        .and_then(|t| match m.slots[t] {
                            Slot::Entry(t) => Some(t),
                            Slot::Separator => None,
                        })
                        .or_else(|| self.across(mi, slot, dir));
                    let n = &mut table[e];
                    match dir {
                        Direction::Up => n.up = target,
                        Direction::Down => n.down = target,
                        Direction::Left => n.left = target,
                        Direction::Right => n.right = target,
                    }
                }
            }
        }
        Some(table)
    }

    /// From an edge of menu `from`, into the nearest other menu that way
    /// (DESIGN.md, Menu styles in code): Down to its first row, Up to its
    /// last, each to the item nearest in x; Left and Right to the item
    /// nearest in y.
    fn across(&self, from: usize, slot: usize, dir: Direction) -> Option<usize> {
        let m = &self.menus[from];
        let item = m.arrangement.rects[slot];
        let (x, y) = (m.view.x + item.x + item.w / 2, m.view.y + item.y + item.h / 2);
        let centre = |r: &Rect| (r.x + r.w / 2, r.y + r.h / 2);
        let gap = |o: &MenuBox| -> Option<i32> {
            let (cx, cy) = centre(&o.rect);
            match dir {
                Direction::Down if cy > m.rect.bottom() => Some(o.rect.y - m.rect.bottom()),
                Direction::Up if cy < m.rect.y => Some(m.rect.y - o.rect.bottom()),
                Direction::Right if cx > m.rect.right() => Some(o.rect.x - m.rect.right()),
                Direction::Left if cx < m.rect.x => Some(m.rect.x - o.rect.right()),
                _ => None,
            }
        };
        let other = self
            .menus
            .iter()
            .enumerate()
            .filter(|&(i, o)| i != from && o.slots.iter().any(|s| matches!(s, Slot::Entry(_))))
            .filter_map(|(_, o)| gap(o).map(|g| (g, o)))
            .min_by_key(|&(g, o)| (g, (centre(&o.rect).0 - x).abs()))?
            .1;
        let target = match dir {
            Direction::Down | Direction::Up => {
                let row =
                    if dir == Direction::Down { other.arrangement.rows.first() } else { other.arrangement.rows.last() };
                layout::nearest_x(&other.arrangement, row?, x - other.view.x)?
            }
            Direction::Left | Direction::Right => {
                (0..other.slots.len()).filter(|&s| matches!(other.slots[s], Slot::Entry(_))).min_by_key(|&s| {
                    let r = other.arrangement.rects[s];
                    let (sx, sy) = (other.view.x + r.x + r.w / 2, other.view.y + r.y + r.h / 2);
                    ((sy - y).abs(), (sx - x).abs())
                })?
            }
        };
        match other.slots[target] {
            Slot::Entry(e) => Some(e),
            Slot::Separator => None,
        }
    }
}

/// A widget's kind without its data, to size it while borrowing the scene.
#[derive(Debug, Clone, Copy)]
enum Shape {
    Menu(usize),
    Text,
    Countdown,
    Message,
    /// The image's own size.
    Image(i32, i32),
    Rect,
}

impl Kind {
    fn clone_shape(&self) -> Shape {
        match self {
            Kind::Menu(mi) => Shape::Menu(*mi),
            Kind::Text { .. } => Shape::Text,
            Kind::Countdown { .. } => Shape::Countdown,
            Kind::Message { .. } => Shape::Message,
            Kind::Image { image, .. } => Shape::Image(image.width() as i32, image.height() as i32),
            Kind::Rect { .. } => Shape::Rect,
        }
    }
}
