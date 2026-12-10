//! Golden images (DESIGN.md, Previewing): each bundled theme drawn over
//! the built-in fixtures at the three preset sizes, compared with the
//! frames stored in `tests/golden/`. A few pixels may differ a little
//! (glyph edges, from one platform's floating point to another's);
//! anything more fails, and the frame drawn is written next to the
//! stored one as `*.actual.png` to look at.
//!
//! After a change that is meant to show, bless the new frames:
//!
//! ```text
//! CATNIP_BLESS=1 cargo test -p catnip-preview --test golden
//! ```

use std::path::PathBuf;

use catnip_core::config::Scale;
use catnip_core::key::Key;
use catnip_preview::{
    DirFiles, Fixtures, Nowhere, PRESETS, Preview, Request, compare, decode_png, encode_png, fixtures, rgb,
};

/// The bundled themes, as the binary has them.
const THEMES: [&str; 2] = ["default-list", "default-grid"];
/// How far a channel may be off before the pixel counts as different.
const TOLERANCE: u8 = 24;
/// How many pixels may differ, per million.
const PER_MILLION: usize = 500;

fn golden(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/golden").join(name)
}

/// Compares a frame with its stored image, or stores it when blessing;
/// a difference is pushed to `failures`.
fn check(name: &str, frame: &catnip_ui::Canvas, bless: bool, failures: &mut Vec<String>) {
    let (w, h) = (frame.width(), frame.height());
    let path = golden(&format!("{name}.png"));
    let png = encode_png(frame).unwrap();
    if bless {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &png).unwrap();
        eprintln!("blessed {} ({} KiB)", path.display(), png.len() / 1024);
        return;
    }
    let stored =
        std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}; bless the golden images first", path.display()));
    let (sw, sh, stored) = decode_png(&stored).unwrap();
    let actual = golden(&format!("{name}.actual.png"));
    if (sw, sh) != (w, h) {
        failures.push(format!("{name}: the stored image is {sw}x{sh}"));
        return;
    }
    let (over, worst) = compare(&rgb(frame), &stored, TOLERANCE);
    let allowed = (w * h) as usize * PER_MILLION / 1_000_000;
    if over > allowed {
        std::fs::write(&actual, &png).unwrap();
        failures.push(format!(
            "{name}: {over} pixels differ by more than {TOLERANCE} (at most {allowed} may), up to {worst}; see {}",
            actual.display()
        ));
    } else {
        let _ = std::fs::remove_file(&actual);
    }
}

#[test]
fn bundled_themes_match_their_golden_images() {
    let bless = std::env::var_os("CATNIP_BLESS").is_some();
    let fixtures = Fixtures::parse(fixtures::DEFAULT).unwrap();
    let mut failures = Vec::new();
    for theme in THEMES {
        for (w, h) in PRESETS {
            let request = Request { theme: Some(theme), overrides: None, size: (w, h), scale: Scale::Auto };
            let mut preview = Preview::open(&request, &fixtures, &DirFiles::default()).unwrap();
            assert!(preview.problems.is_empty(), "{theme}: {:?}", preview.problems);
            assert!(!preview.fallback);
            check(&format!("{theme}-{w}x{h}"), preview.frame(), bless, &mut failures);
            // The snapshot list of the default entry, its pre/post pair
            // chosen, once per theme.
            if (w, h) == (1920, 1080) {
                for key in [Key::Char('s'), Key::Right] {
                    let update = preview.menu.on_key(key);
                    preview.gui.draw(&mut preview.menu, update.redraw, &mut Nowhere);
                }
                check(&format!("{theme}-snapshots-{w}x{h}"), preview.frame(), bless, &mut failures);
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
