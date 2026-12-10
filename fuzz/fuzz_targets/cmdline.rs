//! Command-line checks never panic, and every warning points inside the
//! line it was given.
#![no_main]

use catnip_core::cmdline::{self, Completion, Context};
use catnip_core::guid::Guid;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let line: Vec<char> = text.chars().collect();
    let tokens = cmdline::tokens(&line);
    let mut end = 0;
    for token in &tokens {
        assert!(token.start >= end && token.start < token.end && token.end <= line.len(), "{token:?}");
        end = token.end;
    }
    let partitions = [Guid::parse("ca7c0de0-0000-4000-8000-00000000f00d").unwrap()];
    for cx in [Context::default(), Context { partitions: Some(&partitions) }] {
        let warnings = cmdline::check(&line, &cx);
        let mut first = 0;
        for warning in &warnings {
            assert!(!warning.message.is_empty());
            for span in &warning.spans {
                assert!(span.start <= span.end && span.end <= line.len(), "{span:?} in {} chars", line.len());
            }
            // Sorted by where they start, as the editor lists them.
            let start = warning.spans.first().map_or(0, |span| span.start);
            assert!(start >= first, "{warnings:?}");
            first = start;
        }
    }
    let prefix = tokens.last().map(|t| line[t.clone()].iter().collect::<String>()).unwrap_or_default();
    match cmdline::complete(&prefix) {
        Completion::None => {}
        Completion::Extend(more) => assert!(!more.is_empty()),
        Completion::Ambiguous(names) => {
            assert!(names.len() >= 2);
            assert!(names.iter().all(|n| cmdline::normalize(n).starts_with(&cmdline::normalize(&prefix))));
        }
    }
});
