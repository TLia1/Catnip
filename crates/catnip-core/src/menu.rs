//! The menu state machine (DESIGN.md, Input and the event loop).
//!
//! The firmware loop feeds it keys and timer ticks; it answers with what to
//! redraw and, once the user (or the countdown) decides, which entry to boot.
//! It never draws and never touches the firmware, so all of its behaviour is
//! tested on the host.
//!
//! M1 has three views: the menu, the log viewer and the error dialog shown
//! when a boot fails. The editor, the snapshot list and the other states
//! from the design arrive with their milestones.

use alloc::string::String;
use alloc::vec::Vec;

use crate::entry::Entry;

/// A key press, after the firmware layer has mapped `SimpleTextInput` keys
/// and scan codes onto one set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    Up,
    Down,
    Left,
    Right,
    Home,
    End,
    PageUp,
    PageDown,
    Enter,
    Escape,
    Tab,
    Backspace,
    Delete,
    Char(char),
    /// F1 to F12.
    Function(u8),
    /// A key Catnip has no use for (Insert, Pause, multimedia keys…).
    Other,
}

/// What the error dialog says. The firmware layer fills it in when a boot
/// fails, with the EFI status and the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorReport {
    pub title: String,
    pub lines: Vec<String>,
}

/// What is on screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum View {
    Menu,
    Log,
    Error(ErrorReport),
}

/// The parts of the screen a change made stale.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Redraw {
    /// Everything: the view changed or scrolled.
    pub all: bool,
    /// The selection moved from the first entry index to the second.
    pub selection: Option<(usize, usize)>,
    /// The countdown line.
    pub countdown: bool,
}

/// The answer to a key or a tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Update {
    pub redraw: Redraw,
    /// Boot the entry at this index. If booting fails, report it with
    /// [`Menu::boot_failed`].
    pub boot: Option<usize>,
}

/// The menu: the entries, the selection, the countdown and the open view.
#[derive(Debug)]
pub struct Menu {
    entries: Vec<Entry>,
    selected: usize,
    default: Option<usize>,
    /// Milliseconds left before the default boots; `None` once stopped.
    countdown_ms: Option<u64>,
    view: View,
    log: LogScroll,
}

/// Where the log viewer is, in lines up from the newest one.
#[derive(Debug, Default)]
struct LogScroll {
    offset: usize,
    max: usize,
    page: usize,
}

impl Menu {
    /// A menu with `default` selected. With a default and a timeout, a
    /// countdown runs and boots the default when it reaches zero; a timeout
    /// of zero boots it on the first tick.
    #[must_use]
    pub fn new(entries: Vec<Entry>, default: Option<usize>, timeout_ms: Option<u64>) -> Self {
        let default = default.filter(|&index| index < entries.len());
        Self {
            selected: default.unwrap_or(0),
            countdown_ms: default.and(timeout_ms),
            default,
            entries,
            view: View::Menu,
            log: LogScroll::default(),
        }
    }

    #[must_use]
    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    #[must_use]
    pub fn selected(&self) -> usize {
        self.selected
    }

    #[must_use]
    pub fn selected_entry(&self) -> Option<&Entry> {
        self.entries.get(self.selected)
    }

    #[must_use]
    pub fn default_entry(&self) -> Option<&Entry> {
        self.default.and_then(|index| self.entries.get(index))
    }

    #[must_use]
    pub fn view(&self) -> &View {
        &self.view
    }

    /// Whole seconds left on the countdown, rounded up, or `None` once it
    /// has stopped.
    #[must_use]
    pub fn countdown_secs(&self) -> Option<u64> {
        self.countdown_ms.map(|ms| ms.div_ceil(1000))
    }

    /// Lines the log viewer is scrolled up from the newest line.
    #[must_use]
    pub fn log_offset(&self) -> usize {
        self.log.offset
    }

    /// Tells the log viewer how many lines there are and how many fit on
    /// screen, so that scrolling stops at the oldest line.
    pub fn set_log_geometry(&mut self, lines: usize, page: usize) {
        self.log.page = page.max(1);
        self.log.max = lines.saturating_sub(page);
        self.log.offset = self.log.offset.min(self.log.max);
    }

    /// Advances the countdown by `elapsed_ms` of timer ticks.
    pub fn on_tick(&mut self, elapsed_ms: u64) -> Update {
        let mut update = Update::default();
        let Some(left) = self.countdown_ms else { return update };
        let before = self.countdown_secs();
        let left = left.saturating_sub(elapsed_ms);
        if left == 0 {
            self.countdown_ms = None;
            update.redraw.countdown = true;
            update.boot = self.default;
            if let Some(default) = self.default {
                self.select(default, &mut update);
            }
        } else {
            self.countdown_ms = Some(left);
            update.redraw.countdown = before != self.countdown_secs();
        }
        update
    }

    pub fn on_key(&mut self, key: Key) -> Update {
        let mut update = Update::default();
        // Any key stops the countdown, whichever view it lands in.
        if self.countdown_ms.take().is_some() {
            update.redraw.countdown = true;
        }
        match self.view {
            View::Menu => self.menu_key(key, &mut update),
            View::Log => self.log_key(key, &mut update),
            View::Error(_) => {
                // Any key dismisses the dialog.
                self.view = View::Menu;
                update.redraw.all = true;
            }
        }
        update
    }

    /// Shows the error dialog for a boot that returned instead of starting
    /// the OS. Any key goes back to the menu.
    pub fn boot_failed(&mut self, report: ErrorReport) -> Update {
        self.countdown_ms = None;
        self.view = View::Error(report);
        Update { redraw: Redraw { all: true, ..Redraw::default() }, boot: None }
    }

    fn menu_key(&mut self, key: Key, update: &mut Update) {
        let last = self.entries.len().saturating_sub(1);
        match key {
            Key::Up => self.select(self.selected.saturating_sub(1), update),
            Key::Down => self.select((self.selected + 1).min(last), update),
            Key::Home | Key::PageUp => self.select(0, update),
            Key::End | Key::PageDown => self.select(last, update),
            Key::Enter if !self.entries.is_empty() => update.boot = Some(self.selected),
            Key::Char('l' | 'L') | Key::Function(12) => {
                self.view = View::Log;
                self.log.offset = 0;
                update.redraw.all = true;
            }
            // Esc on the main menu only stops the countdown, done above.
            _ => {}
        }
    }

    fn log_key(&mut self, key: Key, update: &mut Update) {
        let log = &mut self.log;
        let offset = match key {
            Key::Up => log.offset.saturating_add(1),
            Key::Down => log.offset.saturating_sub(1),
            Key::PageUp => log.offset.saturating_add(log.page),
            Key::PageDown => log.offset.saturating_sub(log.page),
            Key::Home => log.max,
            Key::End => 0,
            Key::Escape | Key::Enter | Key::Char('l' | 'L' | 'q' | 'Q') | Key::Function(12) => {
                self.view = View::Menu;
                update.redraw.all = true;
                return;
            }
            _ => return,
        }
        .min(log.max);
        if offset != log.offset {
            log.offset = offset;
            update.redraw.all = true;
        }
    }

    fn select(&mut self, index: usize, update: &mut Update) {
        if index != self.selected && index < self.entries.len() {
            let old = update.redraw.selection.map_or(self.selected, |(old, _)| old);
            update.redraw.selection = Some((old, index));
            self.selected = index;
        }
    }
}

/// The entry Catnip boots when nobody chooses: for now the first one that is
/// not a built-in tool. M2 adds `boot.default`, M7 the Boot Loader Interface
/// variables (DESIGN.md, Default entry resolution).
#[must_use]
pub fn default_entry(entries: &[Entry]) -> Option<usize> {
    entries.iter().position(|entry| !entry.is_tool())
}

/// The rows of the text-mode list: one per entry, plus an empty row between
/// the operating systems and the tools when both are present.
#[must_use]
pub fn list_rows(entries: &[Entry]) -> Vec<Option<usize>> {
    let mut rows = Vec::with_capacity(entries.len() + 1);
    for (index, entry) in entries.iter().enumerate() {
        if entry.is_tool() && index > 0 && !entries[index - 1].is_tool() {
            rows.push(None);
        }
        rows.push(Some(index));
    }
    rows
}

/// The first visible row of a list `height` rows tall so that `row` shows,
/// moving the window as little as possible from `top`.
#[must_use]
pub fn scroll_top(top: usize, row: usize, height: usize, total: usize) -> usize {
    if height == 0 || total <= height {
        return 0;
    }
    let top = top.min(total - height);
    if row < top {
        row
    } else if row >= top + height {
        row + 1 - height
    } else {
        top
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EfiPath, EntryKind, VolumeRef};
    use alloc::string::ToString;
    use alloc::vec;

    fn os(id: &str) -> Entry {
        let kind = EntryKind::Efi { volume: VolumeRef::Esp, path: EfiPath::from_bls("/x.efi"), args: None };
        Entry { id: id.into(), title: id.to_string(), kind }
    }

    fn tool(id: &str, kind: EntryKind) -> Entry {
        Entry { id: id.into(), title: id.to_string(), kind }
    }

    fn sample() -> Vec<Entry> {
        vec![os("arch"), os("windows"), tool("reboot", EntryKind::Reboot), tool("shutdown", EntryKind::Shutdown)]
    }

    fn menu() -> Menu {
        Menu::new(sample(), Some(0), Some(5000))
    }

    #[test]
    fn countdown_boots_the_default() {
        let mut menu = menu();
        assert_eq!(menu.countdown_secs(), Some(5));
        for _ in 0..49 {
            assert_eq!(menu.on_tick(100).boot, None);
        }
        assert_eq!(menu.countdown_secs(), Some(1));
        let update = menu.on_tick(100);
        assert_eq!(update.boot, Some(0));
        assert!(update.redraw.countdown);
        assert_eq!(menu.countdown_secs(), None);
        // Nothing more happens afterwards.
        assert_eq!(menu.on_tick(100), Update::default());
    }

    #[test]
    fn countdown_redraws_once_per_second() {
        let mut menu = menu();
        let redraws = (0..20).filter(|_| menu.on_tick(100).redraw.countdown).count();
        assert_eq!(redraws, 2); // 5 -> 4 and 4 -> 3
        assert_eq!(menu.countdown_secs(), Some(3));
    }

    #[test]
    fn zero_timeout_boots_on_the_first_tick() {
        let mut menu = Menu::new(sample(), Some(1), Some(0));
        assert_eq!(menu.on_tick(100).boot, Some(1));
    }

    #[test]
    fn any_key_stops_the_countdown() {
        let mut menu = menu();
        let update = menu.on_key(Key::Char('x'));
        assert!(update.redraw.countdown);
        assert_eq!(menu.countdown_secs(), None);
        for _ in 0..100 {
            assert_eq!(menu.on_tick(100).boot, None);
        }
    }

    #[test]
    fn escape_on_the_menu_only_stops_the_countdown() {
        let mut menu = menu();
        let update = menu.on_key(Key::Escape);
        assert_eq!(update.redraw, Redraw { countdown: true, ..Redraw::default() });
        assert_eq!(update.boot, None);
        assert_eq!(menu.view(), &View::Menu);
        assert_eq!(menu.on_key(Key::Escape), Update::default());
    }

    #[test]
    fn no_default_means_no_countdown() {
        let menu = Menu::new(sample(), None, Some(5000));
        assert_eq!(menu.countdown_secs(), None);
        assert_eq!(menu.selected(), 0);
        let menu = Menu::new(sample(), Some(99), Some(5000));
        assert_eq!(menu.countdown_secs(), None);
    }

    #[test]
    fn arrows_move_and_stop_at_the_ends() {
        let mut menu = menu();
        assert_eq!(menu.on_key(Key::Up).redraw.selection, None);
        assert_eq!(menu.on_key(Key::Down).redraw.selection, Some((0, 1)));
        assert_eq!(menu.on_key(Key::End).redraw.selection, Some((1, 3)));
        assert_eq!(menu.on_key(Key::Down).redraw.selection, None);
        assert_eq!(menu.on_key(Key::Home).redraw.selection, Some((3, 0)));
        assert_eq!(menu.selected_entry().map(|e| e.id.as_str()), Some("arch"));
    }

    #[test]
    fn enter_boots_the_selection() {
        let mut menu = menu();
        menu.on_key(Key::Down);
        assert_eq!(menu.on_key(Key::Enter).boot, Some(1));
    }

    #[test]
    fn empty_menu_never_boots() {
        let mut menu = Menu::new(Vec::new(), default_entry(&[]), Some(1000));
        assert_eq!(menu.countdown_secs(), None);
        for key in [Key::Enter, Key::Down, Key::Up, Key::End] {
            assert_eq!(menu.on_key(key).boot, None);
        }
        assert_eq!(menu.selected_entry(), None);
    }

    #[test]
    fn failed_boot_shows_an_error_until_a_key() {
        let mut menu = menu();
        let report = ErrorReport { title: "Boot failed".to_string(), lines: vec!["NOT_FOUND".to_string()] };
        let update = menu.boot_failed(report.clone());
        assert!(update.redraw.all);
        assert_eq!(menu.view(), &View::Error(report));
        assert_eq!(menu.countdown_secs(), None);
        // The key that closes the dialog does nothing else.
        let update = menu.on_key(Key::Enter);
        assert_eq!(update.boot, None);
        assert!(update.redraw.all);
        assert_eq!(menu.view(), &View::Menu);
    }

    #[test]
    fn log_viewer_opens_scrolls_and_closes() {
        let mut menu = menu();
        assert!(menu.on_key(Key::Char('l')).redraw.all);
        assert_eq!(menu.view(), &View::Log);
        menu.set_log_geometry(100, 20);
        menu.on_key(Key::Up);
        assert_eq!(menu.log_offset(), 1);
        menu.on_key(Key::PageUp);
        assert_eq!(menu.log_offset(), 21);
        menu.on_key(Key::Home);
        assert_eq!(menu.log_offset(), 80);
        assert!(!menu.on_key(Key::Up).redraw.all, "already at the oldest line");
        menu.on_key(Key::End);
        assert_eq!(menu.log_offset(), 0);
        assert_eq!(menu.on_key(Key::Down), Update::default());
        // Arrows in the log do not move the menu selection.
        assert_eq!(menu.selected(), 0);
        assert!(menu.on_key(Key::Escape).redraw.all);
        assert_eq!(menu.view(), &View::Menu);
        // Reopening starts at the newest line.
        menu.on_key(Key::Function(12));
        assert_eq!(menu.log_offset(), 0);
    }

    #[test]
    fn short_log_does_not_scroll() {
        let mut menu = menu();
        menu.on_key(Key::Char('l'));
        menu.set_log_geometry(5, 20);
        menu.on_key(Key::Home);
        assert_eq!(menu.log_offset(), 0);
    }

    #[test]
    fn default_skips_tools() {
        assert_eq!(default_entry(&sample()), Some(0));
        let tools = [tool("reboot", EntryKind::Reboot), os("arch")];
        assert_eq!(default_entry(&tools), Some(1));
        assert_eq!(default_entry(&[tool("reboot", EntryKind::Reboot)]), None);
    }

    #[test]
    fn rows_put_a_gap_before_the_tools() {
        assert_eq!(list_rows(&sample()), [Some(0), Some(1), None, Some(2), Some(3)]);
        let only_tools = [tool("reboot", EntryKind::Reboot), tool("shutdown", EntryKind::Shutdown)];
        assert_eq!(list_rows(&only_tools), [Some(0), Some(1)]);
        assert_eq!(list_rows(&[os("arch")]), [Some(0)]);
    }

    #[test]
    fn scroll_keeps_the_row_visible() {
        // Everything fits: never scroll.
        assert_eq!(scroll_top(3, 4, 10, 5), 0);
        // Inside the window: stay.
        assert_eq!(scroll_top(2, 5, 5, 20), 2);
        // Below: the row becomes the last visible one.
        assert_eq!(scroll_top(0, 7, 5, 20), 3);
        // Above: the row becomes the first visible one.
        assert_eq!(scroll_top(10, 4, 5, 20), 4);
        // A stale top past the end is pulled back.
        assert_eq!(scroll_top(18, 19, 5, 20), 15);
        assert_eq!(scroll_top(0, 0, 0, 20), 0);
    }
}
