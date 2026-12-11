//! The full-screen views over the theme's background: the editor, the log
//! and the problem list are grids of cells in the mono font, laid out by
//! [`catnip_core::present`] exactly as in text mode; the error dialog is
//! a card in the middle. They use the palette's roles (`text`, `accent`,
//! `error`, ...) and font roles (`mono`, `title`, ...), so they follow
//! the theme's colours without a theme describing them.
//!
//! The snapshot list is a grid too, on a card over the menu screen, in the
//! colours and font of the theme's `snapshots` widget.

use alloc::vec::Vec;

use catnip_core::menu::{ErrorReport, Menu, View};
use catnip_core::present::{self, Row, SnapshotLayout, Tone};

use crate::canvas::Canvas;
use crate::color::Color;
use crate::font::{Face, Fonts};
use crate::geom::Rect;
use crate::layout;

use super::look::{Fill, Pal, over};
use super::{Gui, Screen};

/// How dark the menu screen goes under the snapshot list, in percent.
const SCRIM: u8 = 55;
/// The widest the snapshot card grows on its own, logical pixels.
const SNAPSHOT_WIDTH: i32 = 1000;

/// A grid of mono cells: the editor, the log, the problem list.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Grid {
    pub area: Rect,
    pub cols: usize,
    pub rows: usize,
    /// A cell's width in 1/64 pixel.
    pub advance: i32,
    pub line: i32,
    pub ascent: i32,
}

impl Grid {
    fn row_rect(&self, y: usize) -> Rect {
        Rect::new(self.area.x, self.area.y + y as i32 * self.line, self.area.w, self.line)
    }

    fn cell_x(&self, col: usize) -> i32 {
        self.area.x + ((col as i32 * self.advance + 32) >> 6)
    }
}

impl Gui {
    fn margin(&self) -> i32 {
        let logical_w = self.comp.bounds().w * 1000 / self.scene.scale as i32;
        self.scene.s(if logical_w < 700 { 20 } else { 48 })
    }

    /// The log or the problem list, whole.
    pub(super) fn draw_list(&mut self, menu: &mut Menu, screen: Screen) {
        let full = self.comp.bounds();
        let fresh = self.base != Some(screen);
        self.panel_base(screen);
        let grid = self.grid;
        let page = grid.rows.saturating_sub(2);
        let (title, lines) = if screen == Screen::Log {
            (present::LOG_TITLE, present::log_lines(menu, &(self.log)(), grid.cols, page))
        } else {
            (present::PROBLEMS_TITLE, present::problem_lines(menu, grid.cols, page))
        };
        let canvas = self.comp.begin(if fresh { full } else { grid.area });
        let mut rows = Vec::with_capacity(lines.len() + 2);
        rows.push(present::row(grid.cols, title, Tone::Strong));
        rows.push(Vec::new());
        rows.extend(lines.iter().map(|(tone, line)| present::row(grid.cols, line, *tone)));
        let scene = &mut self.scene;
        for (y, row) in rows.iter().enumerate().take(grid.rows) {
            draw_grid_row(canvas, &mut scene.fonts, scene.faces.mono, &scene.pal, &grid, y, row);
        }
    }

    /// A full-screen panel holding a grid of mono cells.
    pub(super) fn panel_base(&mut self, screen: Screen) {
        let full = self.comp.bounds();
        let m = self.margin();
        let panel = Rect::new(m, m, full.w - 2 * m, full.h - 2 * m);
        let pad = self.scene.s(22);
        let area = panel.inset(pad);
        let mono = self.scene.faces.mono;
        let metrics = self.scene.fonts.metrics(mono);
        let advance = self.scene.fonts.advance(mono, '0').max(64);
        let line = metrics.height().max(1);
        self.grid = Grid {
            area,
            cols: ((area.w * 64 / advance).max(20)) as usize,
            rows: ((area.h / line).max(4)) as usize,
            advance,
            line,
            ascent: metrics.ascent,
        };
        if self.base == Some(screen) {
            return;
        }
        self.base = Some(screen);
        let (radius, border) = (self.scene.s(14), self.scene.s(1).max(1));
        let below = self.scene.backdrop.gradient(full);
        let pal = self.scene.pal;
        let canvas = self.comp.base();
        self.scene.paint_background(canvas);
        match &below {
            Some(g) => canvas.fill_rounded_over(panel, radius, pal.surface, g),
            None => canvas.fill_rounded(panel, radius, pal.surface),
        }
        canvas.stroke_rounded(panel, radius, border, pal.border);
    }

    /// Draws the editor rows that changed since the last time. `fresh`: the
    /// whole screen was just restored, rows included.
    pub(super) fn draw_editor(&mut self, menu: &mut Menu, fresh: bool) {
        let grid = self.grid;
        menu.set_editor_width(grid.cols);
        let Some(editor) = menu.editor() else { return };
        let rows = self.editor.rows(editor, grid.cols, grid.rows);
        self.drawn.resize(rows.len(), None);
        for (y, row) in rows.into_iter().enumerate() {
            if self.drawn[y].as_ref() == Some(&row) {
                continue;
            }
            let rect = grid.row_rect(y);
            let canvas = if fresh { self.comp.more(rect) } else { self.comp.begin(rect) };
            let scene = &mut self.scene;
            draw_grid_row(canvas, &mut scene.fonts, scene.faces.mono, &scene.pal, &grid, y, &row);
            self.drawn[y] = Some(row);
        }
    }

    /// The base of the snapshot list: the menu screen as it stands, dimmed
    /// for an overlay, and the empty card. Sets the grid the rows go in.
    pub(super) fn snapshot_base(&mut self, menu: &mut Menu) {
        let full = self.comp.bounds();
        self.place(menu);
        self.base = Some(Screen::Snapshots);
        let m = self.margin();
        let canvas = self.comp.base();
        self.scene.paint_base(canvas, menu);
        self.scene.paint_live(canvas, menu, full);
        let look = self.scene.snapshots.clone();
        if look.dim {
            canvas.fill(full, Color::BLACK.with_opacity(SCRIM));
        }
        let fonts = &mut self.scene.fonts;
        let metrics = fonts.metrics(look.face);
        let advance = fonts.advance(look.face, '0').max(64);
        let line = metrics.height().max(1);
        // The card: as the widget sizes it, or wide enough for a long
        // description and tall enough for every row, inside the margins.
        let scale = self.scene.scale;
        let res = |l, parent| layout::resolve(l, parent, scale);
        let max_w = look.max_width.and_then(|l| res(l, full.w)).unwrap_or(full.w - 2 * m).clamp(0, full.w);
        let max_h = look.max_height.and_then(|l| res(l, full.h)).unwrap_or(full.h - 2 * m).clamp(0, full.h);
        let count = menu.snapshot_list().map_or(1, |list| list.rows.len());
        // The layout's first row is a gap; the card's padding is one already.
        let lines = SnapshotLayout::height_for(count) as i32 - 1;
        let w = res(look.size[0], full.w).unwrap_or(layout::px(SNAPSHOT_WIDTH, scale)).clamp(0, max_w);
        let h = res(look.size[1], full.h).unwrap_or(lines * line + 2 * look.padding).clamp(0, max_h);
        let offset = (res(look.offset[0], full.w).unwrap_or(0), res(look.offset[1], full.h).unwrap_or(0));
        let (card, _) = layout::clamp(layout::place(look.anchor, offset, (w, h), full), full);
        // Opaque, whatever the theme's colours: the menu must not show
        // through the rows.
        let below = self.scene.backdrop.tone();
        let background = match look.background {
            Fill::Solid(c) => Fill::Solid(over(c, below)),
            Fill::Linear { from, to, angle } => Fill::Linear { from: over(from, below), to: over(to, below), angle },
        };
        super::paint::fill(canvas, card, look.radius, background, None);
        if let Some(stroke) = look.line {
            canvas.stroke_rounded(card, look.radius, stroke.width, stroke.color);
        }
        let area = card.inset(look.padding);
        self.grid = Grid {
            area,
            cols: ((area.w.max(0) * 64 / advance).max(20)) as usize,
            rows: ((area.h / line).max(1)) as usize,
            advance,
            line,
            ascent: metrics.ascent,
        };
    }

    /// Draws the snapshot rows that changed since the last time. `fresh`:
    /// the whole screen was just restored, rows included.
    pub(super) fn draw_snapshot_rows(&mut self, menu: &mut Menu, fresh: bool) {
        let grid = self.grid;
        let format = core::mem::take(&mut self.scene.snapshots.date_format);
        // One row more: the layout's first is a gap, left out.
        let rows = self.snapshots.rows(menu, grid.cols, grid.rows + 1, &format);
        self.scene.snapshots.date_format = format;
        self.drawn.resize(grid.rows, None);
        for (y, row) in rows.into_iter().skip(1).enumerate().take(grid.rows) {
            if self.drawn[y].as_ref() == Some(&row) {
                continue;
            }
            let rect = grid.row_rect(y);
            let canvas = if fresh { self.comp.more(rect) } else { self.comp.begin(rect) };
            let scene = &mut self.scene;
            let look = &scene.snapshots;
            draw_grid_row(canvas, &mut scene.fonts, look.face, &look.pal, &grid, y, &row);
            self.drawn[y] = Some(row);
        }
    }

    /// The error dialog: a card in the middle of the screen.
    pub(super) fn draw_error(&mut self, menu: &Menu) {
        let View::Error(report) = menu.view() else { return };
        let report: &ErrorReport = report;
        self.base = Some(Screen::Error);
        let full = self.comp.bounds();
        let m = self.margin();
        let s = |v| self.scene.s(v);
        let w = s(820).min(full.w - 2 * m);
        let pad = s(28);
        let (gap, stripe, radius, border) = (s(14), s(4), s(14), s(1).max(1));
        let scene = &mut self.scene;
        let (pal, faces) = (scene.pal, scene.faces.clone());
        let title_h = scene.fonts.metrics(faces.title).height();
        let body_h = scene.fonts.metrics(faces.body).height();
        let small_h = scene.fonts.metrics(faces.small).height();
        let mut lines = Vec::new();
        for line in &report.lines {
            lines.extend(scene.fonts.wrap(faces.body, line, w - 2 * pad));
        }
        let room = ((full.h - 2 * m - 2 * pad - title_h - small_h - 2 * gap) / body_h.max(1)).max(0) as usize;
        lines.truncate(room);
        let h = 2 * pad + title_h + gap + lines.len() as i32 * body_h + gap + small_h;
        let card = Rect::new((full.w - w) / 2, (full.h - h) / 2, w, h);
        let title = scene.fonts.ellipsize(faces.title, &report.title, w - 2 * pad);
        let below = scene.backdrop.gradient(full);
        let canvas = self.comp.base();
        scene.paint_background(canvas);
        match &below {
            Some(g) => canvas.fill_rounded_over(card, radius, pal.surface, g),
            None => canvas.fill_rounded(card, radius, pal.surface),
        }
        canvas.stroke_rounded(card, radius, border, pal.error.with_opacity(70));
        canvas.fill(Rect::new(card.x + radius, card.y + border, card.w - 2 * radius, stripe), pal.error);
        let fonts = &mut scene.fonts;
        let mut y = card.y + pad;
        let metrics = fonts.metrics(faces.title);
        fonts.draw(canvas, faces.title, card.x + pad, y + metrics.ascent, &title, pal.error);
        y += title_h + gap;
        let metrics = fonts.metrics(faces.body);
        for line in &lines {
            fonts.draw(canvas, faces.body, card.x + pad, y + metrics.ascent, line, pal.text);
            y += body_h;
        }
        y += gap;
        let metrics = fonts.metrics(faces.small);
        fonts.draw(canvas, faces.small, card.x + pad, y + metrics.ascent, present::ERROR_DISMISS, pal.muted);
        self.comp.begin(full);
    }
}

/// Where the password card's live parts are, from the last full draw.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct PasswordCard {
    /// The inside of the field, where the mask characters go.
    pub field: Rect,
    /// The line under the field.
    pub status: Rect,
}

impl Gui {
    /// The password prompt: a card in the middle of the screen with the
    /// field, drawn whole when `fresh`; otherwise only the field and the
    /// status line, which are all a key or the wait changes.
    pub(super) fn draw_password(&mut self, menu: &Menu, fresh: bool) {
        let Some(prompt) = present::password_prompt(menu) else { return };
        if fresh {
            self.password_base(&prompt);
        }
        let card = self.password;
        let caret_w = self.scene.s(2).max(1);
        let scene = &mut self.scene;
        let (pal, faces) = (scene.pal, scene.faces.clone());
        // Both live regions are restored from the base and marked dirty;
        // each is then drawn under its own clip.
        let canvas = if fresh {
            self.comp.begin(self.comp.bounds())
        } else {
            self.comp.begin(card.field);
            self.comp.begin(card.status)
        };
        let fonts = &mut scene.fonts;
        // The field: one bullet per character typed, the last ones if they
        // do not all fit, then a caret.
        canvas.set_clip(card.field);
        let metrics = fonts.metrics(faces.body);
        let baseline = card.field.y + (card.field.h - metrics.height()) / 2 + metrics.ascent;
        let bullet = fonts.advance(faces.body, '\u{2022}').max(64);
        let room = ((card.field.w * 64 / bullet) as usize).saturating_sub(1);
        let mask: alloc::string::String = core::iter::repeat_n('\u{2022}', prompt.typed.min(room)).collect();
        let end = fonts.draw(canvas, faces.body, card.field.x, baseline, &mask, pal.strong);
        let caret = Rect::new(card.field.x + end + 2, baseline - metrics.ascent, caret_w, metrics.height());
        canvas.fill(caret, pal.accent);
        canvas.set_clip(card.status);
        let metrics = fonts.metrics(faces.body);
        let (tone, text) = &prompt.status;
        let text = fonts.ellipsize(faces.body, text, card.status.w);
        fonts.draw(canvas, faces.body, card.status.x, card.status.y + metrics.ascent, &text, tone_color(&pal, *tone));
    }

    /// The password card's static parts, into the base layer.
    fn password_base(&mut self, prompt: &present::PasswordPrompt) {
        self.base = Some(Screen::Password);
        let full = self.comp.bounds();
        let m = self.margin();
        let s = |v| self.scene.s(v);
        let w = s(640).min(full.w - 2 * m);
        let (pad, gap, inner) = (s(28), s(14), s(10));
        let (stripe, radius, border, field_radius) = (s(4), s(14), s(1).max(1), s(8));
        let scene = &mut self.scene;
        let (pal, faces) = (scene.pal, scene.faces.clone());
        let title_h = scene.fonts.metrics(faces.title).height();
        let body_h = scene.fonts.metrics(faces.body).height();
        let small_h = scene.fonts.metrics(faces.small).height();
        let subtitle = scene.fonts.wrap(faces.body, &prompt.subtitle, w - 2 * pad);
        let field_h = body_h + 2 * inner;
        let h = 2 * pad + title_h + gap + subtitle.len() as i32 * body_h + gap + field_h + gap + body_h + gap + small_h;
        let card = Rect::new((full.w - w) / 2, (full.h - h).max(0) / 2, w, h);
        let below = scene.backdrop.gradient(full);
        let canvas = self.comp.base();
        scene.paint_background(canvas);
        match &below {
            Some(g) => canvas.fill_rounded_over(card, radius, pal.surface, g),
            None => canvas.fill_rounded(card, radius, pal.surface),
        }
        canvas.stroke_rounded(card, radius, border, pal.border);
        canvas.fill(Rect::new(card.x + radius, card.y + border, card.w - 2 * radius, stripe), pal.accent);
        let fonts = &mut scene.fonts;
        let (x, mut y) = (card.x + pad, card.y + pad);
        let title = fonts.ellipsize(faces.title, &prompt.title, w - 2 * pad);
        fonts.draw(canvas, faces.title, x, y + fonts.metrics(faces.title).ascent, &title, pal.strong);
        y += title_h + gap;
        for line in &subtitle {
            fonts.draw(canvas, faces.body, x, y + fonts.metrics(faces.body).ascent, line, pal.text);
            y += body_h;
        }
        y += gap;
        let field = Rect::new(x, y, w - 2 * pad, field_h);
        canvas.fill_rounded(field, field_radius, pal.border.with_opacity(35));
        canvas.stroke_rounded(field, field_radius, border, pal.accent);
        y += field_h + gap;
        let status = Rect::new(x, y, w - 2 * pad, body_h);
        y += body_h + gap;
        fonts.draw(canvas, faces.small, x, y + fonts.metrics(faces.small).ascent, prompt.hint, pal.muted);
        self.password = PasswordCard { field: field.inset(inner), status };
    }
}

/// The palette colour of a tone.
fn tone_color(pal: &Pal, tone: Tone) -> crate::color::Color {
    match tone {
        Tone::Normal => pal.text,
        Tone::Strong => pal.strong,
        Tone::Muted => pal.muted,
        Tone::Name => pal.name,
        Tone::Warning => pal.warning,
        Tone::Error => pal.error,
        Tone::Good => pal.good,
    }
}

/// Draws one grid row, cell by cell so columns line up whatever font
/// draws each character.
fn draw_grid_row(canvas: &mut Canvas, fonts: &mut Fonts, face: Face, pal: &Pal, grid: &Grid, y: usize, row: &Row) {
    let rect = grid.row_rect(y);
    let baseline = rect.y + grid.ascent + (grid.line - fonts.metrics(face).height()) / 2;
    let mut col = 0;
    let mut buf = [0u8; 4];
    for seg in row {
        let len = seg.text.chars().count();
        let color = if seg.highlight { pal.on_accent } else { tone_color(pal, seg.tone) };
        if seg.highlight {
            let (x0, x1) = (grid.cell_x(col), grid.cell_x(col + len));
            canvas.fill_rounded(Rect::new(x0, rect.y, x1 - x0, rect.h), (grid.line / 6).max(1), pal.accent);
        }
        for (i, c) in seg.text.chars().enumerate() {
            if c != ' ' {
                fonts.draw(canvas, face, grid.cell_x(col + i), baseline, c.encode_utf8(&mut buf), color);
            }
        }
        col += len;
    }
}
