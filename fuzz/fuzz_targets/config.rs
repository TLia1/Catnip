//! `catnip.toml` loading never panics; safe mode always says why.
#![no_main]

use catnip_core::config;
use catnip_core::diag::Severity;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let loaded = config::load(&text);
    if loaded.safe_mode {
        assert!(loaded.problems.iter().any(|p| p.severity == Severity::Error), "safe mode without an error");
        assert!(loaded.config.entries.is_empty(), "safe mode kept manual entries");
    }
    for problem in &loaded.problems {
        if let Some(pos) = problem.pos {
            assert!(pos.line >= 1 && pos.col >= 1, "position {pos}");
        }
    }
});
