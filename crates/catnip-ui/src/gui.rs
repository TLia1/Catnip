//! The graphical UI: the menu model drawn in a theme (DESIGN.md, Theme
//! engine and Rendering stack).
//!
//! The menu screen is the theme's widgets, placed by anchor and offset.
//! The background and the widgets that never change (images, panels,
//! fixed labels) are drawn once into the base layer; menus, the countdown
//! and templated text are live: drawn over it, and redrawn from it where
//! they change. A moved selection redraws two items, or the menu if it
//! scrolled; a widget whose text changed redraws its rectangle.
//!
//! ```text
//!   [logo] Catnip 0.2.0                                 image, label, label
//!   ! catnip.toml:12:9: unknown key `timout` (P: …)     message
//!          ╭──────────────────────────────────────╮
//!          │ ▌Arch Linux           6.12.10-arch1 ▐ │    menu (list or grid)
//!          │   Windows Boot Manager                │
//!          ╰──────────────────────────────────────╯
//!          \vmlinuz-linux root=PARTUUID=… rw            details
//!               Booting Arch Linux in 5 s. …             countdown
//!           Up/Down select   Enter boot   E edit         hints
//! ```
//!
//! The editor, the log, the problem list, the error dialog and the
//! password prompt are drawn over the theme's background in its palette
//! ([`panels`]); the snapshot
//! list is a card over the menu screen, styled by the theme's `snapshots`
//! widget.

mod look;
mod paint;
mod panels;
mod place;

pub(crate) use look::colour_of;

use alloc::string::String;
use alloc::vec::Vec;

use catnip_core::config;
use catnip_core::diag::Problem;
use catnip_core::entry::Entry;
use catnip_core::menu::{Menu, Redraw, View};
use catnip_core::present::{EditorLayout, Row, SnapshotLayout};
use log::info;

use crate::canvas::Canvas;
use crate::color::Color;
use crate::compositor::{Compositor, Display};
use crate::files::Files;
use crate::geom::Rect;
use crate::theme::{self, Theme};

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

/// What templates say about the machine: `{firmware.vendor}`, `{secureboot}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    pub firmware_vendor: String,
    /// `enabled`, `disabled` or `unsupported`.
    pub secure_boot: String,
}

/// The firmware clock, for `{time}` and `{date}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Time {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
}

/// Which screen the base canvas holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Menu,
    Editor,
    Log,
    Problems,
    Error,
    Snapshots,
    Password,
}

fn screen_of(view: &View) -> Screen {
    match view {
        View::Menu => Screen::Menu,
        View::Editor => Screen::Editor,
        View::Log => Screen::Log,
        View::Problems => Screen::Problems,
        View::Error(_) => Screen::Error,
        View::Snapshots => Screen::Snapshots,
        View::Password => Screen::Password,
    }
}

/// The graphical UI for one screen size and theme.
#[derive(Debug)]
pub struct Gui {
    comp: Compositor,
    scene: look::Scene,
    base: Option<Screen>,
    grid: panels::Grid,
    /// The password card's live parts.
    password: panels::PasswordCard,
    editor: EditorLayout,
    snapshots: SnapshotLayout,
    /// The editor or snapshot rows on screen, to redraw only changed ones.
    drawn: Vec<Option<Row>>,
    /// Where the log viewer's lines come from.
    log: fn() -> Vec<(log::Level, String)>,
    /// What went wrong loading the theme's files.
    problems: Vec<Problem>,
}

impl Gui {
    /// The UI for a `width` x `height` screen in `theme`, reading the
    /// fonts, images and icons it names from `files`. A font that fails is
    /// replaced by the bitmap font and an image that fails is left out;
    /// [`Self::take_problems`] says which.
    pub fn new(
        width: u32,
        height: u32,
        theme: &Theme,
        scale: config::Scale,
        files: &dyn Files,
        entries: &[Entry],
    ) -> Result<Self, GuiError> {
        if width < 320 || height < 240 {
            return Err(GuiError::TooSmall);
        }
        let comp = Compositor::new(width, height).ok_or(GuiError::OutOfMemory)?;
        let scale = theme::scale_permille(scale, height);
        let mut problems = Vec::new();
        let scene = look::Scene::new(theme, comp.bounds(), scale, files, entries, &mut problems)?;
        info!(
            "graphics: {width}x{height}, scale {}.{:02}, theme {} ({} widgets)",
            scale / 1000,
            scale % 1000 / 10,
            theme.id,
            scene.widgets.len()
        );
        Ok(Self {
            comp,
            scene,
            base: None,
            grid: panels::Grid::default(),
            password: panels::PasswordCard::default(),
            editor: EditorLayout::new(),
            snapshots: SnapshotLayout::new(),
            drawn: Vec::new(),
            log: Vec::new,
            problems,
        })
    }

    /// The problems with the theme's files found so far, for the menu's
    /// problem list; each is given once.
    pub fn take_problems(&mut self) -> Vec<Problem> {
        core::mem::take(&mut self.problems)
    }

    /// Where the log viewer reads the log from (the firmware layer's ring).
    pub fn set_log(&mut self, lines: fn() -> Vec<(log::Level, String)>) {
        self.log = lines;
    }

    /// The firmware vendor and Secure Boot state, for templates.
    pub fn set_env(&mut self, env: Env) {
        self.scene.env = env;
        self.scene.placed = false;
    }

    /// Where `{time}` and `{date}` come from. Called on every frame, so it
    /// should be cheap.
    pub fn set_clock(&mut self, now: fn() -> Option<Time>) {
        self.scene.clock = Some(now);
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

    /// Where each widget of the menu screen is, by its type, once drawn:
    /// for tests and `catnip-preview`.
    #[must_use]
    pub fn widgets(&self) -> Vec<(&'static str, Rect)> {
        use look::Kind;
        self.scene
            .widgets
            .iter()
            .map(|w| {
                let name = match w.kind {
                    Kind::Menu(_) => "menu",
                    Kind::Text { .. } => "text",
                    Kind::Countdown { .. } => "countdown",
                    Kind::Message { .. } => "message",
                    Kind::Image { .. } => "image",
                    Kind::Rect { .. } => "rect",
                };
                (name, w.rect)
            })
            .collect()
    }

    /// Redraws what `redraw` names, and whatever else changed since (the
    /// countdown bar, the clock), and copies it to `display`.
    pub fn draw(&mut self, menu: &mut Menu, redraw: Redraw, display: &mut dyn Display) {
        let screen = screen_of(menu.view());
        if redraw.all || self.base != Some(screen) {
            self.draw_all(menu);
        } else {
            match screen {
                Screen::Editor if redraw.editor => self.draw_editor(menu, false),
                Screen::Snapshots if redraw.snapshots => self.draw_snapshot_rows(menu, false),
                Screen::Password if redraw.password => self.draw_password(menu, false),
                Screen::Menu => self.update_menu(menu, redraw),
                _ => {}
            }
        }
        self.comp.present(display);
    }

    /// Paints the screen black, before handing it to an operating system.
    /// Something else will draw on the screen: the next frame is drawn
    /// whole, as the first was.
    pub fn forget(&mut self) {
        self.base = None;
    }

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
                self.place(menu);
                self.base = Some(Screen::Menu);
                self.scene.paint_base(self.comp.base(), menu);
                let canvas = self.comp.begin(full);
                self.scene.paint_live(canvas, menu, full);
                for i in 0..self.scene.widgets.len() {
                    if self.scene.widgets[i].live {
                        self.scene.widgets[i].memo = self.scene.memo(i, menu);
                    }
                }
            }
            Screen::Editor => {
                self.panel_base(screen);
                self.editor.reset();
                self.drawn.clear();
                self.comp.begin(full);
                self.draw_editor(menu, true);
            }
            Screen::Log | Screen::Problems => self.draw_list(menu, screen),
            Screen::Error => self.draw_error(menu),
            Screen::Password => self.draw_password(menu, true),
            Screen::Snapshots => {
                self.snapshots.reset();
                self.drawn.clear();
                self.snapshot_base(menu);
                self.comp.begin(full);
                self.draw_snapshot_rows(menu, true);
            }
        }
    }

    /// Places the menu screen's widgets if the menu changed, and scrolls
    /// the menus to the selection.
    fn place(&mut self, menu: &mut Menu) {
        if !self.scene.placed {
            self.scene.place(menu);
            menu.set_neighbours(self.scene.neighbours(menu.entries().len()));
            // Again, now the hints know how the arrows move.
            self.scene.place(menu);
        }
        self.scene.scroll(menu);
    }

    /// Redraws the parts of the menu screen that changed.
    fn update_menu(&mut self, menu: &Menu, redraw: Redraw) {
        let mut regions: Vec<Rect> = Vec::new();
        if let Some((old, new)) = redraw.selection {
            let scrolled = self.scene.scroll(menu);
            for m in &self.scene.menus {
                if scrolled.contains(&m.scrolling_area()) {
                    continue;
                }
                for index in [old, new] {
                    if let Some(slot) = m.slot_of(index) {
                        regions.push(m.item_rect(slot).intersect(&m.view));
                    }
                }
            }
            regions.extend(scrolled);
        }
        for i in 0..self.scene.widgets.len() {
            if !self.scene.widgets[i].live || matches!(self.scene.widgets[i].kind, look::Kind::Menu(_)) {
                continue;
            }
            let memo = self.scene.memo(i, menu);
            let w = &mut self.scene.widgets[i];
            if memo != w.memo {
                w.memo = memo;
                regions.push(w.rect);
            }
        }
        for region in regions {
            if region.is_empty() {
                continue;
            }
            let canvas = self.comp.begin(region);
            self.scene.paint_live(canvas, menu, region);
        }
    }
}

#[cfg(test)]
mod tests;
