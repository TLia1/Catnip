//! EFI variables the OS can write never make Catnip panic: the saved
//! command lines (`CatnipOverrides`), and the Boot Loader Interface's
//! strings, lists and timeouts.
#![no_main]

use catnip_core::bli::{self, TimeoutVar};
use catnip_core::overrides::{MAX_BYTES, Overrides};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let overrides = Overrides::parse(data);
    // What parses writes back the same, and parses to the same again.
    let bytes = overrides.to_bytes();
    assert_eq!(Overrides::parse(&bytes), overrides);
    let mut more = overrides.clone();
    if more.set("fuzz", &String::from_utf8_lossy(data)).is_ok() {
        assert!(more.to_bytes().len() <= MAX_BYTES);
    }

    let _ = bli::decode_list(data);
    if let Some(text) = bli::decode_str(data) {
        let _ = TimeoutVar::parse(&text);
        assert_eq!(bli::decode_str(&bli::encode_str(&text)).as_deref(), Some(text.as_str()));
    }
});
