//! BLS entry files and their file names never make discovery panic.
#![no_main]

use catnip_core::bls;
use catnip_core::entry::{EfiPath, VolumeRef};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    // The first line doubles as a file name, counter suffix and all.
    let name = format!("{}.conf", text.lines().next().unwrap_or_default());
    let (entry, _) = bls::parse(&text, "fuzz.conf");
    // Discovery passes on only names with a stem before `.conf`.
    let Some(stem) = bls::strip_suffix_ignore_case(&name, ".conf") else { return };
    let (id, tries) = bls::split_counter(stem);
    if let Ok(candidate) = bls::to_candidate(&name, entry, VolumeRef::Esp, &EfiPath::from_bls(bls::DIR)) {
        // The id is the file name without `.conf` and the boot counter.
        assert_eq!(candidate.entry.id.as_str(), id);
        assert_eq!(candidate.entry.tries, tries);
    }
});
