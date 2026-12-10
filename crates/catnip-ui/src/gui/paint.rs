//! Drawing the menu screen: the background and the widgets that never
//! change into the base layer, then the live ones (menus, the countdown,
//! templated text) over it, again wherever something changed.
//!
//! Every widget draws inside its own rectangle, and every menu item inside
//! its own, so redrawing a rectangle from the base redraws all of it.

use alloc::string::String;
use alloc::vec::Vec;

use catnip_core::diag::Severity;
use catnip_core::entry::Entry;
use catnip_core::menu::Menu;
use catnip_core::present;

use crate::canvas::{Canvas, Gradient};
use crate::color::Color;
use crate::font::{Face, Fonts};
use crate::geom::Rect;
use crate::layout::Slot;
use crate::theme::{Align, LabelPos, Source, Style};

use super::look::{Fill, Icons, Ink, Kind, MenuBox, Scene};
use super::place::Pick;

/// The badge on an entry with no boot tries left.
pub(super) const NO_TRIES: &str = "no tries left";

/// Fills `rect` with corners rounded to `radius`. `below`: the canvas
/// holds this gradient under `rect`, which makes a translucent fill fast.
pub(super) fn fill(canvas: &mut Canvas, rect: Rect, radius: i32, fill: Fill, below: Option<&Gradient>) {
    match fill {
        Fill::Solid(c) => match below {
            Some(g) => canvas.fill_rounded_over(rect, radius, c, g),
            None => canvas.fill_rounded(rect, radius, c),
        },
        Fill::Linear { from, to, angle } => canvas.gradient_rounded(rect, radius, from, to, angle),
    }
}

/// Runs `f` with the canvas's clip narrowed to `rect`.
fn clipped(canvas: &mut Canvas, rect: Rect, f: impl FnOnce(&mut Canvas)) {
    let old = canvas.clip();
    canvas.set_clip(old.intersect(&rect));
    if !canvas.clip().is_empty() {
        f(canvas);
    }
    canvas.set_clip(old);
}

/// One line of text in `rect`, cut with an ellipsis to fit, centred
/// vertically and lined up as `align` says.
pub(super) fn text(
    canvas: &mut Canvas,
    fonts: &mut Fonts,
    face: Face,
    rect: Rect,
    text: &str,
    color: Color,
    align: Align,
) {
    if text.is_empty() || rect.w <= 0 {
        return;
    }
    let text = fonts.ellipsize(face, text, rect.w);
    let w = fonts.measure(face, &text);
    let x = match align {
        Align::Left => rect.x,
        Align::Center => rect.x + (rect.w - w) / 2,
        Align::Right => rect.right() - w,
    };
    let m = fonts.metrics(face);
    fonts.draw(canvas, face, x, rect.y + (rect.h + m.ascent - m.descent) / 2, &text, color);
}

impl Scene {
    /// Paints the background: its colour or gradient, the image, the tint.
    pub(super) fn paint_background(&self, canvas: &mut Canvas) {
        let full = self.screen;
        let opaque = match self.backdrop.fill {
            Fill::Solid(c) => c.is_opaque(),
            Fill::Linear { from, to, .. } => from.is_opaque() && to.is_opaque(),
        };
        if !opaque {
            canvas.clear(Color::BLACK);
        }
        match self.backdrop.fill {
            Fill::Solid(c) => canvas.fill(full, c),
            Fill::Linear { from, to, angle } => canvas.gradient(full, from, to, angle),
        }
        if let Some(image) = &self.backdrop.image {
            canvas.draw_image(image, 0, 0, 255);
        }
        if let Some(overlay) = self.backdrop.overlay {
            fill(canvas, full, 0, overlay, None);
        }
    }

    /// The base layer of the menu screen: the background, then each widget
    /// that does not change, and the panels of menus over no live widget.
    pub(super) fn paint_base(&mut self, canvas: &mut Canvas, menu: &Menu) {
        self.paint_background(canvas);
        let gradient = self.backdrop.gradient(self.screen);
        let mut fonts = core::mem::take(&mut self.fonts);
        let mut icons = core::mem::take(&mut self.icons);
        let mut covered: Vec<Rect> = Vec::new();
        for i in 0..self.widgets.len() {
            let w = &self.widgets[i];
            if w.rect.is_empty() {
                continue;
            }
            // Only what is drawn straight on the gradient can use it.
            let below = gradient.as_ref().filter(|_| !covered.iter().any(|r| r.overlaps(&w.rect)));
            match w.kind {
                Kind::Menu(mi) if !self.menus[mi].panel_live => {
                    let m = &self.menus[mi];
                    if m.panel.is_none() && m.line.is_none() {
                        continue;
                    }
                    self.paint_panel(canvas, m, below);
                }
                _ if !w.live => self.paint_widget(canvas, &mut fonts, &mut icons, i, menu, below),
                _ => continue,
            }
            covered.push(w.rect);
        }
        self.fonts = fonts;
        self.icons = icons;
    }

    /// Draws every live widget that overlaps `region`, in order, inside the
    /// canvas's clip.
    pub(super) fn paint_live(&mut self, canvas: &mut Canvas, menu: &Menu, region: Rect) {
        let mut fonts = core::mem::take(&mut self.fonts);
        let mut icons = core::mem::take(&mut self.icons);
        for i in 0..self.widgets.len() {
            let w = &self.widgets[i];
            if w.live && w.rect.overlaps(&region) {
                self.paint_widget(canvas, &mut fonts, &mut icons, i, menu, None);
            }
        }
        self.fonts = fonts;
        self.icons = icons;
    }

    /// What a live widget shows now, to tell when it must be redrawn.
    pub(super) fn memo(&self, i: usize, menu: &Menu) -> String {
        let w = &self.widgets[i];
        match &w.kind {
            Kind::Text { content, .. } => self.render(content, menu, Pick::Now),
            Kind::Countdown { format, bar, .. } => match self.countdown(format, menu) {
                Some((text, left)) => {
                    let px = bar.map_or(0, |_| i64::from(w.rect.w) * i64::from(left) / 1000);
                    alloc::format!("{text}\u{1}{px}")
                }
                None => String::new(),
            },
            Kind::Message { .. } => present::banner(menu).map(|(_, t)| t).unwrap_or_default(),
            Kind::Menu(_) | Kind::Image { .. } | Kind::Rect { .. } => String::new(),
        }
    }

    fn paint_panel(&self, canvas: &mut Canvas, m: &MenuBox, below: Option<&Gradient>) {
        if let Some(panel) = m.panel {
            fill(canvas, m.rect, m.radius, panel, below);
        }
        if let Some(line) = m.line {
            canvas.stroke_rounded(m.rect, m.radius, line.width, line.color);
        }
    }

    fn paint_widget(
        &self,
        canvas: &mut Canvas,
        fonts: &mut Fonts,
        icons: &mut Icons,
        i: usize,
        menu: &Menu,
        below: Option<&Gradient>,
    ) {
        let w = &self.widgets[i];
        let rect = w.rect;
        let align = |ink: &Ink| ink.align.unwrap_or(w.anchor.align());
        clipped(canvas, rect, |canvas| match &w.kind {
            Kind::Menu(mi) => {
                let m = &self.menus[*mi];
                if m.panel_live {
                    self.paint_panel(canvas, m, None);
                }
                self.paint_items(canvas, fonts, icons, m, menu);
            }
            Kind::Text { content, ink } => {
                let shown = self.render(content, menu, Pick::Now);
                text(canvas, fonts, ink.face, rect, &shown, ink.color, align(ink));
            }
            Kind::Countdown { format, ink, bar } => {
                let Some((shown, left)) = self.countdown(format, menu) else { return };
                let text_h = ink.map_or(0, |ink| fonts.metrics(ink.face).height());
                let mut text_rect = rect;
                if let Some(bar) = bar {
                    let h = match bar.height {
                        Some(h) => h.min(rect.h),
                        None if ink.is_some() => (rect.h - text_h - self.s(6)).max(self.s(4)),
                        None => rect.h,
                    };
                    let track = Rect::new(rect.x, rect.bottom() - h, rect.w, h);
                    if let Some(color) = bar.track {
                        canvas.fill_rounded(track, bar.radius, color);
                    }
                    let w = (i64::from(track.w) * i64::from(left) / 1000) as i32;
                    canvas.fill_rounded(Rect::new(track.x, track.y, w, h), bar.radius, bar.color);
                    text_rect.h = (track.y - rect.y - self.s(6)).max(text_h.min(rect.h));
                }
                if let Some(ink) = ink {
                    text(canvas, fonts, ink.face, text_rect, &shown, ink.color, align(ink));
                }
            }
            Kind::Message { face, error, warning, background, radius, padding } => {
                let Some((severity, shown)) = present::banner(menu) else { return };
                let color = if severity == Severity::Error { *error } else { *warning };
                if let Some(bg) = background {
                    fill(canvas, rect, *radius, *bg, below);
                }
                let stripe = self.s(4).max(1);
                clipped(canvas, Rect::new(rect.x, rect.y, stripe, rect.h), |canvas| {
                    canvas.fill_rounded(Rect::new(rect.x, rect.y, *radius * 2 + stripe, rect.h), *radius, color);
                });
                let inner = Rect::new(rect.x + stripe + padding, rect.y, rect.w - stripe - 2 * padding, rect.h);
                text(canvas, fonts, *face, inner, &shown, color, Align::Left);
            }
            Kind::Image { scaled: Some(image), opacity, .. } => {
                let (iw, ih) = (image.width() as i32, image.height() as i32);
                canvas.draw_image(image, rect.x + (rect.w - iw) / 2, rect.y + (rect.h - ih) / 2, *opacity);
            }
            Kind::Rect { fill: paint, line, radius } => {
                if let Some(paint) = paint {
                    fill(canvas, rect, *radius, *paint, below);
                }
                if let Some(line) = line {
                    canvas.stroke_rounded(rect, *radius, line.width, line.color);
                }
            }
            Kind::Image { scaled: None, .. } => {}
        });
    }

    /// A menu's items and scrollbar, or what it says when it has none.
    fn paint_items(&self, canvas: &mut Canvas, fonts: &mut Fonts, icons: &mut Icons, m: &MenuBox, menu: &Menu) {
        if m.slots.is_empty() {
            if m.source == Source::Entries {
                let shown = present::no_entries(menu);
                let inner = Rect::new(m.view.x + m.pad, m.view.y, m.view.w - 2 * m.pad, m.view.h);
                text(canvas, fonts, self.faces.body, inner, &shown, self.pal.warning, Align::Left);
            }
            return;
        }
        clipped(canvas, m.view, |canvas| {
            for (slot, &s) in m.slots.iter().enumerate() {
                let rect = m.item_rect(slot);
                if !rect.overlaps(&canvas.clip()) {
                    continue;
                }
                match s {
                    Slot::Separator => {
                        let thickness = (self.scale as i32 / 1000).max(1);
                        let line = Rect::new(rect.x + m.pad, rect.y + rect.h / 2, rect.w - 2 * m.pad, thickness);
                        canvas.fill(line, self.pal.border);
                    }
                    Slot::Entry(index) => {
                        let entry = &menu.entries()[index];
                        clipped(canvas, rect, |canvas| {
                            self.paint_item(canvas, fonts, icons, m, entry, index, index == menu.selected(), rect);
                        });
                    }
                }
            }
        });
        if let Some(track) = m.scrollbar {
            let total = m.arrangement.height.max(1);
            let thumb_h = (i64::from(track.h) * i64::from(m.view.h) / i64::from(total)) as i32;
            let thumb_h = thumb_h.max(m.bar.width * 4).min(track.h);
            let travel = track.h - thumb_h;
            let y = track.y + (i64::from(travel) * i64::from(m.scroll) / i64::from((total - m.view.h).max(1))) as i32;
            let r = m.bar.width / 2;
            canvas.fill_rounded(track, r, m.bar.track);
            canvas.fill_rounded(Rect::new(track.x, y, track.w, thumb_h), r, m.bar.color);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_item(
        &self,
        canvas: &mut Canvas,
        fonts: &mut Fonts,
        icons: &mut Icons,
        m: &MenuBox,
        entry: &Entry,
        index: usize,
        selected: bool,
        rect: Rect,
    ) {
        let look = if selected {
            m.selected
        } else if entry.is_bad() {
            m.disabled
        } else {
            m.normal
        };
        if let Some(bg) = look.background {
            fill(canvas, rect, look.radius, bg, None);
        }
        if let Some(line) = look.line {
            canvas.stroke_rounded(rect, look.radius, line.width, line.color);
        }
        let icon_px = (i64::from(m.icon) * i64::from(look.icon_scale) / 100) as u32;
        let badge_color = m.badge.text.unwrap_or(if selected { look.text } else { self.pal.warning });
        let below = matches!(m.label, LabelPos::Below | LabelPos::SelectedOnly | LabelPos::Hidden);
        if m.style == Style::Grid && below {
            // A tile: the icon at the top, centred, the title under it.
            let cy = if m.label == LabelPos::Hidden { rect.y + rect.h / 2 } else { rect.y + m.pad + m.icon / 2 };
            if m.icon > 0
                && let Some(image) = icons.get(index, icon_px)
            {
                let (w, h) = (image.width() as i32, image.height() as i32);
                canvas.draw_image(image, rect.x + (rect.w - w) / 2, cy - h / 2, 255);
            }
            let titled = m.label == LabelPos::Below || (m.label == LabelPos::SelectedOnly && selected);
            let th = fonts.metrics(look.face).height();
            let bh = fonts.metrics(m.badge.face).height();
            let mut title_y = if m.icon > 0 { rect.y + m.pad + m.icon + m.gap } else { rect.y + (rect.h - th) / 2 };
            // The badge sits at the top, over the icon. Without an icon
            // it would cover the title: the two are stacked instead, or
            // the badge is left out if the tile is too short for both
            // (the tile is in its disabled look all the same).
            let mut badge_y = Some(rect.y + m.pad / 2);
            if entry.is_bad() && titled && rect.y + m.pad / 2 + bh > title_y {
                badge_y = (th + bh <= rect.h).then(|| {
                    title_y = rect.y + (rect.h - th - bh) / 2;
                    title_y + th
                });
            }
            if titled {
                let line = Rect::new(rect.x + m.pad / 2, title_y, rect.w - m.pad, th);
                text(canvas, fonts, look.face, line, &entry.title, look.text, Align::Center);
            }
            if entry.is_bad()
                && let Some(y) = badge_y
            {
                let w = (fonts.measure(m.badge.face, NO_TRIES) + 2 * m.gap).min(rect.w);
                let pill = Rect::new(rect.x + (rect.w - w) / 2, y, w, bh);
                if let Some(bg) = m.badge.background {
                    fill(canvas, pill, bh / 2, bg, None);
                }
                text(canvas, fonts, m.badge.face, pill, NO_TRIES, badge_color, Align::Center);
            }
            return;
        }
        // A row: the icon, then the title, the subtitle and the badge.
        let mut x = rect.x + m.pad + if entry.parent.is_some() && m.style == Style::List { m.indent } else { 0 };
        let right = rect.right() - m.pad;
        if m.icon > 0 {
            if let Some(image) = icons.get(index, icon_px) {
                let (w, h) = (image.width() as i32, image.height() as i32);
                canvas.draw_image(image, x + (m.icon - w) / 2, rect.y + (rect.h - h) / 2, 255);
            }
            x += m.icon + m.gap;
        }
        if m.label == LabelPos::Hidden || (m.label == LabelPos::SelectedOnly && !selected) {
            return;
        }
        let row = |x: i32| Rect::new(x, rect.y, (right - x).max(0), rect.h);
        let title = fonts.ellipsize(look.face, &entry.title, right - x);
        text(canvas, fonts, look.face, row(x), &title, look.text, Align::Left);
        x += fonts.measure(look.face, &title) + m.gap;
        if let Some(subtitle) = &entry.subtitle
            && right - x > m.gap * 2
        {
            let shown = fonts.ellipsize(self.faces.small, subtitle, right - x);
            text(canvas, fonts, self.faces.small, row(x), &shown, look.subtitle, Align::Left);
            x += fonts.measure(self.faces.small, &shown) + m.gap;
        }
        if let Some(count) = present::snapshot_count(entry)
            && right - x > m.gap * 2
        {
            let shown = fonts.ellipsize(self.faces.small, &count, right - x);
            text(canvas, fonts, self.faces.small, row(x), &shown, look.subtitle, Align::Left);
            x += fonts.measure(self.faces.small, &shown) + m.gap;
        }
        if entry.is_bad() && right - x > m.gap * 2 {
            let shown = fonts.ellipsize(m.badge.face, NO_TRIES, right - x);
            if let Some(bg) = m.badge.background {
                let h = fonts.metrics(m.badge.face).height();
                let w = fonts.measure(m.badge.face, &shown) + m.gap;
                fill(canvas, Rect::new(x - m.gap / 2, rect.y + (rect.h - h) / 2, w, h), h / 2, bg, None);
            }
            text(canvas, fonts, m.badge.face, row(x), &shown, badge_color, Align::Left);
        }
    }
}
