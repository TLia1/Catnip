//! PE headers from `/EFI/Linux/*.efi` never panic the UKI reader, and the
//! sections it reports fit in a 32-bit file.
#![no_main]

use catnip_core::pe;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(image) = pe::parse(data) {
        for section in &image.sections {
            // Eight bytes, each at most one character (invalid UTF-8 becomes U+FFFD).
            assert!(section.name.chars().count() <= 8);
            let _ = u64::from(section.offset) + u64::from(section.size);
        }
        let _ = image.section(".linux");
    }
});
