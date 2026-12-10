//! The kernel command-line editor (DESIGN.md, Kernel command-line editor).
//!
//! Two layers, both pure logic with no drawing: [`LineEditor`] is one line
//! of text with a cursor and an undo stack, and [`Editor`] is the whole
//! screen: the command line, the kernel and initrd paths behind F2, the
//! preset chips, Tab completion and the typo warnings from
//! [`cmdline`](crate::cmdline). Enter boots the edited entry once; nothing
//! is written anywhere.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::ops::Range;

use crate::cmdline::{self, Completion, Warning};
use crate::entry::{EfiPath, Entry, EntryKind};
use crate::guid::Guid;
use crate::key::Key;

/// The longest line the editor holds, in characters: far over what any
/// kernel accepts, and it bounds the undo stack's memory.
pub const MAX_LEN: usize = 8192;
/// Undo steps kept per line.
pub const UNDO_STEPS: usize = 64;

/// What a key did to a [`LineEditor`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditorAction {
    /// Nothing: the cursor is already at that end, there is nothing to
    /// delete or undo, or the line is full.
    None,
    /// Only the cursor moved.
    Moved,
    /// The text changed.
    Changed,
    /// Not a line-editing key (Tab, Enter, Esc, Up, Down, F-keys…): the
    /// caller decides.
    Unhandled,
}

/// Kinds of edits that run together into one undo step when repeated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Run {
    Typing,
    Backspace,
    Delete,
}

/// One line of text with a cursor and an undo stack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineEditor {
    buf: Vec<char>,
    /// Between characters: 0 is before the first, `buf.len()` after the last.
    cursor: usize,
    original: Vec<char>,
    /// Text and cursor before each undoable edit, oldest first.
    undo: Vec<(Vec<char>, usize)>,
    /// The kind of the last edit, while the next one may extend it: typing a
    /// word is one undo step, not one per letter. Any move ends the run.
    run: Option<Run>,
}

impl LineEditor {
    /// An editor on `text` (cut to [`MAX_LEN`]) with the cursor at its end.
    #[must_use]
    pub fn new(text: &str) -> Self {
        let buf: Vec<char> = text.chars().take(MAX_LEN).collect();
        Self { cursor: buf.len(), original: buf.clone(), buf, undo: Vec::new(), run: None }
    }

    #[must_use]
    pub fn text(&self) -> String {
        self.buf.iter().collect()
    }

    #[must_use]
    pub fn chars(&self) -> &[char] {
        &self.buf
    }

    #[must_use]
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Whether the text differs from what the editor started with.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.buf != self.original
    }

    /// Undo steps available.
    #[must_use]
    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    /// Applies a key. See DESIGN.md, Keys, for the table.
    pub fn handle(&mut self, key: Key) -> EditorAction {
        let len = self.buf.len();
        match key {
            Key::Left => self.move_to(self.cursor.saturating_sub(1)),
            Key::Right => self.move_to((self.cursor + 1).min(len)),
            Key::CtrlLeft => self.move_to(self.word_start()),
            Key::CtrlRight => self.move_to(self.word_end()),
            Key::Home | Key::Ctrl('a') => self.move_to(0),
            Key::End | Key::Ctrl('e') => self.move_to(len),
            Key::Backspace if self.cursor > 0 => self.edit(Some(Run::Backspace), self.cursor - 1..self.cursor, &[]),
            Key::Delete if self.cursor < len => self.edit(Some(Run::Delete), self.cursor..self.cursor + 1, &[]),
            Key::Backspace | Key::Delete => EditorAction::None,
            Key::Ctrl('w') => self.edit(None, self.word_start()..self.cursor, &[]),
            Key::Ctrl('k') => self.edit(None, self.cursor..len, &[]),
            Key::Ctrl('u') => self.edit(None, 0..self.cursor, &[]),
            Key::Ctrl('z') => {
                if self.undo() {
                    EditorAction::Changed
                } else {
                    EditorAction::None
                }
            }
            Key::Ctrl('r') => self.revert(),
            Key::Char(c) if !c.is_control() => self.edit(Some(Run::Typing), self.cursor..self.cursor, &[c]),
            _ => EditorAction::Unhandled,
        }
    }

    /// Moves the cursor, clamped to the line.
    pub fn set_cursor(&mut self, at: usize) -> EditorAction {
        self.move_to(at.min(self.buf.len()))
    }

    /// Replaces `range` with `text` as one undo step, leaving the cursor
    /// after the new text. Refused (returning [`EditorAction::None`]) if the
    /// line would grow past [`MAX_LEN`].
    pub fn replace(&mut self, range: Range<usize>, text: &str) -> EditorAction {
        let end = range.end.min(self.buf.len());
        let start = range.start.min(end);
        let text: Vec<char> = text.chars().collect();
        self.edit(None, start..end, &text)
    }

    /// Replaces the whole line as one undo step, cursor at the end.
    pub fn set_text(&mut self, text: &str) -> EditorAction {
        if self.buf.iter().copied().eq(text.chars()) {
            return EditorAction::None;
        }
        self.replace(0..self.buf.len(), text)
    }

    /// Goes back one step. Returns whether there was one.
    pub fn undo(&mut self) -> bool {
        let Some((buf, cursor)) = self.undo.pop() else { return false };
        self.buf = buf;
        self.cursor = cursor;
        self.run = None;
        true
    }

    /// Back to the starting text, as one step that Ctrl+Z can undo.
    pub fn revert(&mut self) -> EditorAction {
        if self.buf == self.original {
            return EditorAction::None;
        }
        self.push_undo();
        self.buf = self.original.clone();
        self.cursor = self.buf.len();
        self.run = None;
        EditorAction::Changed
    }

    fn move_to(&mut self, at: usize) -> EditorAction {
        self.run = None;
        if at == self.cursor {
            return EditorAction::None;
        }
        self.cursor = at;
        EditorAction::Moved
    }

    fn edit(&mut self, run: Option<Run>, range: Range<usize>, text: &[char]) -> EditorAction {
        if range.is_empty() && text.is_empty() {
            return EditorAction::None;
        }
        if self.buf.len() - range.len() + text.len() > MAX_LEN {
            return EditorAction::None;
        }
        if run.is_none() || run != self.run {
            self.push_undo();
        }
        self.cursor = range.start + text.len();
        self.buf.splice(range, text.iter().copied());
        self.run = run;
        EditorAction::Changed
    }

    fn push_undo(&mut self) {
        if self.undo.len() == UNDO_STEPS {
            self.undo.remove(0);
        }
        self.undo.push((self.buf.clone(), self.cursor));
    }

    /// The start of the parameter the cursor is in or just after; from the
    /// start of one, the start of the one before.
    fn word_start(&self) -> usize {
        let mut at = self.cursor;
        while at > 0 && self.buf[at - 1].is_whitespace() {
            at -= 1;
        }
        while at > 0 && !self.buf[at - 1].is_whitespace() {
            at -= 1;
        }
        at
    }

    /// The end of the parameter the cursor is in or just before; from the
    /// end of one, the end of the next.
    fn word_end(&self) -> usize {
        let mut at = self.cursor;
        while at < self.buf.len() && self.buf[at].is_whitespace() {
            at += 1;
        }
        while at < self.buf.len() && !self.buf[at].is_whitespace() {
            at += 1;
        }
        at
    }
}

/// The parts of the editor screen that take the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Field {
    /// The kernel's path (advanced, Linux only).
    Kernel,
    /// The initrds' paths, separated by spaces (advanced, Linux only).
    Initrds,
    Cmdline,
    /// The preset chips.
    Chips,
}

/// What a key did to the editor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Still editing. `changed` if a line's text changed.
    Stay { changed: bool },
    /// Boot the edited entry, once.
    Boot,
    /// Save the command line for later boots (Ctrl+S), then boot.
    Save,
    /// Throw the edits away and go back to the menu.
    Cancel,
}

const STAY: Outcome = Outcome::Stay { changed: false };

/// Shown for Ctrl+S where nothing can be saved: on a snapshot.
pub const NO_SAVE: &str = "A snapshot's command line cannot be saved; Enter boots this line once.";
/// Shown for Ctrl+S with the kernel or initrd paths edited.
pub const NO_SAVE_PATHS: &str =
    "Only the command line can be saved: Ctrl+R reverts the paths, or Enter boots everything once.";
/// Shown for Ctrl+O on an entry without a saved command line.
pub const NO_ORIGINAL: &str = "This entry has no saved command line; this is its own.";
/// Shown for Ctrl+O, which puts the entry's own command line back.
pub const ORIGINAL: &str = "The entry's own command line: Ctrl+S saves it, which forgets the saved one.";
/// Shown for the first Esc when there are edits to lose.
pub const DISCARD: &str = "Esc again throws the edits away; Enter boots them.";
/// Shown for F2 on a Unified Kernel Image.
pub const UKI_PATHS: &str =
    "A Unified Kernel Image carries its kernel and initrd inside: only its command line changes.";

/// The editor screen for one entry.
#[derive(Debug, Clone)]
pub struct Editor {
    /// The entry's index in the menu.
    index: usize,
    title: String,
    linux: bool,
    /// The kernel or UKI, for the header.
    path: String,
    cmdline: LineEditor,
    kernel: LineEditor,
    initrds: LineEditor,
    advanced: bool,
    focus: Field,
    presets: Vec<String>,
    chip: usize,
    partitions: Option<Vec<Guid>>,
    warnings: Vec<Warning>,
    message: Option<String>,
    /// Characters per screen row, for Up and Down in wrapped lines.
    width: usize,
    /// The prefix whose completions the message lists: Tab again moves on.
    listed: Option<String>,
    /// Esc was pressed with edits on screen: another Esc discards them. A
    /// serial terminal's unrecognised escape sequence (Home, say) arrives as
    /// a lone Esc, which must not lose the user's work.
    discarding: bool,
    /// Ctrl+S may save the command line (not on a snapshot).
    can_save: bool,
    /// The entry's own command line, when a saved one replaced it: Ctrl+O
    /// brings it back.
    original: Option<String>,
}

impl Editor {
    /// The editor for `entry`, the menu's entry `index`, or `None` if its
    /// kind has no command line to edit (only Linux and UKIs do).
    #[must_use]
    pub fn open(index: usize, entry: &Entry, presets: &[String], partitions: Option<Vec<Guid>>) -> Option<Self> {
        let (linux, path, cmdline, kernel, initrds) = match &entry.kind {
            EntryKind::Linux { kernel, initrds, cmdline, .. } => {
                let initrds: Vec<&str> = initrds.iter().map(EfiPath::as_str).collect();
                (true, kernel.to_string(), cmdline.as_str(), kernel.as_str(), initrds.join(" "))
            }
            EntryKind::Uki { path, cmdline, embedded_cmdline, .. } => {
                let line = cmdline.as_deref().or(embedded_cmdline.as_deref()).unwrap_or_default();
                (false, path.to_string(), line, "", String::new())
            }
            _ => return None,
        };
        let mut editor = Self {
            index,
            title: entry.title.clone(),
            linux,
            path,
            cmdline: LineEditor::new(cmdline),
            kernel: LineEditor::new(kernel),
            initrds: LineEditor::new(&initrds),
            advanced: false,
            focus: Field::Cmdline,
            presets: presets.to_vec(),
            chip: 0,
            partitions,
            warnings: Vec::new(),
            message: None,
            width: 76,
            listed: None,
            discarding: false,
            can_save: false,
            original: None,
        };
        editor.recheck();
        Some(editor)
    }

    /// Lets Ctrl+S save the command line; `original` is the entry's own
    /// line if a saved one replaced it, for Ctrl+O.
    pub fn allow_saving(&mut self, original: Option<String>) {
        self.can_save = true;
        self.original = original;
    }

    /// The entry's own command line, if a saved one is in use.
    #[must_use]
    pub fn original(&self) -> Option<&str> {
        self.original.as_deref()
    }

    /// The entry's index in the menu.
    #[must_use]
    pub fn index(&self) -> usize {
        self.index
    }

    #[must_use]
    pub fn title(&self) -> &str {
        &self.title
    }

    /// The kernel or UKI path the entry started with.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Whether this is a Linux entry (with kernel and initrd paths), rather than a UKI.
    #[must_use]
    pub fn is_linux(&self) -> bool {
        self.linux
    }

    /// Whether the kernel and initrd paths are shown (F2).
    #[must_use]
    pub fn advanced(&self) -> bool {
        self.advanced
    }

    #[must_use]
    pub fn focus(&self) -> Field {
        self.focus
    }

    /// The text of a field; the chips have none, and give the command line.
    #[must_use]
    pub fn line(&self, field: Field) -> &LineEditor {
        match field {
            Field::Kernel => &self.kernel,
            Field::Initrds => &self.initrds,
            Field::Cmdline | Field::Chips => &self.cmdline,
        }
    }

    #[must_use]
    pub fn presets(&self) -> &[String] {
        &self.presets
    }

    /// The chip that Space toggles while the chips have focus.
    #[must_use]
    pub fn chip(&self) -> usize {
        self.chip
    }

    /// Whether preset `index` is on the command line.
    #[must_use]
    pub fn chip_on(&self, index: usize) -> bool {
        let Some(preset) = self.presets.get(index) else { return false };
        let line = self.cmdline.chars();
        cmdline::tokens(line).into_iter().any(|t| line[t].iter().copied().eq(preset.chars()))
    }

    /// The command line's warnings, as of the last change.
    #[must_use]
    pub fn warnings(&self) -> &[Warning] {
        &self.warnings
    }

    /// A one-line note for the user: completions, or why a key did nothing.
    #[must_use]
    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    /// Whether anything differs from the entry as it was opened.
    #[must_use]
    pub fn is_modified(&self) -> bool {
        self.cmdline.is_modified() || self.kernel.is_modified() || self.initrds.is_modified()
    }

    /// Tells the editor how many characters a screen row holds.
    pub fn set_width(&mut self, width: usize) {
        self.width = width.max(1);
    }

    /// Where the menu reopens an editor it kept: on the command line.
    pub fn reopen(&mut self) {
        self.focus = Field::Cmdline;
        self.message = None;
        self.listed = None;
        self.discarding = false;
    }

    pub fn handle(&mut self, key: Key) -> Outcome {
        self.message = None;
        let discarding = core::mem::take(&mut self.discarding);
        match key {
            Key::Escape if discarding || !self.is_modified() => return Outcome::Cancel,
            Key::Escape => {
                self.discarding = true;
                self.message = Some(DISCARD.into());
                return STAY;
            }
            Key::Enter | Key::Function(10) => {
                if self.linux && self.kernel.text().trim().is_empty() {
                    self.message = Some("The kernel path is empty.".into());
                    return STAY;
                }
                return Outcome::Boot;
            }
            Key::Ctrl('s') => {
                if !self.can_save {
                    self.message = Some(NO_SAVE.into());
                    return STAY;
                }
                if self.kernel.is_modified() || self.initrds.is_modified() {
                    self.message = Some(NO_SAVE_PATHS.into());
                    return STAY;
                }
                return Outcome::Save;
            }
            Key::Ctrl('o') => {
                let Some(original) = self.original.clone() else {
                    self.message = Some(NO_ORIGINAL.into());
                    return STAY;
                };
                let changed = self.cmdline.set_text(&original) == EditorAction::Changed;
                self.focus = Field::Cmdline;
                let outcome = self.changed(changed);
                self.message = Some(ORIGINAL.into());
                return outcome;
            }
            // Ctrl+P too: serial terminals send F2 in ways not every
            // firmware decodes, but a control code always gets through.
            Key::Function(2) | Key::Ctrl('p') => {
                if !self.linux {
                    self.message = Some(UKI_PATHS.into());
                    return STAY;
                }
                self.advanced = !self.advanced;
                if !self.advanced && matches!(self.focus, Field::Kernel | Field::Initrds) {
                    self.focus = Field::Cmdline;
                }
                return STAY;
            }
            Key::Ctrl('r') => {
                let mut changed = false;
                for line in [&mut self.cmdline, &mut self.kernel, &mut self.initrds] {
                    changed |= line.revert() == EditorAction::Changed;
                }
                return self.changed(changed);
            }
            _ => {}
        }
        match self.focus {
            Field::Chips => self.chips_key(key),
            field => self.text_key(field, key),
        }
    }

    /// The entry with the edits applied, for booting.
    #[must_use]
    pub fn apply(&self, entry: &Entry) -> Entry {
        let mut out = entry.clone();
        let edited = self.cmdline.text().trim().to_string();
        match &mut out.kind {
            EntryKind::Linux { kernel, initrds, cmdline, .. } => {
                if self.cmdline.is_modified() {
                    *cmdline = edited;
                }
                if self.kernel.is_modified() {
                    *kernel = EfiPath::from_bls(self.kernel.text().trim());
                }
                if self.initrds.is_modified() {
                    *initrds = self.initrds.text().split_whitespace().map(EfiPath::from_bls).collect();
                }
            }
            EntryKind::Uki { cmdline, .. } if self.cmdline.is_modified() => *cmdline = Some(edited),
            _ => {}
        }
        out
    }

    /// The fields Up and Down move through, top to bottom.
    fn fields(&self) -> Vec<Field> {
        let mut fields = Vec::with_capacity(4);
        if self.advanced {
            fields.extend([Field::Kernel, Field::Initrds]);
        }
        fields.push(Field::Cmdline);
        if !self.presets.is_empty() {
            fields.push(Field::Chips);
        }
        fields
    }

    /// Moves the focus `step` fields down (or up, if negative).
    fn move_focus(&mut self, step: isize) -> bool {
        let fields = self.fields();
        let at = fields.iter().position(|&f| f == self.focus).unwrap_or(0);
        match at.checked_add_signed(step).and_then(|i| fields.get(i)) {
            Some(&field) => {
                self.focus = field;
                true
            }
            None => false,
        }
    }

    fn line_mut(&mut self, field: Field) -> &mut LineEditor {
        match field {
            Field::Kernel => &mut self.kernel,
            Field::Initrds => &mut self.initrds,
            Field::Cmdline | Field::Chips => &mut self.cmdline,
        }
    }

    fn text_key(&mut self, field: Field, key: Key) -> Outcome {
        let width = self.width;
        match key {
            Key::Up | Key::Down => {
                let line = self.line_mut(field);
                let (row, last) = (line.cursor() / width, line.chars().len() / width);
                if key == Key::Up && row > 0 {
                    line.set_cursor(line.cursor() - width);
                } else if key == Key::Down && row < last {
                    line.set_cursor(line.cursor() + width);
                } else {
                    self.move_focus(if key == Key::Up { -1 } else { 1 });
                }
                STAY
            }
            Key::Tab if field == Field::Cmdline => self.complete(),
            Key::Tab => {
                self.move_focus(1);
                STAY
            }
            _ => {
                let action = self.line_mut(field).handle(key);
                self.changed(action == EditorAction::Changed)
            }
        }
    }

    fn chips_key(&mut self, key: Key) -> Outcome {
        let last = self.presets.len().saturating_sub(1);
        match key {
            Key::Left => self.chip = self.chip.saturating_sub(1),
            Key::Right => self.chip = (self.chip + 1).min(last),
            Key::Home => self.chip = 0,
            Key::End => self.chip = last,
            Key::Up | Key::Tab => self.focus = Field::Cmdline,
            Key::Char(' ') => return self.toggle_chip(self.chip),
            Key::Ctrl('z') => {
                let undone = self.cmdline.undo();
                return self.changed(undone);
            }
            _ => {}
        }
        STAY
    }

    /// Adds preset `index` to the command line, or removes it if it is
    /// there. Turning on `key=value` also removes the other presets with
    /// that key, which would contradict it (rescue versus emergency).
    fn toggle_chip(&mut self, index: usize) -> Outcome {
        let Some(preset) = self.presets.get(index).cloned() else { return STAY };
        let line = self.cmdline.chars();
        let tokens: Vec<String> = cmdline::tokens(line).into_iter().map(|t| line[t].iter().collect()).collect();
        let on = tokens.contains(&preset);
        let preset_chars: Vec<char> = preset.chars().collect();
        let key = preset.contains('=').then(|| cmdline::normalize(&cmdline::key(&preset_chars)));
        let clashes = |token: &String| {
            key.as_ref().is_some_and(|key| {
                self.presets.iter().any(|other| {
                    *other == *token && other.contains('=') && {
                        let other: Vec<char> = other.chars().collect();
                        cmdline::normalize(&cmdline::key(&other)) == *key
                    }
                })
            })
        };
        let mut kept: Vec<&str> =
            tokens.iter().filter(|t| **t != preset && (on || !clashes(t))).map(String::as_str).collect();
        if !on {
            // Before a `--`, after which parameters go to init.
            let at = kept.iter().position(|t| *t == "--").unwrap_or(kept.len());
            kept.insert(at, &preset);
        }
        let text = kept.join(" ");
        let action = self.cmdline.set_text(&text);
        self.changed(action == EditorAction::Changed)
    }

    /// Tab on the command line: complete the parameter name before the
    /// cursor, list the candidates, or move on to the chips.
    fn complete(&mut self) -> Outcome {
        let line = self.cmdline.chars();
        let cursor = self.cmdline.cursor();
        let at_end = cursor == line.len() || line[cursor].is_whitespace();
        let start = line[..cursor].iter().rposition(|c| c.is_whitespace()).map_or(0, |at| at + 1);
        let prefix: String = line[start..cursor].iter().collect();
        let completion =
            if at_end && !prefix.contains(['=', '"']) { cmdline::complete(&prefix) } else { Completion::None };
        match completion {
            Completion::Extend(text) => {
                let action = self.cmdline.replace(cursor..cursor, &text);
                self.changed(action == EditorAction::Changed)
            }
            Completion::Ambiguous(names) if self.listed.as_deref() != Some(prefix.as_str()) => {
                self.message = Some(names.join("  "));
                self.listed = Some(prefix);
                STAY
            }
            _ => {
                self.listed = None;
                if !self.move_focus(1) && self.presets.is_empty() {
                    self.message = Some("Nothing to complete.".into());
                }
                STAY
            }
        }
    }

    fn changed(&mut self, changed: bool) -> Outcome {
        if changed {
            self.listed = None;
            self.recheck();
        }
        Outcome::Stay { changed }
    }

    fn recheck(&mut self) {
        let cx = cmdline::Context { partitions: self.partitions.as_deref() };
        self.warnings = cmdline::check(self.cmdline.chars(), &cx);
    }
}

/// The warnings on one line, for the log and the test events.
#[must_use]
pub fn describe(warnings: &[Warning]) -> String {
    match warnings.len() {
        0 => "none".into(),
        n => format!("{n}: {}", warnings.iter().map(|w| w.message.as_str()).collect::<Vec<_>>().join(" | ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{Origin, VolumeRef};
    use alloc::vec;

    fn keys(editor: &mut LineEditor, keys: &[Key]) {
        for &key in keys {
            editor.handle(key);
        }
    }

    fn typed(editor: &mut LineEditor, text: &str) {
        for c in text.chars() {
            editor.handle(Key::Char(c));
        }
    }

    #[test]
    fn starts_at_the_end_and_moves() {
        let mut e = LineEditor::new("root=x rw");
        assert_eq!(e.cursor(), 9);
        assert_eq!(e.handle(Key::Right), EditorAction::None);
        assert_eq!(e.handle(Key::Left), EditorAction::Moved);
        assert_eq!(e.cursor(), 8);
        assert_eq!(e.handle(Key::Home), EditorAction::Moved);
        assert_eq!(e.handle(Key::Left), EditorAction::None);
        assert_eq!(e.handle(Key::Ctrl('e')), EditorAction::Moved);
        assert_eq!(e.cursor(), 9);
        assert_eq!(e.handle(Key::Ctrl('a')), EditorAction::Moved);
        assert_eq!(e.cursor(), 0);
        assert!(!e.is_modified());
    }

    #[test]
    fn moves_by_parameter() {
        let mut e = LineEditor::new("root=x  rw quiet");
        e.handle(Key::CtrlLeft);
        assert_eq!(e.cursor(), 11, "start of `quiet`");
        e.handle(Key::CtrlLeft);
        assert_eq!(e.cursor(), 8, "start of `rw`");
        e.handle(Key::CtrlLeft);
        assert_eq!(e.cursor(), 0);
        e.handle(Key::CtrlRight);
        assert_eq!(e.cursor(), 6, "end of `root=x`");
        e.handle(Key::CtrlRight);
        assert_eq!(e.cursor(), 10, "end of `rw`");
        e.handle(Key::Left);
        e.handle(Key::CtrlRight);
        assert_eq!(e.cursor(), 10, "inside a parameter: its end");
        e.handle(Key::CtrlRight);
        e.handle(Key::CtrlRight);
        assert_eq!(e.cursor(), 16);
    }

    #[test]
    fn types_and_deletes() {
        let mut e = LineEditor::new("rot=x");
        keys(&mut e, &[Key::Home, Key::Right, Key::Right]);
        assert_eq!(e.handle(Key::Char('o')), EditorAction::Changed);
        assert_eq!(e.text(), "root=x");
        assert_eq!(e.cursor(), 3);
        keys(&mut e, &[Key::End, Key::Backspace]);
        assert_eq!(e.text(), "root=");
        keys(&mut e, &[Key::Home, Key::Delete]);
        assert_eq!(e.text(), "oot=");
        assert_eq!(e.cursor(), 0);
        assert_eq!(e.handle(Key::Backspace), EditorAction::None);
        keys(&mut e, &[Key::End]);
        assert_eq!(e.handle(Key::Delete), EditorAction::None);
        assert!(e.is_modified());
    }

    #[test]
    fn deletes_words_and_to_the_ends() {
        let mut e = LineEditor::new("root=x rw quiet ");
        e.handle(Key::Ctrl('w'));
        assert_eq!(e.text(), "root=x rw ");
        e.handle(Key::Ctrl('w'));
        assert_eq!(e.text(), "root=x ");
        keys(&mut e, &[Key::Home, Key::Right, Key::Right, Key::Ctrl('k')]);
        assert_eq!(e.text(), "ro");
        typed(&mut e, "ot=y quiet");
        keys(&mut e, &[Key::CtrlLeft, Key::Ctrl('u')]);
        assert_eq!(e.text(), "quiet");
        assert_eq!(e.cursor(), 0);
        assert_eq!(e.handle(Key::Ctrl('u')), EditorAction::None);
    }

    #[test]
    fn undo_groups_typing_and_reverts() {
        let mut e = LineEditor::new("quiet");
        typed(&mut e, " rw");
        e.handle(Key::Backspace);
        e.handle(Key::Backspace);
        assert_eq!(e.text(), "quiet ");
        e.handle(Key::Ctrl('z'));
        assert_eq!(e.text(), "quiet rw", "both backspaces are one step");
        e.handle(Key::Ctrl('z'));
        assert_eq!(e.text(), "quiet", "the typed run is one step");
        assert_eq!(e.cursor(), 5);
        assert_eq!(e.handle(Key::Ctrl('z')), EditorAction::None);

        typed(&mut e, " a");
        e.handle(Key::Left);
        typed(&mut e, "b");
        assert_eq!(e.text(), "quiet ba");
        e.handle(Key::Ctrl('z'));
        assert_eq!(e.text(), "quiet a", "a move ends the run");

        assert_eq!(e.handle(Key::Ctrl('r')), EditorAction::Changed);
        assert_eq!(e.text(), "quiet");
        assert!(!e.is_modified());
        assert_eq!(e.handle(Key::Ctrl('r')), EditorAction::None);
        e.handle(Key::Ctrl('z'));
        assert_eq!(e.text(), "quiet a", "a revert can be undone");
    }

    #[test]
    fn undo_keeps_the_last_64_steps() {
        let mut e = LineEditor::new("");
        for _ in 0..100 {
            e.handle(Key::Char('x'));
            e.handle(Key::Left);
            e.handle(Key::Right);
        }
        assert_eq!(e.undo_depth(), UNDO_STEPS);
        while e.undo() {}
        assert_eq!(e.text(), "x".repeat(100 - UNDO_STEPS));
    }

    #[test]
    fn refuses_to_grow_past_the_limit() {
        let mut e = LineEditor::new(&"x".repeat(MAX_LEN + 10));
        assert_eq!(e.chars().len(), MAX_LEN);
        assert_eq!(e.handle(Key::Char('y')), EditorAction::None);
        assert_eq!(e.replace(0..0, "y"), EditorAction::None);
        assert_eq!(e.handle(Key::Backspace), EditorAction::Changed);
        assert_eq!(e.handle(Key::Char('y')), EditorAction::Changed);
    }

    #[test]
    fn other_keys_are_for_the_caller() {
        let mut e = LineEditor::new("x");
        for key in [Key::Tab, Key::Enter, Key::Escape, Key::Up, Key::Function(2), Key::Ctrl('s'), Key::Other] {
            assert_eq!(e.handle(key), EditorAction::Unhandled, "{key:?}");
        }
        assert_eq!(e.text(), "x");
    }

    /// A small deterministic generator, so the property tests need no crate.
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            // xorshift64*
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
        }

        fn below(&mut self, n: usize) -> usize {
            (self.next() % n as u64) as usize
        }

        fn key(&mut self) -> Key {
            const KEYS: &[Key] = &[
                Key::Left,
                Key::Right,
                Key::CtrlLeft,
                Key::CtrlRight,
                Key::Home,
                Key::End,
                Key::Up,
                Key::Down,
                Key::Tab,
                Key::Backspace,
                Key::Delete,
                Key::Ctrl('a'),
                Key::Ctrl('e'),
                Key::Ctrl('w'),
                Key::Ctrl('k'),
                Key::Ctrl('u'),
                Key::Ctrl('z'),
                Key::Ctrl('r'),
                Key::Ctrl('s'),
                Key::Function(2),
                Key::Ctrl('p'),
                Key::Char(' '),
                Key::Char('='),
                Key::Char('"'),
            ];
            const CHARS: &[char] = &['a', 'e', 'o', 'r', 't', 'x', '0', '1', '.', '-', '_', '/', ' ', 'é'];
            match self.below(3) {
                0 => KEYS[self.below(KEYS.len())],
                _ => Key::Char(CHARS[self.below(CHARS.len())]),
            }
        }
    }

    #[test]
    fn property_cursor_stays_in_bounds() {
        let mut rng = Rng(0x00c0_ffee_ca7c_0de0);
        for round in 0..300 {
            let start: String = (0..rng.below(40)).map(|_| char::from(b'a' + rng.below(26) as u8)).collect();
            let mut e = LineEditor::new(&start);
            let mut changes = 0;
            for _ in 0..200 {
                let before = e.text();
                let action = e.handle(rng.key());
                assert!(e.cursor() <= e.chars().len(), "round {round}");
                assert!(e.chars().len() <= MAX_LEN);
                assert!(e.undo_depth() <= UNDO_STEPS);
                if action != EditorAction::Changed {
                    assert_eq!(e.text(), before, "round {round}: {action:?} changed the text");
                } else {
                    changes += 1;
                }
            }
            // Undo all the way back, while the stack reaches that far.
            if changes < UNDO_STEPS {
                while e.undo() {}
                assert_eq!(e.text(), start, "round {round}");
            }
        }
    }

    fn linux(cmdline: &str) -> Entry {
        let kind = EntryKind::Linux {
            volume: VolumeRef::Esp,
            kernel: EfiPath::from_bls("/vmlinuz-linux"),
            initrds: vec![EfiPath::from_bls("/intel-ucode.img"), EfiPath::from_bls("/initramfs-linux.img")],
            cmdline: cmdline.into(),
            legacy_initrd: false,
        };
        Entry::new("arch", "Arch Linux", kind, Origin::Config)
    }

    fn uki(cmdline: Option<&str>, embedded: Option<&str>) -> Entry {
        let kind = EntryKind::Uki {
            volume: VolumeRef::Esp,
            path: EfiPath::from_bls("/EFI/Linux/arch.efi"),
            cmdline: cmdline.map(Into::into),
            embedded_cmdline: embedded.map(Into::into),
        };
        Entry::new("arch.efi", "Arch Linux (UKI)", kind, Origin::Uki)
    }

    fn presets() -> Vec<String> {
        ["nomodeset", "systemd.unit=rescue.target", "systemd.unit=emergency.target"].map(String::from).to_vec()
    }

    fn open(entry: &Entry) -> Editor {
        Editor::open(3, entry, &presets(), None).unwrap()
    }

    fn press(editor: &mut Editor, keys: &[Key]) -> Outcome {
        let mut last = STAY;
        for &key in keys {
            last = editor.handle(key);
        }
        last
    }

    fn cmdline_of(entry: &Entry) -> &str {
        match &entry.kind {
            EntryKind::Linux { cmdline, .. } => cmdline,
            EntryKind::Uki { cmdline, .. } => cmdline.as_deref().unwrap_or("<embedded>"),
            _ => unreachable!(),
        }
    }

    #[test]
    fn only_linux_and_ukis_are_editable() {
        let efi = Entry::new(
            "w",
            "W",
            EntryKind::Efi { volume: VolumeRef::Auto, path: EfiPath::from_bls("/x.efi"), args: None },
            Origin::Auto,
        );
        assert!(Editor::open(0, &efi, &[], None).is_none());
        assert!(Editor::open(0, &Entry::new("r", "R", EntryKind::Reboot, Origin::Builtin), &[], None).is_none());
        let e = open(&linux("root=x"));
        assert_eq!((e.index(), e.title(), e.path(), e.is_linux()), (3, "Arch Linux", r"\vmlinuz-linux", true));
        assert_eq!(e.line(Field::Initrds).text(), r"\intel-ucode.img \initramfs-linux.img");
        let e = open(&uki(None, Some("root=embedded")));
        assert_eq!(e.line(Field::Cmdline).text(), "root=embedded");
        assert!(!e.is_linux());
        assert_eq!(open(&uki(Some("root=mine"), Some("root=embedded"))).line(Field::Cmdline).text(), "root=mine");
    }

    #[test]
    fn enter_boots_the_edit_and_esc_cancels() {
        let entry = linux("root=x rw");
        let mut e = open(&entry);
        assert_eq!(press(&mut e, &[Key::Backspace, Key::Char('o')]), Outcome::Stay { changed: true });
        assert_eq!(e.handle(Key::Enter), Outcome::Boot);
        let booted = e.apply(&entry);
        assert_eq!(cmdline_of(&booted), "root=x ro");
        assert_eq!(booted.id, entry.id);
        assert_eq!(e.handle(Key::Function(10)), Outcome::Boot);
        // With edits, the first Esc only warns; a second one discards.
        assert_eq!(e.handle(Key::Escape), STAY);
        assert_eq!(e.message(), Some(DISCARD));
        assert_eq!(e.handle(Key::Escape), Outcome::Cancel);
        // Any other key in between starts over.
        press(&mut e, &[Key::Escape, Key::Char('[')]);
        assert_eq!(e.line(Field::Cmdline).text(), "root=x ro[");
        assert_eq!(e.handle(Key::Escape), STAY);
        // Without edits, one Esc is enough.
        let mut e = open(&entry);
        assert_eq!(e.handle(Key::Escape), Outcome::Cancel);
        press(&mut e, &[Key::Char('x'), Key::Backspace]);
        assert_eq!(e.handle(Key::Escape), Outcome::Cancel, "edits undone by hand count as none");
    }

    #[test]
    fn unchanged_lines_keep_the_entry_as_it_was() {
        let entry = uki(None, Some("root=embedded"));
        let e = open(&entry);
        assert_eq!(e.apply(&entry), entry, "the UKI keeps using its embedded line");
        let mut e = open(&entry);
        press(&mut e, &[Key::Char(' '), Key::Char('x')]);
        assert_eq!(cmdline_of(&e.apply(&entry)), "root=embedded x");
        let entry = linux("  spaced  ");
        let mut e = open(&entry);
        assert_eq!(e.apply(&entry), entry);
        press(&mut e, &[Key::Char('x'), Key::Char(' ')]);
        assert_eq!(cmdline_of(&e.apply(&entry)), "spaced  x", "edited lines are trimmed");
    }

    #[test]
    fn warnings_follow_the_text() {
        let partitions = vec![Guid::parse("ca7c0de0-0000-4000-8000-00000000f00d").unwrap()];
        let entry = linux("root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00f rw");
        let mut e = Editor::open(0, &entry, &[], Some(partitions)).unwrap();
        assert_eq!(e.warnings().len(), 1);
        assert!(e.warnings()[0].message.contains("did you mean ca7c0de0-0000-4000-8000-00000000f00d?"));
        press(&mut e, &[Key::Left, Key::Left, Key::Left, Key::Backspace, Key::Char('d')]);
        assert!(e.warnings().is_empty(), "{}", describe(e.warnings()));
        assert_eq!(describe(e.warnings()), "none");
        assert_eq!(cmdline_of(&e.apply(&entry)), "root=PARTUUID=ca7c0de0-0000-4000-8000-00000000f00d rw");
    }

    #[test]
    fn chips_toggle_presets() {
        let entry = linux("quiet -- init-arg");
        let mut e = open(&entry);
        assert_eq!(e.handle(Key::Tab), STAY, "nothing to complete after a space-free word: to the chips");
        assert_eq!(e.focus(), Field::Chips);
        assert!(!e.chip_on(0));
        assert_eq!(e.handle(Key::Char(' ')), Outcome::Stay { changed: true });
        assert_eq!(e.line(Field::Cmdline).text(), "quiet nomodeset -- init-arg", "before `--`");
        assert!(e.chip_on(0));
        press(&mut e, &[Key::Right, Key::Char(' ')]);
        assert_eq!(e.line(Field::Cmdline).text(), "quiet nomodeset systemd.unit=rescue.target -- init-arg");
        // Emergency replaces rescue: both set systemd.unit.
        press(&mut e, &[Key::Right, Key::Char(' ')]);
        assert_eq!(e.line(Field::Cmdline).text(), "quiet nomodeset systemd.unit=emergency.target -- init-arg");
        assert!(!e.chip_on(1) && e.chip_on(2));
        press(&mut e, &[Key::Char(' ')]);
        assert_eq!(e.line(Field::Cmdline).text(), "quiet nomodeset -- init-arg");
        press(&mut e, &[Key::Home, Key::Char(' ')]);
        assert_eq!(e.line(Field::Cmdline).text(), "quiet -- init-arg");
        // Undo works from the chips; Right stops at the last chip.
        press(&mut e, &[Key::Ctrl('z')]);
        assert_eq!(e.line(Field::Cmdline).text(), "quiet nomodeset -- init-arg");
        press(&mut e, &[Key::Right, Key::Right, Key::Right, Key::Right]);
        assert_eq!(e.chip(), 2);
        assert_eq!(e.handle(Key::Up), STAY);
        assert_eq!(e.focus(), Field::Cmdline);
        // Enter boots from the chips too.
        e.handle(Key::Tab);
        assert_eq!(e.handle(Key::Enter), Outcome::Boot);
    }

    #[test]
    fn a_user_token_equal_to_another_preset_key_stays() {
        let mut e = open(&linux("systemd.unit=multi-user.target"));
        press(&mut e, &[Key::Tab, Key::Right, Key::Char(' ')]);
        assert_eq!(e.line(Field::Cmdline).text(), "systemd.unit=multi-user.target systemd.unit=rescue.target");
        assert_eq!(e.warnings().len(), 1, "the repeat is flagged instead");
    }

    #[test]
    fn tab_completes_then_lists_then_moves_on() {
        let mut e = open(&linux("quiet nomod"));
        assert_eq!(e.handle(Key::Tab), Outcome::Stay { changed: true });
        assert_eq!(e.line(Field::Cmdline).text(), "quiet nomodeset");
        assert_eq!(e.focus(), Field::Cmdline);
        typed_editor(&mut e, " roo");
        assert_eq!(e.handle(Key::Tab), Outcome::Stay { changed: true });
        assert_eq!(e.line(Field::Cmdline).text(), "quiet nomodeset root");
        assert_eq!(e.handle(Key::Tab), STAY);
        assert!(e.message().is_some_and(|m| m.contains("root=") && m.contains("rootwait")), "{:?}", e.message());
        assert_eq!(e.focus(), Field::Cmdline);
        assert_eq!(e.handle(Key::Tab), STAY);
        assert_eq!(e.focus(), Field::Chips, "a second Tab on the same list moves on");
        assert_eq!(e.message(), None);
        // In the middle of a word, or after `=`: no completion.
        let mut e = open(&linux("root=x"));
        e.handle(Key::Tab);
        assert_eq!(e.focus(), Field::Chips);
        let mut e = Editor::open(0, &linux("nomod rw"), &[], None).unwrap();
        press(&mut e, &[Key::Home, Key::Right, Key::Tab]);
        assert_eq!(e.line(Field::Cmdline).text(), "nomod rw");
        assert_eq!(e.message(), Some("Nothing to complete."));
    }

    fn typed_editor(editor: &mut Editor, text: &str) {
        for c in text.chars() {
            editor.handle(Key::Char(c));
        }
    }

    #[test]
    fn advanced_edits_the_paths() {
        let entry = linux("root=x");
        let mut e = open(&entry);
        assert_eq!(e.handle(Key::Up), STAY);
        assert_eq!(e.focus(), Field::Cmdline, "nothing above without F2");
        e.handle(Key::Function(2));
        assert!(e.advanced());
        press(&mut e, &[Key::Up, Key::Up]);
        assert_eq!(e.focus(), Field::Kernel);
        press(&mut e, &[Key::Ctrl('u')]);
        typed_editor(&mut e, "/EFI/arch/vmlinuz");
        press(&mut e, &[Key::Tab]);
        assert_eq!(e.focus(), Field::Initrds);
        press(&mut e, &[Key::CtrlLeft, Key::Ctrl('k')]);
        let booted = e.apply(&entry);
        let EntryKind::Linux { kernel, initrds, cmdline, .. } = &booted.kind else { unreachable!() };
        assert_eq!(kernel.as_str(), r"\EFI\arch\vmlinuz");
        assert_eq!(initrds, &[EfiPath::from_bls("/intel-ucode.img")]);
        assert_eq!(cmdline, "root=x");
        // An empty kernel cannot boot.
        press(&mut e, &[Key::Up, Key::Ctrl('u')]);
        assert_eq!(e.handle(Key::Enter), STAY);
        assert_eq!(e.message(), Some("The kernel path is empty."));
        // Ctrl+R reverts every field; Ctrl+P, like F2, hides the paths.
        press(&mut e, &[Key::Ctrl('r')]);
        assert!(!e.is_modified());
        e.handle(Key::Ctrl('p'));
        assert!(!e.advanced());
        assert_eq!(e.focus(), Field::Cmdline);
    }

    #[test]
    fn ukis_have_no_paths_to_edit() {
        let mut e = open(&uki(None, Some("x")));
        e.handle(Key::Function(2));
        assert!(!e.advanced());
        assert_eq!(e.message(), Some(UKI_PATHS));
        e.handle(Key::Left);
        assert_eq!(e.message(), None, "any key clears the message");
    }

    #[test]
    fn saving() {
        // Not allowed (a snapshot): Ctrl+S explains.
        let mut e = open(&linux("root=/dev/sda2 quiet"));
        assert_eq!(e.handle(Key::Ctrl('s')), STAY);
        assert_eq!(e.message(), Some(NO_SAVE));

        let mut e = open(&linux("root=/dev/sda2 quiet"));
        e.allow_saving(None);
        assert_eq!(e.handle(Key::Ctrl('o')), STAY);
        assert_eq!(e.message(), Some(NO_ORIGINAL));
        // Edited paths cannot be saved.
        press(&mut e, &[Key::Function(2), Key::Up, Key::Up, Key::Char('x')]);
        assert_eq!(e.handle(Key::Ctrl('s')), STAY);
        assert_eq!(e.message(), Some(NO_SAVE_PATHS));
        e.handle(Key::Ctrl('z'));
        assert_eq!(e.handle(Key::Ctrl('s')), Outcome::Save);

        // A saved line is in use: Ctrl+O brings the entry's own back, undoably.
        let mut e = open(&linux("root=/dev/sda2 quiet nomodeset"));
        e.allow_saving(Some("root=/dev/sda2 quiet".into()));
        assert_eq!(e.handle(Key::Ctrl('o')), Outcome::Stay { changed: true });
        assert_eq!(e.line(Field::Cmdline).text(), "root=/dev/sda2 quiet");
        assert_eq!(e.message(), Some(ORIGINAL));
        e.handle(Key::Ctrl('z'));
        assert_eq!(e.line(Field::Cmdline).text(), "root=/dev/sda2 quiet nomodeset");
    }

    #[test]
    fn up_and_down_move_through_wrapped_rows() {
        let mut e = open(&linux(&"x".repeat(25)));
        e.set_width(10);
        assert_eq!(e.line(Field::Cmdline).cursor(), 25);
        e.handle(Key::Up);
        assert_eq!(e.line(Field::Cmdline).cursor(), 15);
        e.handle(Key::Up);
        e.handle(Key::Up);
        assert_eq!(e.line(Field::Cmdline).cursor(), 5);
        assert_eq!(e.focus(), Field::Cmdline);
        e.handle(Key::Down);
        e.handle(Key::Down);
        assert_eq!(e.line(Field::Cmdline).cursor(), 25);
        e.handle(Key::Down);
        assert_eq!(e.focus(), Field::Chips);
        e.reopen();
        assert_eq!(e.focus(), Field::Cmdline);
    }

    #[test]
    fn property_editor_state_stays_consistent() {
        let mut rng = Rng(0x5eed_0000_0000_0003);
        for round in 0..60 {
            let entry = if round % 3 == 0 { uki(None, Some("root=x quiet")) } else { linux("root=x rw quiet") };
            let mut e = open(&entry);
            e.set_width(1 + rng.below(30));
            for _ in 0..120 {
                if matches!(e.handle(rng.key()), Outcome::Cancel | Outcome::Boot) {
                    continue;
                }
                assert!(e.chip() < e.presets().len());
                assert!(e.advanced() || matches!(e.focus(), Field::Cmdline | Field::Chips));
                for field in [Field::Kernel, Field::Initrds, Field::Cmdline] {
                    let line = e.line(field);
                    assert!(line.cursor() <= line.chars().len());
                }
                let len = e.line(Field::Cmdline).chars().len();
                for warning in e.warnings() {
                    for span in &warning.spans {
                        assert!(span.start <= span.end && span.end <= len, "round {round}: {span:?} past {len}");
                    }
                }
                let _ = e.apply(&entry);
            }
        }
    }
}
