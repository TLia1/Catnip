//! os-release text from a UKI's `.osrel` never panics the parser.
#![no_main]

use catnip_core::osrel::OsRelease;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let osrel = OsRelease::parse(&text);
    if let Some(title) = osrel.title() {
        assert!(!title.is_empty());
    }
    let _ = (osrel.get("ID"), osrel.get("VERSION_ID"));
});
