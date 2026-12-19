//! The handoff frame on the screen and `CatnipHandoff` in NVRAM's
//! volatile half, just before `StartImage` (DESIGN.md, Handoff).
//!
//! [`Handoff::prepare`] decides and paints the frame while there is time,
//! after an entry is chosen; [`Handoff::show`] only copies it to the screen
//! and writes the variable, so that nothing is decided between the last
//! frame and the kernel. Without a GOP the text console is cleared, as it
//! always was, and the variable is deleted: there is no frame to describe.

use alloc::format;

use catnip_core::config::{Config, Resolution};
use catnip_core::handoff::{self, Frame, Source};
use catnip_ui::handoff::{self as frame, Inputs, Picture};
use catnip_ui::{Canvas, Display};
use log::{info, warn};
use uefi::Handle;
use uefi::proto::console::text::Color;

use crate::gop::Gop;
use crate::vars::{self, Ns};
use crate::{clock, logger, screen};

/// The frame, painted, and the screen it goes to.
pub struct Handoff {
    shown: Option<(Gop, Canvas, Frame)>,
}

impl Handoff {
    /// Decides and paints the handoff frame. `menu_open` says whether
    /// Catnip's menu set the display up already: its mode stays.
    pub fn prepare(config: &Config, esp: Option<Handle>, firmware_mode: Option<(u32, u32)>, menu_open: bool) -> Self {
        let start = clock::now_us();
        let display = &config.display;
        let resolution = if menu_open { Resolution::Keep } else { display.resolution };
        let Some(gop) = Gop::open(resolution) else { return Self { shown: None } };
        let screen = gop.size();
        let Some(mut canvas) = Canvas::new(screen.0, screen.1) else {
            warn!("handoff: no memory for a {}x{} frame", screen.0, screen.1);
            return Self { shown: None };
        };
        let files = crate::theme_files::EspFiles(esp);
        let mode = display.handoff;
        let theme = matches!(mode, handoff::Mode::Color | handoff::Mode::Image)
            .then(|| catnip_ui::theme::load(display.theme.as_deref(), config.theme_overrides.as_ref(), &files).theme);
        let bgrt = if mode == handoff::Mode::Firmware { crate::acpi::bgrt() } else { None };
        let default_theme;
        let theme = match &theme {
            Some(theme) => theme,
            None => {
                default_theme = catnip_ui::Theme::default_list();
                &default_theme
            }
        };
        let inputs = Inputs {
            mode,
            theme,
            scale_permille: catnip_ui::theme::scale_permille(display.scale, screen.1),
            files: &files,
            bgrt: bgrt.as_ref().map(|(table, image)| (*table, image.as_slice())),
            firmware_mode,
            screen,
        };
        let decided = frame::decide(&inputs);
        for note in &decided.notes {
            info!("handoff: {note}");
        }
        frame::paint(&mut canvas, &decided.frame, decided.picture.as_ref());
        info!(
            "handoff: {}, painted in {} us",
            describe(mode, &decided.frame, decided.picture.as_ref()),
            clock::now_us() - start
        );
        Self { shown: Some((gop, canvas, decided.frame)) }
    }

    /// Shows the frame and says what it is, or clears the text console.
    pub fn show(&mut self) {
        match self.shown.take() {
            Some((mut gop, canvas, frame)) => {
                gop.blit(&canvas, canvas.bounds());
                vars::set_volatile(Ns::Catnip, handoff::VAR, &frame.to_bytes());
                logger::test_event(&format!("handoff {}", event(&frame)));
            }
            None => {
                screen::with(|out| {
                    let _ = out.set_color(Color::LightGray, Color::Black);
                    let _ = out.clear();
                });
                vars::delete(Ns::Catnip, handoff::VAR);
            }
        }
    }
}

impl core::fmt::Debug for Handoff {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Handoff").field("frame", &self.shown.as_ref().map(|(_, _, frame)| frame)).finish()
    }
}

/// For the log.
fn describe(mode: handoff::Mode, frame: &Frame, picture: Option<&Picture>) -> alloc::string::String {
    let mut text = format!("{} at {}x{}, #{:06x}", mode.name(), frame.mode.0, frame.mode.1, frame.colour);
    if let (Some(placed), Some(picture)) = (&frame.picture, picture) {
        let source = match placed.source {
            Source::FirmwareLogo => "the firmware's logo",
            Source::Theme => "the theme's picture",
        };
        let r = placed.rect;
        text.push_str(&format!(", {source} {}x{} at {}, {}", picture.width, picture.height, r.x, r.y));
    }
    text
}

/// `handoff mode=1280x800 color=#1e1e2e picture=theme rect=540,300,200,200`, for the tests.
fn event(frame: &Frame) -> alloc::string::String {
    let mut text = format!("mode={}x{} color=#{:06x}", frame.mode.0, frame.mode.1, frame.colour);
    match &frame.picture {
        Some(placed) => {
            let source = match placed.source {
                Source::FirmwareLogo => "firmware",
                Source::Theme => "theme",
            };
            let r = placed.rect;
            text.push_str(&format!(" picture={source} rect={},{},{},{}", r.x, r.y, r.width, r.height));
        }
        None => text.push_str(" picture=none"),
    }
    text
}
