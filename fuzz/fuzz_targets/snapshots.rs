//! The snapshot manifest (`snapshots.toml`): reading it never panics, what
//! `write` makes reads back as the same manifest, every snapshot has a row
//! in the list, and the options a snapshot boots with name its subvolume.
#![no_main]

use catnip_core::{cmdline, snapshot};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    if let Ok(parsed) = snapshot::parse(&text, "snapshots.toml") {
        let written = snapshot::write(&parsed.manifest);
        let again = snapshot::parse(&written, "snapshots.toml").expect("a written manifest parses");
        assert_eq!(again.manifest, parsed.manifest, "the manifest changed through write:\n{written}");
        let rows = snapshot::rows(&parsed.manifest.snapshots);
        for i in 0..parsed.manifest.snapshots.len() {
            assert!(rows.iter().any(|r| r.first == i || r.second == Some(i)), "snapshot {i} has no row");
        }
    }

    // The first line as a parent entry's command line. An unbalanced quote
    // runs to the end of the line, for the kernel too: nothing to check.
    let line = text.lines().next().unwrap_or_default();
    if line.matches('"').count() % 2 == 0 {
        for subvol in ["/@snapshots/142/snapshot", "@"] {
            let options = snapshot::options(line, subvol, true);
            assert_eq!(snapshot::subvol(&options).as_deref(), Some(subvol), "{line:?} became {options:?}");
            assert_eq!(overlay_params(&options), [snapshot::OVERLAY_PARAM], "{options:?}");
            assert_eq!(snapshot::options(&options, subvol, true), options, "not stable: {options:?}");
        }
    }
});

/// The `catnip.overlay` parameters of `options`, as the initramfs hooks
/// read them: by parameter, so text inside another one's quotes is not one.
fn overlay_params(options: &str) -> Vec<String> {
    let chars: Vec<char> = options.chars().collect();
    cmdline::tokens(&chars)
        .into_iter()
        .filter(|t| cmdline::key(&chars[t.clone()]) == "catnip.overlay")
        .map(|t| chars[t].iter().collect())
        .collect()
}
