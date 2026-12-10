//! The in-memory log: a bounded ring of lines where the newest lines win.
//!
//! Every log line lands here with a timestamp and a level, whatever else
//! happens to it (serial, a file). The UI shows it on `l` / F12.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use core::fmt;

pub use log::Level;

/// Default capacity of the boot log, in bytes of text (DESIGN.md, Logging).
pub const DEFAULT_CAPACITY: usize = 64 * 1024;

/// Bookkeeping cost charged per line on top of its text, so that a flood of
/// empty lines cannot grow the ring without bound.
const LINE_OVERHEAD: usize = 16;

/// One log line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogLine {
    /// Microseconds since Catnip started.
    pub time_us: u64,
    pub level: Level,
    pub text: Box<str>,
}

impl LogLine {
    fn cost(&self) -> usize {
        self.text.len() + LINE_OVERHEAD
    }
}

/// Formats as `[    1.234567] INFO  text`, the form used on serial and on screen.
impl fmt::Display for LogLine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let secs = self.time_us / 1_000_000;
        let micros = self.time_us % 1_000_000;
        write!(f, "[{secs:5}.{micros:06}] {:<5} {}", self.level, self.text)
    }
}

/// A bounded log. When full, the oldest lines are dropped first.
#[derive(Debug)]
pub struct LogRing {
    lines: VecDeque<LogLine>,
    used: usize,
    capacity: usize,
    dropped: u64,
}

impl LogRing {
    /// An empty ring holding about `capacity` bytes of text.
    #[must_use]
    pub const fn new(capacity: usize) -> Self {
        Self { lines: VecDeque::new(), used: 0, capacity, dropped: 0 }
    }

    /// Appends a line, dropping the oldest lines until it fits. A line longer
    /// than the whole ring is cut to fit, on a character boundary.
    pub fn push(&mut self, time_us: u64, level: Level, text: &str) {
        let max_text = self.capacity.saturating_sub(LINE_OVERHEAD);
        let text = truncate_to_char_boundary(text, max_text);
        let line = LogLine { time_us, level, text: text.into() };
        let cost = line.cost();
        if cost > self.capacity {
            // Capacity smaller than one line's overhead: keep nothing.
            self.dropped += 1;
            return;
        }
        while self.used + cost > self.capacity {
            match self.lines.pop_front() {
                Some(old) => {
                    self.used -= old.cost();
                    self.dropped += 1;
                }
                None => break,
            }
        }
        self.used += cost;
        self.lines.push_back(line);
    }

    /// Lines currently held, oldest first.
    pub fn lines(&self) -> impl DoubleEndedIterator<Item = &LogLine> + ExactSizeIterator {
        self.lines.iter()
    }

    /// Number of lines currently held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    /// Number of lines dropped to make room since the ring was created.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

impl Default for LogRing {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

fn truncate_to_char_boundary(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::ToString;
    use alloc::vec::Vec;

    fn texts(ring: &LogRing) -> Vec<&str> {
        ring.lines().map(|l| &*l.text).collect()
    }

    #[test]
    fn keeps_lines_in_order() {
        let mut ring = LogRing::new(1024);
        ring.push(1, Level::Info, "one");
        ring.push(2, Level::Warn, "two");
        assert_eq!(texts(&ring), ["one", "two"]);
        assert_eq!(ring.dropped(), 0);
    }

    #[test]
    fn drops_oldest_when_full() {
        // Each 4-byte line costs 4 + 16 = 20 bytes; 50 bytes hold two of them.
        let mut ring = LogRing::new(50);
        ring.push(0, Level::Info, "aaaa");
        ring.push(0, Level::Info, "bbbb");
        ring.push(0, Level::Info, "cccc");
        assert_eq!(texts(&ring), ["bbbb", "cccc"]);
        assert_eq!(ring.dropped(), 1);
    }

    #[test]
    fn never_exceeds_capacity() {
        let mut ring = LogRing::new(300);
        for i in 0..1000 {
            ring.push(i, Level::Debug, &"x".repeat((i % 37) as usize));
            assert!(ring.used <= ring.capacity);
        }
        assert_eq!(ring.len() as u64 + ring.dropped(), 1000);
    }

    #[test]
    fn truncates_a_line_longer_than_the_ring_on_a_char_boundary() {
        let mut ring = LogRing::new(LINE_OVERHEAD + 5);
        ring.push(0, Level::Error, "ééé"); // 6 bytes; 5 would split the last é
        assert_eq!(texts(&ring), ["éé"]);
    }

    #[test]
    fn tiny_ring_keeps_nothing() {
        let mut ring = LogRing::new(3);
        ring.push(0, Level::Info, "hi");
        assert!(ring.is_empty());
        assert_eq!(ring.dropped(), 1);
    }

    #[test]
    fn formats_timestamp_and_level() {
        let line = LogLine { time_us: 1_234_567, level: Level::Info, text: "hello".into() };
        assert_eq!(line.to_string(), "[    1.234567] INFO  hello");
    }
}
