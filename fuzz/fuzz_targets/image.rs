//! Images (PNG, QOI, BMP) never make Catnip panic, decoded or fitted to a
//! screen: theme backgrounds and icons are files on the ESP.
#![no_main]

use catnip_ui::image::{self, Fit};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(image) = image::decode(data) else { return };
    assert_eq!(image.pixels().len(), image.width() as usize * image.height() as usize);
    // Small targets: fitting must not panic at any ratio, and must give
    // what it was asked for.
    for (fit, w, h) in [(Fit::Cover, 7, 5), (Fit::Contain, 3, 11), (Fit::Tile, 9, 9), (Fit::Center, 1, 1)] {
        if let Ok(fitted) = image.fit(w, h, fit) {
            assert_eq!((fitted.width(), fitted.height()), (w, h));
        }
    }
});
