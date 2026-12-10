//! Fonts never make Catnip panic, parsed as TrueType or as PSF, measured,
//! cut, wrapped and drawn: theme fonts are files on the ESP.
#![no_main]

use catnip_ui::font::{Face, Font, Fonts};
use catnip_ui::{Canvas, Color};
use libfuzzer_sys::fuzz_target;

const TEXT: &str = "Catnip \u{2026} \u{e9}\u{2713} AV To\u{fffd}";

fuzz_target!(|data: &[u8]| {
    for font in [Font::truetype(data), Font::bitmap(data)].into_iter().flatten() {
        let mut fonts = Fonts::new();
        let id = fonts.add(font);
        let Some(mut canvas) = Canvas::new(64, 32) else { return };
        for px in [1, 13, 40] {
            let face = Face { font: id, px };
            let _ = fonts.metrics(face);
            let width = fonts.measure(face, TEXT);
            let drawn = fonts.draw(&mut canvas, face, -3, 20, TEXT, Color::WHITE);
            assert_eq!(width, drawn);
            let _ = fonts.ellipsize(face, TEXT, 30);
            let _ = fonts.wrap(face, TEXT, 30);
        }
    }
});
