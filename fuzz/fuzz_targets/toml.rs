//! The TOML parser never panics, and an error points inside the text.
#![no_main]

use catnip_core::toml;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    if let Err(failure) = toml::parse(&text) {
        let pos = failure.error.pos;
        let lines = text.split('\n').count();
        assert!(pos.line >= 1 && pos.col >= 1, "position {pos} for {text:?}");
        assert!(pos.line as usize <= lines, "line {} of {lines} for {text:?}", pos.line);
    }
});
