//! The menu state machine (DESIGN.md, Input and the event loop).
//!
//! The firmware loop feeds it keys and timer ticks; it answers with what to
//! redraw and, once the user (or the countdown) decides, which entry to boot.
//! It never draws and never touches the firmware, so all of its behaviour is
//! tested on the host.
//!
//! The views: the menu, the snapshot list of an entry, the command-line
//! editor and the password prompt in front of it, the log, the list of
//! problems found in the configuration and entries, and the error dialog
//! shown when a boot fails.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::config::{MenuMode, Timeout};
use crate::diag::{self, Problem, Severity};
use crate::editor::{Editor, Outcome};
use crate::entry::{Entry, EntryKind};
use crate::guid::Guid;
pub use crate::key::Key;
use crate::key::{Action, Bindings};
use crate::lockdown::EditorAccess;
use crate::overrides::Change;
use crate::password;
use crate::snapshot::{self, Snapshot};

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
    /// The snapshots of an entry; [`Menu::snapshot_list`] has its state.
    Snapshots,
    /// The command-line editor; [`Menu::editor`] has its state.
    Editor,
    /// The password the editor asks for (`editor.mode = "password"`);
    /// [`Menu::password_prompt`] has its state.
    Password,
    Log,
    Problems,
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
    /// The editor's lines, chips, warnings and message.
    pub editor: bool,
    /// The snapshot list's rows or its selection.
    pub snapshots: bool,
    /// The password prompt's field or its message.
    pub password: bool,
}

/// What happened in the editor, for the log and the test events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorEvent {
    Opened,
    /// A line's text changed, so the warnings may have too.
    Edited,
    /// Esc: the edits are gone.
    Cancelled,
}

/// What happened at the password prompt, for the log and the test events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordEvent {
    Opened,
    /// A wrong password: the prompt now waits this long before taking
    /// another.
    Wrong {
        failures: u32,
        wait_ms: u64,
    },
    /// The right one: the editor opens, and stays unlocked until the next boot.
    Unlocked,
    Cancelled,
}

/// What happened in the snapshot list, for the log and the test events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnapshotEvent {
    Opened,
    /// Another snapshot is selected.
    Moved,
    Closed,
}

/// Where each arrow key moves the selection from one entry, as the
/// graphical UI laid the entries out: a grid moves in two dimensions, and
/// from the last row of one menu down into another (DESIGN.md, Menu styles
/// in code). `None` stays put.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Neighbours {
    pub up: Option<usize>,
    pub down: Option<usize>,
    pub left: Option<usize>,
    pub right: Option<usize>,
}

/// The answer to a key or a tick.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Update {
    pub redraw: Redraw,
    /// Boot the entry at this index, or, from the snapshot list, one of
    /// its snapshots: get what to boot with [`Menu::boot_entry`]. If
    /// booting fails, report it with [`Menu::boot_failed`].
    pub boot: Option<usize>,
    pub editor: Option<EditorEvent>,
    pub password: Option<PasswordEvent>,
    pub snapshots: Option<SnapshotEvent>,
    /// The user made this entry the default (`d`): write
    /// `LoaderEntryDefault`.
    pub set_default: Option<usize>,
    /// Ctrl+S in the editor saved a command line: get the change with
    /// [`Menu::take_override_change`] and store it before booting.
    pub override_change: bool,
}

/// What [`Menu::boot_entry`] hands over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Boot {
    pub entry: Entry,
    /// The command-line editor changed it.
    pub edited: bool,
}

/// The command-line editor's settings.
#[derive(Debug, Clone)]
pub struct EditorOptions {
    /// What `e` does: open the editor, ask for a password, or nothing
    /// ([`crate::lockdown::editor_access`]).
    pub access: EditorAccess,
    /// The chips under the line (`editor.presets`).
    pub presets: Vec<String>,
    /// Secure Boot is on, so a UKI ignores any command line but its own.
    pub secure_boot: bool,
}

impl Default for EditorOptions {
    fn default() -> Self {
        Self { access: EditorAccess::Open, presets: Vec::new(), secure_boot: false }
    }
}

/// How the menu starts.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// The entry selected first, and booted when the countdown ends.
    pub default: Option<usize>,
    /// The countdown; `None` waits for the user.
    pub timeout_ms: Option<u64>,
    pub bindings: Bindings,
    /// Problems with the configuration and entries, shown as a banner and a list.
    pub problems: Vec<Problem>,
    /// `catnip.toml` did not parse and built-in defaults are in use.
    pub safe_mode: bool,
    pub editor: EditorOptions,
}

/// The menu: the entries, the selection, the countdown and the open view.
#[derive(Debug)]
pub struct Menu {
    entries: Vec<Entry>,
    selected: usize,
    default: Option<usize>,
    /// Milliseconds left before the default boots; `None` once stopped.
    countdown_ms: Option<u64>,
    /// What the countdown started from, for a countdown bar.
    timeout_ms: u64,
    /// Where the arrows go, per entry, once the graphical UI has laid the
    /// entries out; without it, Up and Down step through the list.
    neighbours: Option<Vec<Neighbours>>,
    view: View,
    bindings: Bindings,
    problems: Vec<Problem>,
    safe_mode: bool,
    /// Lines up from the newest one.
    log: Scroll,
    /// Lines down from the first one.
    problem_scroll: Scroll,
    editor_options: EditorOptions,
    /// The open editor; kept after it boots, so that if booting fails the
    /// edits are still there the next time `e` is pressed on that entry.
    editor: Option<Editor>,
    /// What the editor or the snapshot list just asked to boot, for the
    /// entry index in [`Update::boot`]: a snapshot's entry, or an edited
    /// copy; and whether it was edited.
    pending: Option<(usize, Entry, bool)>,
    /// The open snapshot list.
    snapshots: Option<SnapshotState>,
    /// Rows the snapshot list shows at once, for Page Up and Page Down.
    snapshot_page: usize,
    /// The snapshot (of the selected entry) the editor is open on, if it
    /// was opened from the snapshot list.
    editor_snapshot: Option<usize>,
    /// PARTUUIDs of the partitions the firmware sees, for the editor's
    /// `root=PARTUUID=` check.
    partitions: Option<Vec<Guid>>,
    /// A one-line note in place of the banner, until the next key: what
    /// a key just did.
    notice: Option<String>,
    /// What Ctrl+S just saved, for the firmware layer to store.
    override_change: Option<Change>,
    /// The open password prompt.
    password: Option<PasswordPrompt>,
    /// Wrong passwords in a row, this boot; not reset by Esc, so closing
    /// the prompt does not skip the wait.
    password_failures: u32,
    /// Milliseconds before the prompt takes another password.
    password_wait_ms: u64,
    /// The right password was given: the editor opens without asking.
    unlocked: bool,
}

/// The password prompt's state.
#[derive(Debug)]
struct PasswordPrompt {
    typed: Vec<char>,
    /// Where the editor opens once unlocked: on the entry, or this snapshot.
    snapshot: Option<usize>,
}

impl PasswordPrompt {
    /// Forgets what was typed, overwriting it first.
    fn wipe(&mut self) {
        self.typed.fill('\0');
        self.typed.clear();
    }
}

impl Drop for PasswordPrompt {
    fn drop(&mut self) {
        self.wipe();
    }
}

/// The password prompt, as the UIs draw it.
#[derive(Debug, Clone, Copy)]
pub struct PasswordView<'a> {
    /// The entry whose command line it unlocks.
    pub entry: &'a Entry,
    /// Its snapshot, when the editor opens on one from the snapshot list.
    pub snapshot: Option<&'a Snapshot>,
    /// How many characters were typed; never what they are.
    pub typed: usize,
    /// Wrong passwords so far, this boot.
    pub failures: u32,
    /// Whole seconds before another password is taken, rounded up.
    pub wait_secs: u64,
}

/// How far a scrolling view is from its starting end.
#[derive(Debug, Default)]
struct Scroll {
    offset: usize,
    max: usize,
    page: usize,
}

impl Scroll {
    fn set_geometry(&mut self, lines: usize, page: usize) {
        self.page = page.max(1);
        self.max = lines.saturating_sub(page);
        self.offset = self.offset.min(self.max);
    }

    /// Moves by a key, `forward` being the direction away from the start.
    /// Returns whether the offset changed, or `None` if the key does not scroll.
    fn on_key(&mut self, key: Key, forward_is_up: bool) -> Option<bool> {
        let (forward, back) = if forward_is_up { (Key::Up, Key::Down) } else { (Key::Down, Key::Up) };
        let (page_forward, page_back) =
            if forward_is_up { (Key::PageUp, Key::PageDown) } else { (Key::PageDown, Key::PageUp) };
        let (far, near) = if forward_is_up { (Key::Home, Key::End) } else { (Key::End, Key::Home) };
        let offset = match key {
            k if k == forward => self.offset.saturating_add(1),
            k if k == back => self.offset.saturating_sub(1),
            k if k == page_forward => self.offset.saturating_add(self.page),
            k if k == page_back => self.offset.saturating_sub(self.page),
            k if k == far => self.max,
            k if k == near => 0,
            _ => return None,
        }
        .min(self.max);
        let changed = offset != self.offset;
        self.offset = offset;
        Some(changed)
    }
}

impl Menu {
    /// A menu with `options.default` selected. With a default and a
    /// timeout, a countdown runs and boots the default when it reaches zero;
    /// a timeout of zero boots it on the first tick.
    #[must_use]
    pub fn new(entries: Vec<Entry>, options: Options) -> Self {
        let default = options.default.filter(|&index| index < entries.len());
        Self {
            selected: default.unwrap_or(0),
            countdown_ms: default.and(options.timeout_ms),
            timeout_ms: options.timeout_ms.unwrap_or(0),
            neighbours: None,
            default,
            entries,
            view: View::Menu,
            bindings: options.bindings,
            problems: options.problems,
            safe_mode: options.safe_mode,
            log: Scroll::default(),
            problem_scroll: Scroll::default(),
            editor_options: options.editor,
            editor: None,
            pending: None,
            snapshots: None,
            snapshot_page: 10,
            editor_snapshot: None,
            partitions: None,
            notice: None,
            override_change: None,
            password: None,
            password_failures: 0,
            password_wait_ms: 0,
            unlocked: false,
        }
    }

    /// What Ctrl+S saved, once, after an [`Update::override_change`].
    pub fn take_override_change(&mut self) -> Option<Change> {
        self.override_change.take()
    }

    /// The note a key just left, shown in place of the banner.
    #[must_use]
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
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

    /// The editor, while [`View::Editor`] is open.
    #[must_use]
    pub fn editor(&self) -> Option<&Editor> {
        self.editor.as_ref().filter(|_| self.view == View::Editor)
    }

    /// Tells the editor how many characters a row of its lines holds.
    pub fn set_editor_width(&mut self, width: usize) {
        if let Some(editor) = &mut self.editor {
            editor.set_width(width);
        }
    }

    /// The PARTUUIDs of every partition the firmware sees, which the
    /// editor checks `root=PARTUUID=…` against. Until this is called it
    /// does not check them.
    pub fn set_partitions(&mut self, partitions: Vec<Guid>) {
        self.partitions = Some(partitions);
    }

    /// The password prompt, while [`View::Password`] is open.
    #[must_use]
    pub fn password_prompt(&self) -> Option<PasswordView<'_>> {
        let prompt = self.password.as_ref().filter(|_| self.view == View::Password)?;
        let entry = self.entries.get(self.selected)?;
        Some(PasswordView {
            entry,
            snapshot: prompt.snapshot.and_then(|i| entry.snapshots.get(i)),
            typed: prompt.typed.len(),
            failures: self.password_failures,
            wait_secs: self.password_wait_ms.div_ceil(1000),
        })
    }

    /// Whether `e` opens the editor (perhaps after a password): on the
    /// selected entry, or in the snapshot list on the selected snapshot.
    #[must_use]
    pub fn can_edit(&self) -> bool {
        if !self.editor_options.access.allowed() {
            return false;
        }
        if self.view == View::Snapshots {
            return self.snapshot_list().is_some_and(|list| list.snapshot().bootable());
        }
        self.selected_entry().is_some_and(|e| matches!(e.kind, EntryKind::Linux { .. } | EntryKind::Uki { .. }))
    }

    /// Whether the snapshots key opens a list on the selected entry.
    #[must_use]
    pub fn has_snapshots(&self) -> bool {
        self.selected_entry().is_some_and(|e| !e.snapshots.is_empty())
    }

    /// What to boot for an [`Update::boot`] of `index`: the snapshot or the
    /// edited copy the snapshot list or the editor asked for, else the
    /// entry as configured. Either is used once.
    pub fn boot_entry(&mut self, index: usize) -> Boot {
        match self.pending.take() {
            Some((pending, entry, edited)) if pending == index => Boot { entry, edited },
            _ => Boot { entry: self.entries[index].clone(), edited: false },
        }
    }

    /// The open snapshot list.
    #[must_use]
    pub fn snapshot_list(&self) -> Option<SnapshotList<'_>> {
        let state = self.snapshots.as_ref().filter(|_| self.view == View::Snapshots)?;
        let parent = self.entries.get(state.entry)?;
        Some(SnapshotList { parent, rows: &state.rows, row: state.row, second: state.second })
    }

    /// Tells the snapshot list how many rows it shows at once, for Page
    /// Up and Page Down.
    pub fn set_snapshots_page(&mut self, rows: usize) {
        self.snapshot_page = rows.max(1);
    }

    #[must_use]
    pub fn bindings(&self) -> &Bindings {
        &self.bindings
    }

    #[must_use]
    pub fn problems(&self) -> &[Problem] {
        &self.problems
    }

    /// The one-line summary of the problems shown over the entries, or
    /// the notice a key just left.
    #[must_use]
    pub fn banner(&self) -> Option<(Severity, String)> {
        match &self.notice {
            Some(notice) => Some((Severity::Warning, notice.clone())),
            None => diag::banner(&self.problems, self.safe_mode),
        }
    }

    /// Adds problems found after the menu was made: the theme's, which the
    /// graphical UI loads only when it first shows.
    pub fn add_problems(&mut self, problems: impl IntoIterator<Item = Problem>) {
        self.problems.extend(problems);
    }

    /// Where the arrow keys lead from each entry, one [`Neighbours`] per
    /// entry, or `None` to step through the entries in order. A table of
    /// the wrong length is ignored.
    pub fn set_neighbours(&mut self, neighbours: Option<Vec<Neighbours>>) {
        self.neighbours = neighbours.filter(|table| table.len() == self.entries.len());
    }

    /// Whether Left and Right move the selection too (a grid), which the
    /// hints say.
    #[must_use]
    pub fn moves_sideways(&self) -> bool {
        self.neighbours.as_ref().is_some_and(|table| table.iter().any(|n| n.left.is_some() || n.right.is_some()))
    }

    /// Milliseconds left on the countdown and what it started from, or
    /// `None` once it has stopped: a countdown bar's length.
    #[must_use]
    pub fn countdown_progress(&self) -> Option<(u64, u64)> {
        self.countdown_ms.map(|left| (left, self.timeout_ms.max(left)))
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
        self.log.set_geometry(lines, page);
    }

    /// Lines the problem list is scrolled down from its first line.
    #[must_use]
    pub fn problems_offset(&self) -> usize {
        self.problem_scroll.offset
    }

    /// As [`Self::set_log_geometry`], for the problem list.
    pub fn set_problems_geometry(&mut self, lines: usize, page: usize) {
        self.problem_scroll.set_geometry(lines, page);
    }

    /// Advances the countdown, and the password prompt's wait, by
    /// `elapsed_ms` of timer ticks.
    pub fn on_tick(&mut self, elapsed_ms: u64) -> Update {
        self.pending = None;
        let mut update = Update::default();
        if self.password_wait_ms > 0 {
            let before = self.password_wait_ms.div_ceil(1000);
            self.password_wait_ms = self.password_wait_ms.saturating_sub(elapsed_ms);
            update.redraw.password = self.view == View::Password && before != self.password_wait_ms.div_ceil(1000);
        }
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
        // Only the key that boots from the editor or the snapshot list may
        // boot what they chose.
        self.pending = None;
        let mut update = Update::default();
        // Any key stops the countdown, whichever view it lands in.
        if self.countdown_ms.take().is_some() {
            update.redraw.countdown = true;
        }
        if self.notice.take().is_some() {
            update.redraw.all = true;
        }
        match self.view {
            View::Menu => self.menu_key(key, &mut update),
            View::Snapshots => self.snapshots_key(key, &mut update),
            View::Editor => self.editor_key(key, &mut update),
            View::Password => self.password_key(key, &mut update),
            View::Log => {
                if self.closes(key, Action::Log) {
                    self.open(View::Menu, &mut update);
                } else if self.log.on_key(key, true) == Some(true) {
                    update.redraw.all = true;
                }
            }
            View::Problems => {
                if self.closes(key, Action::Problems) {
                    self.open(View::Menu, &mut update);
                } else if self.problem_scroll.on_key(key, false) == Some(true) {
                    update.redraw.all = true;
                }
            }
            // Any key dismisses the dialog.
            View::Error(_) => self.open(View::Menu, &mut update),
        }
        update
    }

    /// Stops the countdown, as a key pressed during a hidden menu's grace
    /// period does: the menu then waits for the user.
    pub fn stop_countdown(&mut self) {
        self.countdown_ms = None;
    }

    /// Shows the error dialog for a boot that returned instead of starting
    /// the OS. Any key goes back to the menu.
    pub fn boot_failed(&mut self, report: ErrorReport) -> Update {
        self.countdown_ms = None;
        self.snapshots = None;
        self.view = View::Error(report);
        Update { redraw: Redraw { all: true, ..Redraw::default() }, ..Update::default() }
    }

    fn menu_key(&mut self, key: Key, update: &mut Update) {
        let last = self.entries.len().saturating_sub(1);
        let neighbour = self.neighbours.as_ref().and_then(|table| table.get(self.selected)).copied();
        match key {
            Key::Up | Key::Down | Key::Left | Key::Right if neighbour.is_some() => {
                let n = neighbour.unwrap_or_default();
                let to = match key {
                    Key::Up => n.up,
                    Key::Down => n.down,
                    Key::Left => n.left,
                    _ => n.right,
                };
                if let Some(to) = to {
                    self.select(to, update);
                }
            }
            Key::Up => self.select(self.selected.saturating_sub(1), update),
            Key::Down => self.select((self.selected + 1).min(last), update),
            Key::Home | Key::PageUp => self.select(0, update),
            Key::End | Key::PageDown => self.select(last, update),
            // Esc on the main menu only stops the countdown, done above.
            Key::Escape => {}
            _ => match self.bindings.action(key) {
                Some(Action::Boot) if !self.entries.is_empty() => update.boot = Some(self.selected),
                Some(Action::Edit) => self.open_editor(None, update),
                Some(Action::Snapshots) if self.has_snapshots() => {
                    let rows = snapshot::rows(&self.entries[self.selected].snapshots);
                    self.snapshots = Some(SnapshotState { entry: self.selected, rows, row: 0, second: false });
                    self.open(View::Snapshots, update);
                    update.snapshots = Some(SnapshotEvent::Opened);
                }
                Some(Action::Log) => {
                    self.log.offset = 0;
                    self.open(View::Log, update);
                }
                Some(Action::Problems) if !self.problems.is_empty() => {
                    self.problem_scroll.offset = 0;
                    self.open(View::Problems, update);
                }
                Some(Action::SetDefault) => {
                    let Some(entry) = self.entries.get(self.selected) else { return };
                    self.notice = Some(if entry.is_tool() {
                        format!("{} cannot be the default entry.", entry.title)
                    } else {
                        self.default = Some(self.selected);
                        update.set_default = Some(self.selected);
                        format!("{} is now the default entry.", entry.title)
                    });
                    update.redraw.all = true;
                }
                Some(_) => {}
                None => {
                    if let Some(index) = self.entries.iter().position(|e| e.hotkey.is_some_and(|k| k.matches(key))) {
                        self.select(index, update);
                        update.boot = Some(index);
                    }
                }
            },
        }
    }

    /// The snapshot list's keys: the arrows choose a row (and Left and
    /// Right the `pre` or `post` of a pair), Enter boots, `e` edits, Esc
    /// or the snapshots key goes back to the menu.
    fn snapshots_key(&mut self, key: Key, update: &mut Update) {
        let Some(state) = &mut self.snapshots else {
            self.open(View::Menu, update);
            return;
        };
        let last = state.rows.len().saturating_sub(1);
        let before = (state.row, state.second);
        match key {
            Key::Up => state.row = state.row.saturating_sub(1),
            Key::Down => state.row = (state.row + 1).min(last),
            Key::PageUp => state.row = state.row.saturating_sub(self.snapshot_page),
            Key::PageDown => state.row = (state.row + self.snapshot_page).min(last),
            Key::Home => state.row = 0,
            Key::End => state.row = last,
            Key::Left => state.second = false,
            Key::Right => state.second = state.rows.get(state.row).is_some_and(|r| r.second.is_some()),
            Key::Escape | Key::Char('q' | 'Q') => self.close_snapshots(update),
            _ => match self.bindings.action(key) {
                Some(Action::Snapshots) => self.close_snapshots(update),
                Some(Action::Boot) => {
                    let (entry, index) = (state.entry, state.target());
                    let snapshot = &self.entries[entry].snapshots[index];
                    if snapshot.bootable() {
                        self.pending = Some((entry, snapshot.entry(&self.entries[entry]), false));
                        update.boot = Some(entry);
                    }
                }
                Some(Action::Edit) => {
                    let index = state.target();
                    self.open_editor(Some(index), update);
                }
                _ => {}
            },
        }
        if let Some(state) = &mut self.snapshots {
            // A row without a `post` has only the one target.
            if state.rows.get(state.row).is_some_and(|r| r.second.is_none()) {
                state.second = false;
            }
            if self.view == View::Snapshots && (state.row, state.second) != before {
                update.redraw.snapshots = true;
                update.snapshots = Some(SnapshotEvent::Moved);
            }
        }
    }

    fn close_snapshots(&mut self, update: &mut Update) {
        self.snapshots = None;
        self.open(View::Menu, update);
        update.snapshots = Some(SnapshotEvent::Closed);
    }

    /// Opens the editor on the selected entry, or on its snapshot
    /// `snapshot`, if it has a command line to edit, with the edits from a
    /// boot that failed if there were some.
    fn open_editor(&mut self, snapshot: Option<usize>, update: &mut Update) {
        if !self.can_edit() {
            return;
        }
        if matches!(self.editor_options.access, EditorAccess::Password(_)) && !self.unlocked {
            self.password = Some(PasswordPrompt { typed: Vec::new(), snapshot });
            self.open(View::Password, update);
            update.password = Some(PasswordEvent::Opened);
            return;
        }
        let parent = &self.entries[self.selected];
        let target = snapshot.and_then(|i| parent.snapshots.get(i)).map(|s| s.entry(parent));
        let entry = target.as_ref().unwrap_or(parent);
        if let EntryKind::Uki { embedded_cmdline, .. } = &entry.kind
            && self.editor_options.secure_boot
        {
            let mut lines = alloc::vec![
                String::from("Secure Boot is on, so this Unified Kernel Image boots with the command line"),
                String::from("signed into it and ignores any other."),
            ];
            if let Some(cmdline) = embedded_cmdline {
                lines.extend([String::new(), format!("Its command line: {cmdline}")]);
            }
            let report = ErrorReport { title: format!("Cannot edit {}", entry.title), lines };
            self.open(View::Error(report), update);
            return;
        }
        self.editor = match self.editor.take() {
            Some(mut kept) if kept.index() == self.selected && self.editor_snapshot == snapshot => {
                kept.reopen();
                Some(kept)
            }
            _ => Editor::open(self.selected, entry, &self.editor_options.presets, self.partitions.clone()).map(
                |mut editor| {
                    // A snapshot's line is the parent's, adjusted: only
                    // entries keep a saved one.
                    if snapshot.is_none() {
                        editor.allow_saving(entry.original_cmdline.clone());
                    }
                    editor
                },
            ),
        };
        self.editor_snapshot = snapshot;
        if self.editor.is_some() {
            self.open(View::Editor, update);
            update.editor = Some(EditorEvent::Opened);
        }
    }

    fn editor_key(&mut self, key: Key, update: &mut Update) {
        let Some(editor) = &mut self.editor else {
            self.open(View::Menu, update);
            return;
        };
        match editor.handle(key) {
            Outcome::Stay { changed } => {
                update.redraw.editor = true;
                if changed {
                    update.editor = Some(EditorEvent::Edited);
                }
            }
            Outcome::Cancel => {
                self.editor = None;
                // Back where it was opened from.
                let back = if self.snapshots.is_some() { View::Snapshots } else { View::Menu };
                self.open(back, update);
                update.editor = Some(EditorEvent::Cancelled);
            }
            outcome @ (Outcome::Boot | Outcome::Save) => {
                let index = editor.index();
                let parent = &self.entries[index];
                let original = match self.editor_snapshot.and_then(|i| parent.snapshots.get(i)) {
                    Some(snapshot) => snapshot.entry(parent),
                    None => parent.clone(),
                };
                let booted = editor.apply(&original);
                if outcome == Outcome::Save {
                    // The saved line is the entry's from now on, so the
                    // editor has nothing left to keep for a failed boot.
                    let line = editor.line(crate::editor::Field::Cmdline).text().trim().to_string();
                    self.editor = None;
                    let entry = &mut self.entries[index];
                    let own = entry.original_cmdline.take().or_else(|| entry.cmdline().map(String::from));
                    entry.set_cmdline(&line);
                    // Saving the entry's own line forgets the saved one.
                    entry.original_cmdline = own.filter(|own| *own != line);
                    let cmdline = entry.original_cmdline.is_some().then_some(line);
                    self.override_change = Some(Change { id: entry.id.to_string(), cmdline });
                    update.override_change = true;
                }
                self.pending = Some((index, booted, true));
                // Nothing to redraw: booting clears the screen, and a
                // failure opens the error dialog, then the menu.
                self.view = View::Menu;
                self.snapshots = None;
                update.boot = Some(index);
            }
        }
    }

    /// The password prompt's keys: characters and Backspace edit the hidden
    /// field, Ctrl+U clears it, Enter checks it, Esc goes back. During the
    /// wait after a wrong password only Esc does anything.
    fn password_key(&mut self, key: Key, update: &mut Update) {
        let Some(prompt) = &mut self.password else {
            self.open(View::Menu, update);
            return;
        };
        if key == Key::Escape {
            let back = if self.snapshots.is_some() { View::Snapshots } else { View::Menu };
            self.password = None;
            self.open(back, update);
            update.password = Some(PasswordEvent::Cancelled);
            return;
        }
        if self.password_wait_ms > 0 {
            return;
        }
        match key {
            Key::Char(c) if prompt.typed.len() < password::MAX_LEN => prompt.typed.push(c),
            Key::Backspace => {
                if let Some(last) = prompt.typed.last_mut() {
                    *last = '\0';
                    prompt.typed.pop();
                }
            }
            Key::Ctrl('u') => prompt.wipe(),
            Key::Enter => {
                let EditorAccess::Password(hash) = &self.editor_options.access else { return };
                // UTF-8, in a buffer sized up front so that no copy is left
                // behind by a reallocation, and overwritten once checked.
                let mut typed = Vec::with_capacity(prompt.typed.iter().map(|c| c.len_utf8()).sum());
                for c in &prompt.typed {
                    typed.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
                }
                let right = hash.verify(&typed);
                typed.fill(0);
                prompt.wipe();
                if right {
                    self.password_failures = 0;
                    self.unlocked = true;
                    let snapshot = prompt.snapshot;
                    self.password = None;
                    // Back where it was asked from, so the editor's Esc returns there.
                    self.view = if self.snapshots.is_some() { View::Snapshots } else { View::Menu };
                    update.password = Some(PasswordEvent::Unlocked);
                    self.open_editor(snapshot, update);
                    update.redraw.all = true;
                } else {
                    self.password_failures = self.password_failures.saturating_add(1);
                    self.password_wait_ms = password::delay_ms(self.password_failures);
                    update.password =
                        Some(PasswordEvent::Wrong { failures: self.password_failures, wait_ms: self.password_wait_ms });
                }
            }
            _ => return,
        }
        update.redraw.password = true;
    }

    /// Whether `key` leaves a full-screen view opened by `action`.
    fn closes(&self, key: Key, action: Action) -> bool {
        matches!(key, Key::Escape | Key::Enter | Key::Char('q' | 'Q')) || self.bindings.action(key) == Some(action)
    }

    fn open(&mut self, view: View, update: &mut Update) {
        self.view = view;
        update.redraw.all = true;
    }

    fn select(&mut self, index: usize, update: &mut Update) {
        if index != self.selected && index < self.entries.len() {
            let old = update.redraw.selection.map_or(self.selected, |(old, _)| old);
            update.redraw.selection = Some((old, index));
            self.selected = index;
        }
    }
}

/// The open snapshot list's state.
#[derive(Debug, Clone)]
struct SnapshotState {
    /// The entry whose snapshots these are.
    entry: usize,
    rows: Vec<snapshot::Row>,
    row: usize,
    /// On a `pre`/`post` row, the `post` is chosen.
    second: bool,
}

impl SnapshotState {
    /// The chosen snapshot, an index into the entry's snapshots.
    fn target(&self) -> usize {
        self.rows.get(self.row).map_or(0, |r| r.target(self.second))
    }
}

/// The snapshot list, as the UIs draw it.
#[derive(Debug, Clone, Copy)]
pub struct SnapshotList<'a> {
    /// The entry whose snapshots these are.
    pub parent: &'a Entry,
    /// Newest first; a `pre`/`post` pair shares a row.
    pub rows: &'a [snapshot::Row],
    /// The selected row.
    pub row: usize,
    /// On a pair, the `post` is chosen rather than the `pre`.
    pub second: bool,
}

impl<'a> SnapshotList<'a> {
    /// The chosen snapshot.
    #[must_use]
    pub fn snapshot(&self) -> &'a Snapshot {
        let index = self.rows.get(self.row).map_or(0, |r| r.target(self.second));
        &self.parent.snapshots[index]
    }
}

/// How Catnip starts, before anything is drawn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Start {
    /// Draw the menu (with its countdown, if any).
    Menu,
    /// Wait this long for a key: with one, draw the menu without a
    /// countdown; with none, boot the default without drawing anything.
    Grace { ms: u32 },
}

/// A hidden menu, or a timeout of zero, boots the default at once unless a
/// key is pressed during the grace period (DESIGN.md, Timeout and hidden
/// menu). Without a default there is nothing to boot, so the menu shows.
#[must_use]
pub fn start(menu: MenuMode, timeout: Timeout, grace_ms: u32, has_default: bool) -> Start {
    if !has_default {
        return Start::Menu;
    }
    match (menu, timeout) {
        (MenuMode::Hidden, _) | (MenuMode::Visible, Timeout::Secs(0)) => Start::Grace { ms: grace_ms },
        _ => Start::Menu,
    }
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
    use crate::diag::Pos;
    use crate::entry::{EfiPath, EntryKind, Origin, VolumeRef};
    use alloc::string::ToString;
    use alloc::vec;

    fn os(id: &str) -> Entry {
        let kind = EntryKind::Efi { volume: VolumeRef::Esp, path: EfiPath::from_bls("/x.efi"), args: None };
        Entry::new(id, id, kind, Origin::Config)
    }

    fn tool(id: &str, kind: EntryKind) -> Entry {
        Entry::new(id, id, kind, Origin::Builtin)
    }

    fn sample() -> Vec<Entry> {
        vec![os("arch"), os("windows"), tool("reboot", EntryKind::Reboot), tool("shutdown", EntryKind::Shutdown)]
    }

    fn with(default: Option<usize>, timeout_ms: Option<u64>) -> Options {
        Options { default, timeout_ms, ..Options::default() }
    }

    fn menu() -> Menu {
        Menu::new(sample(), with(Some(0), Some(5000)))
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
        let mut menu = Menu::new(sample(), with(Some(1), Some(0)));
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
        let menu = Menu::new(sample(), with(None, Some(5000)));
        assert_eq!(menu.countdown_secs(), None);
        assert_eq!(menu.selected(), 0);
        let menu = Menu::new(sample(), with(Some(99), Some(5000)));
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
    fn arrows_follow_the_layout() {
        let mut menu = menu();
        // Two tiles side by side over the two tools.
        let n = |up, down, left, right| Neighbours { up, down, left, right };
        menu.set_neighbours(Some(vec![
            n(None, Some(2), None, Some(1)),
            n(None, Some(3), Some(0), None),
            n(Some(0), None, None, Some(3)),
            n(Some(1), None, Some(2), None),
        ]));
        assert!(menu.moves_sideways());
        assert_eq!(menu.on_key(Key::Right).redraw.selection, Some((0, 1)));
        assert_eq!(menu.on_key(Key::Right).redraw.selection, None);
        assert_eq!(menu.on_key(Key::Down).redraw.selection, Some((1, 3)));
        assert_eq!(menu.on_key(Key::Left).redraw.selection, Some((3, 2)));
        assert_eq!(menu.on_key(Key::Up).redraw.selection, Some((2, 0)));
        // Home and End still go to the ends.
        assert_eq!(menu.on_key(Key::End).redraw.selection, Some((0, 3)));
        // A table that does not fit the entries is ignored.
        menu.set_neighbours(Some(vec![Neighbours::default()]));
        assert!(!menu.moves_sideways());
        assert_eq!(menu.on_key(Key::Up).redraw.selection, Some((3, 2)));
        assert_eq!(menu.on_key(Key::Left), Update::default());
    }

    #[test]
    fn countdown_progress() {
        let mut menu = menu();
        assert_eq!(menu.countdown_progress(), Some((5000, 5000)));
        menu.on_tick(1500);
        assert_eq!(menu.countdown_progress(), Some((3500, 5000)));
        menu.on_key(Key::Escape);
        assert_eq!(menu.countdown_progress(), None);
    }

    #[test]
    fn problems_found_later() {
        let mut menu = menu();
        assert_eq!(menu.banner(), None);
        menu.add_problems([Problem::warning("themes/x/theme.toml", Some(Pos::new(3, 1)), "unknown key `y`")]);
        assert_eq!(menu.banner().unwrap().1, "themes/x/theme.toml:3:1: unknown key `y`");
    }

    #[test]
    fn enter_boots_the_selection() {
        let mut menu = menu();
        menu.on_key(Key::Down);
        assert_eq!(menu.on_key(Key::Enter).boot, Some(1));
    }

    #[test]
    fn rebound_keys() {
        let mut bindings = Bindings::default();
        bindings.set(Action::Boot, vec![Key::Char(' ')]);
        bindings.set(Action::Log, vec![Key::Function(2)]);
        let mut menu = Menu::new(sample(), Options { bindings, ..with(Some(0), None) });
        assert_eq!(menu.on_key(Key::Enter).boot, None);
        assert_eq!(menu.on_key(Key::Char('l')), Update::default());
        assert_eq!(menu.on_key(Key::Char(' ')).boot, Some(0));
        menu.on_key(Key::Function(2));
        assert_eq!(menu.view(), &View::Log);
        menu.on_key(Key::Function(2));
        assert_eq!(menu.view(), &View::Menu);
    }

    #[test]
    fn hotkeys_select_and_boot() {
        let mut entries = sample();
        entries[1].hotkey = Some(Key::Char('w'));
        let mut menu = Menu::new(entries, with(Some(0), None));
        let update = menu.on_key(Key::Char('W'));
        assert_eq!(update.boot, Some(1));
        assert_eq!(update.redraw.selection, Some((0, 1)));
        assert_eq!(menu.on_key(Key::Char('z')), Update::default());
    }

    #[test]
    fn empty_menu_never_boots() {
        let mut menu = Menu::new(Vec::new(), with(None, Some(1000)));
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
    fn problems_banner_and_list() {
        let problems = vec![
            Problem::warning("catnip.toml", Some(Pos::new(1, 1)), "unknown key `x`"),
            Problem::error("catnip.toml", Some(Pos::new(4, 9)), "boot.timeout: expected an integer, found a string"),
        ];
        let mut menu = Menu::new(sample(), Options { problems, ..with(Some(0), Some(5000)) });
        let (severity, text) = menu.banner().unwrap();
        assert_eq!(severity, Severity::Error);
        assert_eq!(text, "catnip.toml:4:9: boot.timeout: expected an integer, found a string (+1 more)");
        menu.on_key(Key::Char('p'));
        assert_eq!(menu.view(), &View::Problems);
        menu.set_problems_geometry(30, 10);
        menu.on_key(Key::Down);
        assert_eq!(menu.problems_offset(), 1);
        menu.on_key(Key::End);
        assert_eq!(menu.problems_offset(), 20);
        menu.on_key(Key::Home);
        assert_eq!(menu.problems_offset(), 0);
        menu.on_key(Key::Char('q'));
        assert_eq!(menu.view(), &View::Menu);

        // Without problems the key does nothing, and there is no banner.
        let mut menu = menu_without_problems();
        assert_eq!(menu.banner(), None);
        menu.on_key(Key::Char('p'));
        assert_eq!(menu.view(), &View::Menu);
    }

    #[test]
    fn d_makes_the_selection_the_default() {
        let mut menu = menu();
        menu.on_key(Key::Down);
        let update = menu.on_key(Key::Char('d'));
        assert_eq!(update.set_default, Some(1));
        assert!(update.redraw.all);
        assert_eq!(menu.default_entry().map(|e| e.id.as_str()), Some("windows"));
        assert_eq!(menu.banner().unwrap().1, "windows is now the default entry.");
        // The notice goes with the next key.
        assert!(menu.on_key(Key::Up).redraw.all);
        assert_eq!(menu.notice(), None);
        // A tool cannot be the default.
        menu.on_key(Key::End);
        assert_eq!(menu.on_key(Key::Char('d')).set_default, None);
        assert_eq!(menu.default_entry().map(|e| e.id.as_str()), Some("windows"));
        assert_eq!(menu.notice(), Some("shutdown cannot be the default entry."));
    }

    #[test]
    fn ctrl_s_saves_the_line_and_boots_it() {
        let mut menu = Menu::new(vec![linux("arch", "root=/dev/sda2 rw")], with(Some(0), None));
        menu.on_key(Key::Char('e'));
        for c in " quiet".chars() {
            menu.on_key(Key::Char(c));
        }
        let update = menu.on_key(Key::Ctrl('s'));
        assert_eq!(update.boot, Some(0));
        assert!(update.override_change);
        let change = menu.take_override_change().unwrap();
        assert_eq!((change.id.as_str(), change.cmdline.as_deref()), ("arch", Some("root=/dev/sda2 rw quiet")));
        let boot = menu.boot_entry(0);
        assert!(boot.edited);
        assert_eq!(boot.entry.cmdline(), Some("root=/dev/sda2 rw quiet"));
        // The entry keeps the saved line, and knows its own.
        let entry = &menu.entries()[0];
        assert_eq!(entry.cmdline(), Some("root=/dev/sda2 rw quiet"));
        assert_eq!(entry.original_cmdline.as_deref(), Some("root=/dev/sda2 rw"));

        // Back in the editor (the boot failed), Ctrl+O and Ctrl+S forget it.
        menu.boot_failed(ErrorReport { title: "x".into(), lines: vec![] });
        menu.on_key(Key::Enter);
        menu.on_key(Key::Char('e'));
        assert_eq!(menu.editor().unwrap().line(crate::editor::Field::Cmdline).text(), "root=/dev/sda2 rw quiet");
        menu.on_key(Key::Ctrl('o'));
        let update = menu.on_key(Key::Ctrl('s'));
        assert!(update.override_change);
        assert_eq!(menu.take_override_change().unwrap().cmdline, None);
        assert_eq!(menu.entries()[0].original_cmdline, None);
        assert_eq!(menu.boot_entry(0).entry.cmdline(), Some("root=/dev/sda2 rw"));
    }

    fn menu_without_problems() -> Menu {
        menu()
    }

    fn linux(id: &str, cmdline: &str) -> Entry {
        let kind = EntryKind::Linux {
            volume: VolumeRef::Esp,
            kernel: EfiPath::from_bls("/vmlinuz-linux"),
            initrds: Vec::new(),
            cmdline: cmdline.into(),
            legacy_initrd: false,
        };
        Entry::new(id, id, kind, Origin::Config)
    }

    fn uki(id: &str) -> Entry {
        let kind = EntryKind::Uki {
            volume: VolumeRef::Esp,
            path: EfiPath::from_bls("/EFI/Linux/arch.efi"),
            cmdline: None,
            embedded_cmdline: Some("root=signed".into()),
        };
        Entry::new(id, id, kind, Origin::Uki)
    }

    fn editing(editor: EditorOptions) -> Menu {
        let mut windows = os("windows");
        windows.hotkey = Some(Key::Char('w'));
        let entries = vec![linux("arch", "root=x rw"), windows, uki("arch.efi"), tool("reboot", EntryKind::Reboot)];
        Menu::new(entries, Options { editor, ..with(Some(0), Some(5000)) })
    }

    fn cmdline(entry: &Entry) -> &str {
        match &entry.kind {
            EntryKind::Linux { cmdline, .. } => cmdline,
            EntryKind::Uki { cmdline, .. } => cmdline.as_deref().unwrap_or("<embedded>"),
            _ => "<none>",
        }
    }

    fn editor_text(menu: &Menu) -> String {
        menu.editor().expect("the editor is open").line(crate::editor::Field::Cmdline).text()
    }

    #[test]
    fn edits_boot_once() {
        let mut menu = editing(EditorOptions::default());
        assert!(menu.can_edit());
        let update = menu.on_key(Key::Char('e'));
        assert_eq!(update.editor, Some(EditorEvent::Opened));
        assert!(update.redraw.all);
        assert_eq!(menu.view(), &View::Editor);
        assert_eq!(menu.countdown_secs(), None);
        assert_eq!(editor_text(&menu), "root=x rw");

        let update = menu.on_key(Key::Char('w'));
        assert_eq!(update.editor, Some(EditorEvent::Edited));
        assert_eq!(update.boot, None, "a hotkey is just a letter in the editor");
        assert!(update.redraw.editor && !update.redraw.all);
        let update = menu.on_key(Key::Left);
        assert_eq!((update.editor, update.redraw.editor), (None, true));

        let update = menu.on_key(Key::Enter);
        assert_eq!(update.boot, Some(0));
        assert_eq!(menu.view(), &View::Menu);
        assert!(menu.editor().is_none());
        let boot = menu.boot_entry(0);
        assert!(boot.edited);
        assert_eq!(cmdline(&boot.entry), "root=x rww");
        let boot = menu.boot_entry(0);
        assert_eq!((cmdline(&boot.entry), boot.edited), ("root=x rw", false), "an edit boots once");
    }

    #[test]
    fn a_failed_edited_boot_keeps_the_edit_for_the_editor_only() {
        let mut menu = editing(EditorOptions::default());
        menu.on_key(Key::Char('e'));
        menu.on_key(Key::Char('q'));
        assert_eq!(menu.on_key(Key::Function(10)).boot, Some(0));
        menu.boot_failed(ErrorReport { title: "Boot failed".into(), lines: Vec::new() });
        menu.on_key(Key::Char('x'));
        assert_eq!(menu.view(), &View::Menu);
        // Enter on the menu boots the entry as configured.
        assert_eq!(menu.on_key(Key::Enter).boot, Some(0));
        assert_eq!(cmdline(&menu.boot_entry(0).entry), "root=x rw");
        // The editor comes back with the edit, until Esc throws it away.
        menu.on_key(Key::Char('e'));
        assert_eq!(editor_text(&menu), "root=x rwq");
        assert_eq!(menu.on_key(Key::Escape).editor, None, "the first Esc asks");
        assert_eq!(menu.view(), &View::Editor);
        let update = menu.on_key(Key::Escape);
        assert_eq!(update.editor, Some(EditorEvent::Cancelled));
        assert!(update.redraw.all);
        assert_eq!(menu.view(), &View::Menu);
        menu.on_key(Key::Char('e'));
        assert_eq!(editor_text(&menu), "root=x rw");
    }

    /// Arch with a pre/post pair and a snapshot whose store files are gone.
    fn with_snapshots() -> Menu {
        let manifest = r#"
[[group]]
id = "root"
[[snapshot]]
group = "root"
number = 11
kind = "pre"
title = "pacman -Syu"
date = "2026-12-08T21:14:00Z"
kernel = "/s/k1"
options = "root=x rootflags=subvol=/@snapshots/11/snapshot catnip.overlay=1"
readonly = true
[[snapshot]]
group = "root"
number = 12
kind = "post"
pre = 11
date = "2026-12-08T21:15:00Z"
kernel = "/s/k2"
options = "root=x rootflags=subvol=/@snapshots/12/snapshot"
[[snapshot]]
group = "root"
number = 10
date = "2026-12-07T10:00:00Z"
unavailable = "no initramfs"
"#;
        let manifest = crate::snapshot::parse(manifest, "m").unwrap().manifest;
        let mut entries = vec![linux("arch", "root=x rw"), os("windows")];
        crate::snapshot::attach(&mut entries, &manifest, &[], Some(0), |_| false, &mut Vec::new());
        Menu::new(entries, Options { default: Some(0), timeout_ms: Some(5000), ..Options::default() })
    }

    fn chosen(menu: &Menu) -> u64 {
        menu.snapshot_list().unwrap().snapshot().number
    }

    #[test]
    fn the_snapshot_list_boots_in_two_keys() {
        let mut menu = with_snapshots();
        assert!(menu.has_snapshots());
        let update = menu.on_key(Key::Char('s'));
        assert_eq!((update.snapshots, update.redraw.all), (Some(SnapshotEvent::Opened), true));
        assert_eq!(menu.view(), &View::Snapshots);
        assert_eq!(menu.countdown_secs(), None, "the first key stopped the countdown");
        let list = menu.snapshot_list().unwrap();
        assert_eq!(list.parent.id.as_str(), "arch");
        assert_eq!(list.rows.len(), 2, "the pair shares a row");
        assert_eq!(chosen(&menu), 11, "the pre of the newest pair");
        let update = menu.on_key(Key::Enter);
        assert_eq!(update.boot, Some(0));
        let boot = menu.boot_entry(0);
        assert!(!boot.edited);
        assert_eq!(boot.entry.id.as_str(), "snap-root-11");
        assert_eq!(cmdline(&boot.entry), "root=x rootflags=subvol=/@snapshots/11/snapshot catnip.overlay=1");
        // Used once: the entry itself next time.
        assert_eq!(menu.boot_entry(0).entry.id.as_str(), "arch");
    }

    #[test]
    fn moving_in_the_snapshot_list() {
        let mut menu = with_snapshots();
        menu.on_key(Key::Tab);
        let update = menu.on_key(Key::Right);
        assert_eq!(
            (update.snapshots, update.redraw.snapshots, update.redraw.all),
            (Some(SnapshotEvent::Moved), true, false)
        );
        assert_eq!(chosen(&menu), 12, "Right picks the post");
        assert_eq!(menu.on_key(Key::Right).snapshots, None, "nothing further right");
        menu.on_key(Key::Down);
        assert_eq!(chosen(&menu), 10, "a single row has one target");
        assert!(!menu.snapshot_list().unwrap().second);
        assert_eq!(menu.on_key(Key::Down).snapshots, None, "the last row");
        // It cannot boot: Enter does nothing, and there is nothing to edit.
        assert_eq!(menu.on_key(Key::Enter).boot, None);
        assert!(!menu.can_edit());
        assert_eq!(menu.on_key(Key::Char('e')).editor, None);
        menu.on_key(Key::Home);
        assert_eq!(chosen(&menu), 11);
        // Esc, or the snapshots key again, goes back.
        let update = menu.on_key(Key::Escape);
        assert_eq!((update.snapshots, update.redraw.all), (Some(SnapshotEvent::Closed), true));
        assert_eq!(menu.view(), &View::Menu);
        menu.on_key(Key::Char('s'));
        menu.on_key(Key::Char('S'));
        assert_eq!(menu.view(), &View::Menu);
        // An entry without snapshots: the key does nothing.
        menu.on_key(Key::Down);
        assert!(!menu.has_snapshots());
        assert_eq!(menu.on_key(Key::Char('s')).snapshots, None);
        assert_eq!(menu.view(), &View::Menu);
    }

    #[test]
    fn a_snapshot_can_be_edited() {
        let mut menu = with_snapshots();
        menu.on_key(Key::Char('s'));
        menu.on_key(Key::Right);
        assert!(menu.can_edit());
        assert_eq!(menu.on_key(Key::Char('e')).editor, Some(EditorEvent::Opened));
        assert_eq!(editor_text(&menu), "root=x rootflags=subvol=/@snapshots/12/snapshot");
        // Esc goes back to the list, where it was.
        menu.on_key(Key::Escape);
        assert_eq!(menu.view(), &View::Snapshots);
        assert_eq!(chosen(&menu), 12);
        menu.on_key(Key::Char('e'));
        menu.on_key(Key::Char('1'));
        let update = menu.on_key(Key::Enter);
        assert_eq!(update.boot, Some(0));
        let boot = menu.boot_entry(0);
        assert!(boot.edited);
        assert_eq!(boot.entry.id.as_str(), "snap-root-12");
        assert_eq!(cmdline(&boot.entry), "root=x rootflags=subvol=/@snapshots/12/snapshot1");
        // After a failed boot, the menu: the editor on the entry is the entry's own.
        menu.boot_failed(ErrorReport { title: "Boot failed".into(), lines: Vec::new() });
        menu.on_key(Key::Char('x'));
        assert_eq!(menu.view(), &View::Menu);
        menu.on_key(Key::Char('e'));
        assert_eq!(editor_text(&menu), "root=x rw");
    }

    #[test]
    fn some_entries_cannot_be_edited() {
        let mut menu = editing(EditorOptions::default());
        menu.on_key(Key::Down);
        assert!(!menu.can_edit());
        assert_eq!(menu.on_key(Key::Char('e')), Update::default());
        menu.on_key(Key::End);
        assert_eq!(menu.on_key(Key::Char('e')), Update::default());
        assert_eq!(menu.on_key(Key::Ctrl('e')), Update::default());
        assert_eq!(menu.view(), &View::Menu);

        let off = EditorAccess::Off(crate::lockdown::Off::Disabled);
        let mut menu = editing(EditorOptions { access: off, ..EditorOptions::default() });
        assert!(!menu.can_edit());
        menu.on_key(Key::Char('e'));
        assert_eq!(menu.view(), &View::Menu);
    }

    fn locked() -> Menu {
        let hash = password::Hash::new(b"s3cret", b"saltsalt", 1000);
        editing(EditorOptions { access: EditorAccess::Password(hash), ..EditorOptions::default() })
    }

    fn type_text(menu: &mut Menu, text: &str) {
        for c in text.chars() {
            assert!(menu.on_key(Key::Char(c)).redraw.password, "{c}");
        }
    }

    #[test]
    fn the_password_opens_the_editor_and_stays_given() {
        let mut menu = locked();
        assert!(menu.can_edit(), "the hint shows: the editor is one password away");
        let update = menu.on_key(Key::Char('e'));
        assert_eq!(update.password, Some(PasswordEvent::Opened));
        assert_eq!(update.editor, None);
        assert_eq!(menu.view(), &View::Password);
        assert!(menu.editor().is_none());
        type_text(&mut menu, "s3cretx");
        menu.on_key(Key::Backspace);
        let prompt = menu.password_prompt().unwrap();
        assert_eq!((prompt.entry.id.as_str(), prompt.typed, prompt.failures), ("arch", 6, 0));
        let update = menu.on_key(Key::Enter);
        assert_eq!(update.password, Some(PasswordEvent::Unlocked));
        assert_eq!(update.editor, Some(EditorEvent::Opened));
        assert_eq!(menu.view(), &View::Editor);
        assert_eq!(editor_text(&menu), "root=x rw");
        // Esc leaves the editor for the menu; `e` then opens it at once.
        menu.on_key(Key::Escape);
        assert_eq!(menu.view(), &View::Menu);
        assert_eq!(menu.on_key(Key::Char('e')).editor, Some(EditorEvent::Opened));
    }

    #[test]
    fn a_wrong_password_waits_longer_each_time() {
        let mut menu = locked();
        menu.on_key(Key::Char('e'));
        type_text(&mut menu, "guess");
        let update = menu.on_key(Key::Enter);
        assert_eq!(update.password, Some(PasswordEvent::Wrong { failures: 1, wait_ms: 1000 }));
        assert_eq!(menu.view(), &View::Password);
        let prompt = menu.password_prompt().unwrap();
        assert_eq!((prompt.typed, prompt.failures, prompt.wait_secs), (0, 1, 1));
        // Keys are ignored while it waits; the right password too.
        assert_eq!(menu.on_key(Key::Char('s')), Update::default());
        assert_eq!(menu.password_prompt().unwrap().typed, 0);
        let update = menu.on_tick(600);
        assert!(!update.redraw.password, "still 1 s, rounded up");
        let update = menu.on_tick(400);
        assert!(update.redraw.password, "the wait is over");
        assert_eq!(menu.password_prompt().unwrap().wait_secs, 0);
        type_text(&mut menu, "again");
        let update = menu.on_key(Key::Enter);
        assert_eq!(update.password, Some(PasswordEvent::Wrong { failures: 2, wait_ms: 2000 }));
        // Esc does not skip the wait: it is still there when the prompt comes back.
        assert_eq!(menu.on_key(Key::Escape).password, Some(PasswordEvent::Cancelled));
        assert_eq!(menu.view(), &View::Menu);
        menu.on_key(Key::Char('e'));
        assert_eq!(menu.password_prompt().unwrap().wait_secs, 2);
        menu.on_tick(2000);
        type_text(&mut menu, "s3cret");
        assert_eq!(menu.on_key(Key::Enter).password, Some(PasswordEvent::Unlocked));
        assert_eq!(menu.view(), &View::Editor);
    }

    #[test]
    fn password_field_keys() {
        let mut menu = locked();
        menu.on_key(Key::Char('e'));
        type_text(&mut menu, "abc");
        menu.on_key(Key::Ctrl('u'));
        assert_eq!(menu.password_prompt().unwrap().typed, 0);
        assert_eq!(menu.on_key(Key::Backspace).password, None);
        assert_eq!(menu.on_key(Key::Down), Update::default());
        for _ in 0..password::MAX_LEN + 5 {
            menu.on_key(Key::Char('x'));
        }
        assert_eq!(menu.password_prompt().unwrap().typed, password::MAX_LEN);
    }

    #[test]
    fn the_password_guards_snapshots_too() {
        let mut menu = locked();
        let snapshot = Snapshot {
            group: "root".into(),
            number: 7,
            title: "before the update".into(),
            date: "2026-12-08T21:14:00Z".into(),
            kind: snapshot::Kind::Single,
            pre: None,
            kernel_version: None,
            kernel: Some(EfiPath::from_bls("/EFI/catnip/store/k")),
            initrds: Vec::new(),
            options: "root=x rootflags=subvol=@snapshots/7".into(),
            readonly: false,
            unavailable: None,
        };
        menu.entries[0].snapshots = vec![snapshot];
        menu.on_key(Key::Char('s'));
        assert_eq!(menu.view(), &View::Snapshots);
        menu.on_key(Key::Char('e'));
        assert_eq!(menu.view(), &View::Password);
        assert!(menu.password_prompt().unwrap().snapshot.is_some());
        // Esc goes back to the list it came from.
        menu.on_key(Key::Escape);
        assert_eq!(menu.view(), &View::Snapshots);
        menu.on_key(Key::Char('e'));
        type_text(&mut menu, "s3cret");
        menu.on_key(Key::Enter);
        assert_eq!(menu.view(), &View::Editor);
        menu.on_key(Key::Escape);
        assert_eq!(menu.view(), &View::Snapshots, "the editor returns where it was opened from");
    }

    #[test]
    fn ukis_under_secure_boot_explain_instead() {
        let mut menu = editing(EditorOptions::default());
        menu.on_key(Key::Down);
        menu.on_key(Key::Down);
        menu.on_key(Key::Char('e'));
        assert_eq!(menu.view(), &View::Editor);
        assert_eq!(editor_text(&menu), "root=signed");

        let mut menu = editing(EditorOptions { secure_boot: true, ..EditorOptions::default() });
        menu.on_key(Key::Down);
        menu.on_key(Key::Down);
        assert!(menu.can_edit());
        let update = menu.on_key(Key::Char('e'));
        assert_eq!(update.editor, None);
        let View::Error(report) = menu.view() else { panic!("{:?}", menu.view()) };
        assert_eq!(report.title, "Cannot edit arch.efi");
        assert!(report.lines.iter().any(|l| l.contains("root=signed")), "{report:?}");
    }

    #[test]
    fn partitions_reach_the_editor() {
        let mut menu = editing(EditorOptions::default());
        menu.set_partitions(vec![Guid::parse("ca7c0de0-0000-4000-8000-00000000f00d").unwrap()]);
        menu.on_key(Key::Char('e'));
        menu.set_editor_width(40);
        for c in " root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00f".chars() {
            menu.on_key(Key::Char(c));
        }
        let warnings = menu.editor().unwrap().warnings();
        assert!(warnings.iter().any(|w| w.message.contains("did you mean ca7c0de0")), "{warnings:?}");
    }

    #[test]
    fn hidden_menu_and_zero_timeout_wait_for_a_key() {
        assert_eq!(start(MenuMode::Hidden, Timeout::Secs(5), 300, true), Start::Grace { ms: 300 });
        assert_eq!(start(MenuMode::Visible, Timeout::Secs(0), 300, true), Start::Grace { ms: 300 });
        assert_eq!(start(MenuMode::Visible, Timeout::Secs(5), 300, true), Start::Menu);
        assert_eq!(start(MenuMode::Visible, Timeout::Forever, 300, true), Start::Menu);
        assert_eq!(start(MenuMode::Hidden, Timeout::Secs(0), 300, false), Start::Menu);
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
