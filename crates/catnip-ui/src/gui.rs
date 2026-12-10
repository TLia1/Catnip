//! The graphical UI: the menu model drawn in a theme (DESIGN.md, Rendering
//! stack).
//!
//! ```text
//!   [logo] Catnip 0.1.0                                   <- header
//!   ! catnip.toml:12:9: unknown key `timout` (P: details)  <- banner, if any problems
//!
//!          ╭──────────────────────────────────────╮
//!          │ ▌Arch Linux           6.12.10-arch1 ▐ │      <- selection in the accent colour
//!          │     Arch Linux (fallback)             │      <- a sub-entry
//!          │   Windows Boot Manager                │
//!          │ ───────────────────────────────────── │      <- between systems and tools
//!          │   Reboot                              │
//!          ╰──────────────────────────────────────╯
//!          \vmlinuz-linux root=PARTUUID=… rw              <- details, mono
//!               Booting Arch Linux in 5 s. …               <- countdown
//!
//!           Up/Down select   Enter boot   E edit   L log    <- hints
//! ```
//!
//! The background, header, banner and the list's panel are the base layer;
//! rows, details, countdown and hints are redrawn over it where they
//! change. The editor, the log and the problem list are grids of cells in
//! the mono font, laid out by [`catnip_core::present`] exactly as in text
//! mode; the editor redraws only the rows that changed.

use alloc::string::String;
use alloc::vec::Vec;

use catnip_core::config;
use catnip_core::diag::Severity;
use catnip_core::menu::{self, ErrorReport, Menu, Redraw, View};
use catnip_core::present::{self, EditorLayout, Row, Tone};
use log::{info, warn};

use crate::canvas::{Canvas, Gradient};
use crate::color::Color;
use crate::compositor::{Compositor, Display};
use crate::font::{Face, Font, FontId, Fonts, LineMetrics};
use crate::geom::Rect;
use crate::image::{self, Image};
use crate::theme::{self, FontSpec, Palette, Theme};

/// Why the graphical UI could not start; the caller falls back to text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuiError {
    /// The canvases did not fit in memory.
    OutOfMemory,
    /// Below 320x240 nothing fits.
    TooSmall,
    /// No font could be loaded, not even the bitmap one.
    NoFont,
}

impl core::fmt::Display for GuiError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Self::OutOfMemory => "not enough memory for the screen buffers",
            Self::TooSmall => "the screen is too small",
            Self::NoFont => "no font could be loaded",
        })
    }
}

/// Which screen the base canvas holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Menu,
    Editor,
    Log,
    Problems,
    Error,
}

fn screen_of(view: &View) -> Screen {
    match view {
        View::Menu => Screen::Menu,
        View::Editor => Screen::Editor,
        View::Log => Screen::Log,
        View::Problems => Screen::Problems,
        View::Error(_) => Screen::Error,
    }
}

#[derive(Debug, Clone, Copy)]
struct Faces {
    body: Face,
    bold: Face,
    title: Face,
    small: Face,
    mono: Face,
}

/// Where the menu screen's parts are, in physical pixels.
#[derive(Debug, Clone, Copy, Default)]
struct MenuLayout {
    header: Rect,
    banner: Option<Rect>,
    panel: Rect,
    /// The rows, inside the panel's padding.
    rows: Rect,
    /// List rows that fit.
    visible: usize,
    details: Rect,
    countdown: Rect,
    hints: Rect,
}

/// A grid of mono cells: the editor, the log, the problem list.
#[derive(Debug, Clone, Copy, Default)]
struct Grid {
    area: Rect,
    cols: usize,
    rows: usize,
    /// A cell's width in 1/64 pixel.
    advance: i32,
    line: i32,
    ascent: i32,
}

impl Grid {
    fn row_rect(&self, y: usize) -> Rect {
        Rect::new(self.area.x, self.area.y + y as i32 * self.line, self.area.w, self.line)
    }

    fn cell_x(&self, col: usize) -> i32 {
        self.area.x + ((col as i32 * self.advance + 32) >> 6)
    }
}

/// The graphical UI for one screen size.
#[derive(Debug)]
pub struct Gui {
    comp: Compositor,
    fonts: Fonts,
    faces: Faces,
    pal: Palette,
    theme: Theme,
    /// Thousandths: 1500 is 1.5x.
    scale: u32,
    logo: Option<Image>,
    base: Option<Screen>,
    layout: MenuLayout,
    /// First visible list row.
    top: usize,
    grid: Grid,
    editor: EditorLayout,
    /// The editor rows on screen, to redraw only changed ones.
    drawn: Vec<Option<Row>>,
    /// Where the log viewer's lines come from.
    log: fn() -> Vec<(log::Level, String)>,
}

impl Gui {
    /// The UI for a `width` x `height` screen in `theme`. Loads the fonts
    /// and the logo; a font that fails is replaced by the bitmap font, a
    /// logo that fails is left out.
    pub fn new(width: u32, height: u32, theme: Theme, scale: config::Scale) -> Result<Self, GuiError> {
        if width < 320 || height < 240 {
            return Err(GuiError::TooSmall);
        }
        let comp = Compositor::new(width, height).ok_or(GuiError::OutOfMemory)?;
        let scale = theme::scale_permille(scale, height);
        let mut fonts = Fonts::new();
        // The embedded bitmap font: the fallback for missing characters and
        // for a TrueType font that fails to load.
        let fallback = match Font::bitmap(crate::assets::FALLBACK_FONT) {
            Ok(font) => Some(fonts.add(font)),
            Err(e) => {
                warn!("the bitmap font cannot be used: {e}");
                None
            }
        };
        if let Some(id) = fallback {
            fonts.set_fallback(id);
        }
        // Load each font file once, however many roles use it.
        let mut loaded: Vec<(*const u8, FontId)> = Vec::new();
        let mut face = |spec: FontSpec, role: &str| -> Result<Face, GuiError> {
            let px = ((u32::from(spec.size) * scale + 500) / 1000).clamp(6, 400) as u16;
            if let Some(&(_, id)) = loaded.iter().find(|(p, _)| *p == spec.data.as_ptr()) {
                return Ok(Face { font: id, px });
            }
            let font = match Font::truetype(spec.data) {
                Ok(font) => fonts.add(font),
                Err(e) => {
                    warn!("the {role} font cannot be used ({e}); using the bitmap font");
                    fallback.ok_or(GuiError::NoFont)?
                }
            };
            loaded.push((spec.data.as_ptr(), font));
            Ok(Face { font, px })
        };
        let faces = Faces {
            body: face(theme.fonts.body, "body")?,
            bold: face(theme.fonts.bold, "bold")?,
            title: face(theme.fonts.title, "title")?,
            small: face(theme.fonts.small, "small")?,
            mono: face(theme.fonts.mono, "mono")?,
        };
        let mut gui = Self {
            comp,
            fonts,
            faces,
            pal: theme.palette,
            theme,
            scale,
            logo: None,
            base: None,
            layout: MenuLayout::default(),
            top: 0,
            grid: Grid::default(),
            editor: EditorLayout::new(),
            drawn: Vec::new(),
            log: Vec::new,
        };
        gui.logo = gui.theme.logo.and_then(|bytes| {
            let side = gui.s(40).max(1) as u32;
            match image::decode(bytes).and_then(|logo| {
                let (w, h) = (logo.width(), logo.height());
                let (lw, lh) = if w >= h { (side, (h * side / w).max(1)) } else { ((w * side / h).max(1), side) };
                logo.scaled(lw, lh)
            }) {
                Ok(logo) => Some(logo),
                Err(e) => {
                    warn!("the theme's logo cannot be used: {e}");
                    None
                }
            }
        });
        info!("graphics: {width}x{height}, scale {}.{:02}, theme {}", scale / 1000, scale % 1000 / 10, gui.theme.name);
        Ok(gui)
    }

    /// Where the log viewer reads the log from (the firmware layer's ring).
    pub fn set_log(&mut self, lines: fn() -> Vec<(log::Level, String)>) {
        self.log = lines;
    }

    /// Logical to physical pixels.
    fn s(&self, logical: i32) -> i32 {
        (logical * self.scale as i32 + 500) / 1000
    }

    /// The screen's size in pixels.
    #[must_use]
    pub fn size(&self) -> (u32, u32) {
        let b = self.comp.bounds();
        (b.w as u32, b.h as u32)
    }

    /// The finished frame, for tests and screenshots.
    #[must_use]
    pub fn frame(&self) -> &Canvas {
        self.comp.back()
    }

    /// Redraws what `redraw` names and copies it to `display`.
    pub fn draw(&mut self, menu: &mut Menu, redraw: Redraw, display: &mut dyn Display) {
        let screen = screen_of(menu.view());
        if redraw.all || self.base != Some(screen) {
            self.draw_all(menu);
        } else {
            match screen {
                Screen::Editor if redraw.editor => self.draw_editor(menu, false),
                Screen::Menu => {
                    let mut regions = Vec::new();
                    if let Some((old, new)) = redraw.selection {
                        let rows = menu::list_rows(menu.entries());
                        let top = self.top;
                        self.scroll(menu, &rows);
                        if top == self.top {
                            regions.extend([old, new].into_iter().filter_map(|index| self.entry_rect(&rows, index)));
                        } else {
                            regions.push(self.layout.panel);
                        }
                        // `E edit` comes and goes with the selection.
                        regions.extend([self.layout.details, self.layout.hints]);
                    }
                    if redraw.countdown {
                        regions.push(self.layout.countdown);
                    }
                    for region in regions {
                        self.redraw_menu(menu, region);
                    }
                }
                _ => {}
            }
        }
        self.comp.present(display);
    }

    /// Paints the screen black, before handing it to an operating system.
    pub fn clear(&mut self, display: &mut dyn Display) {
        self.comp.base().clear(Color::BLACK);
        self.base = None;
        let full = self.comp.bounds();
        self.comp.begin(full);
        self.comp.present(display);
    }

    fn draw_all(&mut self, menu: &mut Menu) {
        let screen = screen_of(menu.view());
        let full = self.comp.bounds();
        match screen {
            Screen::Menu => {
                self.layout = self.menu_layout(menu);
                let rows = menu::list_rows(menu.entries());
                self.scroll(menu, &rows);
                self.menu_base(menu);
                self.redraw_menu(menu, full);
            }
            Screen::Editor => {
                self.panel_base(screen);
                self.editor.reset();
                self.drawn.clear();
                self.comp.begin(full);
                self.draw_editor(menu, true);
            }
            Screen::Log | Screen::Problems => {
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
                for (y, row) in rows.iter().enumerate().take(grid.rows) {
                    draw_grid_row(canvas, &mut self.fonts, &self.faces, &self.pal, &grid, y, row);
                }
            }
            Screen::Error => {
                if let View::Error(report) = menu.view() {
                    let report = report.clone();
                    self.error_base(&report);
                }
                self.comp.begin(full);
            }
        }
    }

    /// The background: the theme's gradient.
    fn backdrop(&self) -> Gradient {
        Gradient { area: self.comp.bounds(), from: self.pal.bg_top, to: self.pal.bg, angle: 90 }
    }

    fn background(&mut self) {
        let below = self.backdrop();
        self.comp.base().gradient(below.area, below.from, below.to, below.angle);
    }

    fn margin(&self) -> i32 {
        let logical_w = self.comp.bounds().w * 1000 / self.scale as i32;
        self.s(if logical_w < 700 { 20 } else { 48 })
    }

    fn line(&self, face: Face) -> LineMetrics {
        self.fonts.metrics(face)
    }

    fn menu_layout(&mut self, menu: &Menu) -> MenuLayout {
        let full = self.comp.bounds();
        let m = self.margin();
        let header = Rect::new(m, m, full.w - 2 * m, self.s(40));
        let mut y = header.bottom() + self.s(18);
        let banner = present::banner(menu).map(|_| {
            let r = Rect::new(m, y, full.w - 2 * m, self.s(40));
            y = r.bottom() + self.s(18);
            r
        });
        let small = self.line(self.faces.small).height();
        let body = self.line(self.faces.body).height();
        let mono = self.line(self.faces.mono).height();
        let hints = Rect::new(m, full.h - m - small, full.w - 2 * m, small);
        let pw = self.s(self.theme.list.max_width).min(full.w - 2 * m);
        let px = (full.w - pw) / 2;
        let item = self.s(self.theme.list.item_height);
        let pad = self.s(self.theme.list.padding);
        let (gap1, gap2) = (self.s(14), self.s(8));
        let below = gap1 + mono + gap2 + body;
        let space = (hints.y - self.s(20) - y).max(0);
        let rows = menu::list_rows(menu.entries()).len().max(1);
        let visible = (((space - below - 2 * pad) / item.max(1)).max(1) as usize).min(rows);
        let panel_h = visible as i32 * item + 2 * pad;
        // The list and what is under it, a little above the middle of the space.
        let top = y + ((space - panel_h - below) / 3).max(0);
        let panel = Rect::new(px, top, pw, panel_h);
        let details = Rect::new(px, panel.bottom() + gap1, pw, mono);
        let countdown = Rect::new(px, details.bottom() + gap2, pw, body);
        MenuLayout { header, banner, panel, rows: panel.inset(pad), visible, details, countdown, hints }
    }

    fn menu_base(&mut self, menu: &Menu) {
        self.background();
        self.base = Some(Screen::Menu);
        let (pal, faces, layout) = (self.pal, self.faces, self.layout);
        let (radius, border) = (self.s(self.theme.list.radius), self.s(1).max(1));
        let (banner_radius, stripe, gap) = (self.s(10), self.s(4), self.s(14));
        let title = "Catnip";
        let version = catnip_core::VERSION;
        let banner = present::banner(menu);
        let below = self.backdrop();
        let canvas = self.comp.base();
        // Header: the logo, then the name and version on one baseline.
        let mut x = layout.header.x;
        if let Some(logo) = &self.logo {
            let y = layout.header.y + (layout.header.h - logo.height() as i32) / 2;
            canvas.draw_image(logo, x, y, 255);
            x += logo.width() as i32 + gap;
        }
        let m = self.fonts.metrics(faces.title);
        let baseline = layout.header.y + (layout.header.h + m.ascent - m.descent) / 2;
        x += self.fonts.draw(canvas, faces.title, x, baseline, title, pal.strong) + gap * 2 / 3;
        self.fonts.draw(canvas, faces.small, x, baseline, version, pal.muted);
        // The banner.
        if let (Some(rect), Some((severity, text))) = (layout.banner, banner) {
            let color = if severity == Severity::Error { pal.error } else { pal.warning };
            canvas.fill_rounded_over(rect, banner_radius, pal.surface, &below);
            canvas.fill_rounded(Rect::new(rect.x, rect.y, stripe * 2, rect.h), stripe.min(banner_radius), color);
            canvas.fill(Rect::new(rect.x + stripe, rect.y, stripe, rect.h), pal.surface);
            let pad = gap;
            let text = self.fonts.ellipsize(faces.body, &text, rect.w - 2 * pad - stripe);
            let m = self.fonts.metrics(faces.body);
            self.fonts.draw(
                canvas,
                faces.body,
                rect.x + stripe + pad,
                rect.y + (rect.h + m.ascent - m.descent) / 2,
                &text,
                color,
            );
        }
        // The list's panel.
        canvas.fill_rounded_over(layout.panel, radius, pal.surface, &below);
        canvas.stroke_rounded(layout.panel, radius, border, pal.border);
    }

    /// Scrolls the list so the selection shows.
    fn scroll(&mut self, menu: &Menu, rows: &[Option<usize>]) {
        let row = rows.iter().position(|&r| r == Some(menu.selected())).unwrap_or(0);
        self.top = menu::scroll_top(self.top, row, self.layout.visible, rows.len());
    }

    fn row_rect(&self, slot: usize) -> Rect {
        let item = self.s(self.theme.list.item_height);
        Rect::new(self.layout.rows.x, self.layout.rows.y + slot as i32 * item, self.layout.rows.w, item)
    }

    /// The rectangle of entry `index`, if it is on screen.
    fn entry_rect(&self, rows: &[Option<usize>], index: usize) -> Option<Rect> {
        let row = rows.iter().position(|&r| r == Some(index))?;
        let slot = row.checked_sub(self.top).filter(|&s| s < self.layout.visible)?;
        Some(self.row_rect(slot))
    }

    /// Redraws everything that changes on the menu screen inside `region`.
    fn redraw_menu(&mut self, menu: &Menu, region: Rect) {
        let rows = menu::list_rows(menu.entries());
        let layout = self.layout;
        let (pal, faces, theme_list) = (self.pal, self.faces, self.theme.list);
        let (item_radius, indent, inner, gap) =
            (self.s(theme_list.item_radius), self.s(theme_list.indent), self.s(16), self.s(12));
        let scrollbar = rows.len() > layout.visible;
        let bar_w = if scrollbar { self.s(6).max(2) } else { 0 };
        let slots: Vec<(usize, Rect)> = (0..layout.visible).map(|slot| (slot, self.row_rect(slot))).collect();
        let canvas = self.comp.begin(region);
        let fonts = &mut self.fonts;

        if menu.entries().is_empty() {
            let text = fonts.ellipsize(faces.body, &present::no_entries(menu), layout.rows.w - 2 * inner);
            draw_centred_v(canvas, fonts, faces.body, layout.rows.x + inner, layout.rows, &text, pal.warning);
        }
        for (slot, rect) in slots {
            if !rect.overlaps(&region) {
                continue;
            }
            let Some(&row) = rows.get(self.top + slot) else { continue };
            let Some(index) = row else {
                // Between the operating systems and the tools.
                let y = rect.y + rect.h / 2;
                canvas.fill(
                    Rect::new(rect.x + inner, y, rect.w - 2 * inner - bar_w, (self.scale as i32 / 1000).max(1)),
                    pal.border,
                );
                continue;
            };
            let entry = &menu.entries()[index];
            let selected = index == menu.selected();
            let text_rect = Rect::new(rect.x, rect.y, rect.w - bar_w - if scrollbar { gap / 2 } else { 0 }, rect.h);
            if selected {
                canvas.fill_rounded(text_rect, item_radius, pal.accent);
            }
            let (face, color, dim) = if selected {
                (faces.bold, pal.on_accent, pal.on_accent.with_opacity(70))
            } else {
                (faces.body, pal.text, pal.muted)
            };
            let mut x = text_rect.x + inner + if entry.parent.is_some() { indent } else { 0 };
            let right = text_rect.right() - inner;
            let m = fonts.metrics(face);
            let baseline = rect.y + (rect.h + m.ascent - m.descent) / 2;
            let title = fonts.ellipsize(face, &entry.title, right - x);
            x += fonts.draw(canvas, face, x, baseline, &title, color) + gap;
            if let Some(subtitle) = &entry.subtitle
                && right - x > gap * 2
            {
                let text = fonts.ellipsize(faces.small, subtitle, right - x);
                x += fonts.draw(canvas, faces.small, x, baseline, &text, dim) + gap;
            }
            if entry.is_bad() && right - x > gap * 2 {
                let text = fonts.ellipsize(faces.small, "no tries left", right - x);
                fonts.draw(canvas, faces.small, x, baseline, &text, if selected { pal.on_accent } else { pal.warning });
            }
        }
        if scrollbar {
            let track = Rect::new(layout.rows.right() - bar_w, layout.rows.y, bar_w, layout.rows.h);
            if track.overlaps(&region) {
                let total = rows.len();
                let thumb_h = (track.h * layout.visible as i32 / total as i32).max(bar_w * 4).min(track.h);
                let travel = track.h - thumb_h;
                let y = track.y + travel * self.top as i32 / (total - layout.visible).max(1) as i32;
                canvas.fill_rounded(track, bar_w / 2, pal.border.with_opacity(60));
                canvas.fill_rounded(Rect::new(track.x, y, bar_w, thumb_h), bar_w / 2, pal.muted);
            }
        }
        if layout.details.overlaps(&region) {
            let text = menu.selected_entry().map(present::describe).unwrap_or_default();
            let text = fonts.ellipsize(faces.mono, &text, layout.details.w - inner);
            draw_centred_v(canvas, fonts, faces.mono, layout.details.x + inner / 2, layout.details, &text, pal.muted);
        }
        if layout.countdown.overlaps(&region)
            && let Some(text) = present::countdown(menu)
        {
            let text = fonts.ellipsize(faces.body, &text, layout.countdown.w);
            let w = fonts.measure(faces.body, &text);
            let x = layout.countdown.x + (layout.countdown.w - w) / 2;
            draw_centred_v(canvas, fonts, faces.body, x, layout.countdown, &text, pal.accent);
        }
        if layout.hints.overlaps(&region) {
            let text = fonts.ellipsize(faces.small, &present::hints(menu), layout.hints.w);
            let w = fonts.measure(faces.small, &text);
            let x = layout.hints.x + (layout.hints.w - w) / 2;
            draw_centred_v(canvas, fonts, faces.small, x, layout.hints, &text, pal.muted);
        }
    }

    /// A full-screen panel holding a grid of mono cells.
    fn panel_base(&mut self, screen: Screen) {
        let full = self.comp.bounds();
        let m = self.margin();
        let panel = Rect::new(m, m, full.w - 2 * m, full.h - 2 * m);
        let pad = self.s(22);
        let area = panel.inset(pad);
        let metrics = self.fonts.metrics(self.faces.mono);
        let advance = self.fonts.advance(self.faces.mono, '0').max(64);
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
        self.background();
        self.base = Some(screen);
        let (pal, radius, border) = (self.pal, self.s(self.theme.list.radius), self.s(1).max(1));
        let below = self.backdrop();
        let canvas = self.comp.base();
        canvas.fill_rounded_over(panel, radius, pal.surface, &below);
        canvas.stroke_rounded(panel, radius, border, pal.border);
    }

    /// Draws the editor rows that changed since the last time. `fresh`: the
    /// whole screen was just restored, rows included.
    fn draw_editor(&mut self, menu: &mut Menu, fresh: bool) {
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
            draw_grid_row(canvas, &mut self.fonts, &self.faces, &self.pal, &grid, y, &row);
            self.drawn[y] = Some(row);
        }
    }

    /// The error dialog: a card in the middle of the screen.
    fn error_base(&mut self, report: &ErrorReport) {
        self.background();
        self.base = Some(Screen::Error);
        let full = self.comp.bounds();
        let m = self.margin();
        let (pal, faces) = (self.pal, self.faces);
        let w = self.s(820).min(full.w - 2 * m);
        let pad = self.s(28);
        let (gap, stripe, radius, border) = (self.s(14), self.s(4), self.s(self.theme.list.radius), self.s(1).max(1));
        let title_h = self.line(faces.title).height();
        let body_h = self.line(faces.body).height();
        let small_h = self.line(faces.small).height();
        let mut lines = Vec::new();
        for line in &report.lines {
            lines.extend(self.fonts.wrap(faces.body, line, w - 2 * pad));
        }
        let room = ((full.h - 2 * m - 2 * pad - title_h - small_h - 2 * gap) / body_h.max(1)).max(0) as usize;
        lines.truncate(room);
        let h = 2 * pad + title_h + gap + lines.len() as i32 * body_h + gap + small_h;
        let card = Rect::new((full.w - w) / 2, (full.h - h) / 2, w, h);
        let title = self.fonts.ellipsize(faces.title, &report.title, w - 2 * pad);
        let below = self.backdrop();
        let canvas = self.comp.base();
        canvas.fill_rounded_over(card, radius, pal.surface, &below);
        canvas.stroke_rounded(card, radius, border, pal.error.with_opacity(70));
        canvas.fill(Rect::new(card.x + radius, card.y + border, card.w - 2 * radius, stripe), pal.error);
        let mut y = card.y + pad;
        let m = self.fonts.metrics(faces.title);
        self.fonts.draw(canvas, faces.title, card.x + pad, y + m.ascent, &title, pal.error);
        y += title_h + gap;
        let m = self.fonts.metrics(faces.body);
        for line in &lines {
            self.fonts.draw(canvas, faces.body, card.x + pad, y + m.ascent, line, pal.text);
            y += body_h;
        }
        y += gap;
        let m = self.fonts.metrics(faces.small);
        self.fonts.draw(canvas, faces.small, card.x + pad, y + m.ascent, present::ERROR_DISMISS, pal.muted);
    }
}

/// Draws `text` with its line centred vertically in `rect`, from `x`.
fn draw_centred_v(canvas: &mut Canvas, fonts: &mut Fonts, face: Face, x: i32, rect: Rect, text: &str, color: Color) {
    let m = fonts.metrics(face);
    fonts.draw(canvas, face, x, rect.y + (rect.h + m.ascent - m.descent) / 2, text, color);
}

/// The palette colour of a tone.
fn tone_color(pal: &Palette, tone: Tone) -> Color {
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
fn draw_grid_row(
    canvas: &mut Canvas,
    fonts: &mut Fonts,
    faces: &Faces,
    pal: &Palette,
    grid: &Grid,
    y: usize,
    row: &Row,
) {
    let rect = grid.row_rect(y);
    let baseline = rect.y + grid.ascent + (grid.line - fonts.metrics(faces.mono).height()) / 2;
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
                fonts.draw(canvas, faces.mono, grid.cell_x(col + i), baseline, c.encode_utf8(&mut buf), color);
            }
        }
        col += len;
    }
}

#[cfg(test)]
mod tests;
