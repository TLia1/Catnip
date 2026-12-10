//! Globs match like their definition: `*` everything, a pattern without
//! wildcards only itself.
#![no_main]

use catnip_core::glob;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let (pattern, id) = text.split_once('\0').unwrap_or((&text, ""));
    let matched = glob::matches(pattern, id);
    assert!(glob::matches("*", id));
    // Every character of a pattern matches itself, wildcards included.
    assert!(glob::matches(id, id));
    if !glob::is_pattern(pattern) {
        assert_eq!(matched, pattern == id, "{pattern:?} vs {id:?}");
    }
});
