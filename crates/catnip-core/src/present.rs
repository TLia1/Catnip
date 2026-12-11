//! What the screens say, shared by the text-mode UI and the graphical one,
//! so that both show the same hints, descriptions and editor layout.
//!
//! Text comes in runs tagged with a [`Tone`] (what it is, not which colour
//! it is): the text UI maps tones to the console's 16 colours, the
//! graphical UI to the theme's palette. The editor, the snapshot list, the
//! log and the problem list are laid out on a grid of character cells,
//! which the graphical UI draws in the theme's mono font.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use log::Level;

use crate::cmdline::{self, Warning};
use crate::diag::{Problem, Severity};
use crate::editor::{Editor, Field};
use crate::entry::{Entry, EntryKind};
use crate::key::Action;
use crate::menu::{self, Menu, SnapshotList};
use crate::snapshot::{self, Kind, Snapshot};
use crate::text::{fit, wrap};

/// What a run of text is, which decides its colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    /// Ordinary text.
    Normal,
    /// Titles, values and anything typed.
    Strong,
    /// Paths, hints and other secondary text.
    Muted,
    /// Parameter names in the command line.
    Name,
    Warning,
    Error,
    /// A preset chip that is on.
    Good,
}

/// A run of text in one tone. `highlight` draws it inverted: the cursor,
/// the selected entry, the focused chip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seg {
    pub text: String,
    pub tone: Tone,
    pub highlight: bool,
}

/// One row of a cell grid, exactly as many characters wide as the grid.
pub type Row = Vec<Seg>;

/// Builds a [`Row`], cutting what does not fit and padding the rest.
#[derive(Debug)]
pub struct RowBuilder {
    segs: Row,
    left: usize,
}

impl RowBuilder {
    #[must_use]
    pub fn new(width: usize) -> Self {
        Self { segs: Vec::new(), left: width }
    }

    pub fn push(&mut self, text: &str, tone: Tone, highlight: bool) {
        for c in text.chars() {
            if self.left == 0 {
                return;
            }
            // Tabs and other controls would move a console's cursor.
            let c = if c.is_control() { ' ' } else { c };
            match self.segs.last_mut() {
                Some(last) if last.tone == tone && last.highlight == highlight => last.text.push(c),
                _ => self.segs.push(Seg { text: c.into(), tone, highlight }),
            }
            self.left -= 1;
        }
    }

    #[must_use]
    pub fn finish(mut self) -> Row {
        let pad: String = core::iter::repeat_n(' ', self.left).collect();
        self.push(&pad, Tone::Normal, false);
        self.segs
    }
}

/// A row holding `text` in one tone.
#[must_use]
pub fn row(width: usize, text: &str, tone: Tone) -> Row {
    let mut b = RowBuilder::new(width);
    b.push(text, tone, false);
    b.finish()
}

/// The name of the first key bound to `action`.
#[must_use]
pub fn key_name(menu: &Menu, action: Action) -> Option<String> {
    menu.bindings().keys(action).first().map(|key| key.name())
}

/// The menu's hint line, from the active bindings so it is never wrong.
#[must_use]
pub fn hints(menu: &Menu) -> String {
    let mut out = String::from(if menu.moves_sideways() { "Arrows select" } else { "Up/Down select" });
    let mut actions = alloc::vec![Action::Boot];
    if menu.can_edit() {
        actions.push(Action::Edit);
    }
    if menu.has_snapshots() {
        actions.push(Action::Snapshots);
    }
    actions.push(Action::Log);
    if !menu.problems().is_empty() {
        actions.push(Action::Problems);
    }
    for action in actions {
        if let Some(key) = key_name(menu, action) {
            out.push_str(&format!("   {key} {}", action.label()));
        }
    }
    out
}

/// The editor's hint line for the focused field.
#[must_use]
pub fn editor_hints(editor: &Editor) -> String {
    let paths = if editor.is_linux() { "  F2 paths" } else { "" };
    match editor.focus() {
        Field::Chips => "Space on/off  Left/Right choose  Up back  Enter boot  Esc cancel".into(),
        Field::Cmdline => {
            format!("Enter boot  Ctrl+S save  Esc cancel  Tab complete{paths}  Ctrl+Z undo  Ctrl+R revert")
        }
        Field::Kernel | Field::Initrds => {
            format!("Enter boot  Esc cancel  Tab next{paths}  Ctrl+Z undo  Ctrl+R revert")
        }
    }
}

/// The note after an entry's title: `edited` when a saved command line
/// is in use, and how many snapshots it has: `edited, 3 snapshots`.
#[must_use]
pub fn note(entry: &Entry) -> Option<String> {
    let edited = entry.original_cmdline.is_some().then_some(String::from("edited"));
    let snapshots = match entry.snapshots.len() {
        0 => None,
        1 => Some("1 snapshot".into()),
        n => Some(format!("{n} snapshots")),
    };
    match (edited, snapshots) {
        (Some(a), Some(b)) => Some(format!("{a}, {b}")),
        (a, b) => a.or(b),
    }
}

/// One line about an entry: what it will load, and with which arguments.
#[must_use]
pub fn describe(entry: &Entry) -> String {
    match &entry.kind {
        EntryKind::Linux { kernel, cmdline, .. } if cmdline.is_empty() => format!("{kernel}   (no command line)"),
        EntryKind::Linux { kernel, cmdline, .. } => format!("{kernel} {cmdline}"),
        EntryKind::Uki { path, cmdline: Some(cmdline), .. } => format!("{path} {cmdline}"),
        EntryKind::Uki { path, embedded_cmdline: Some(cmdline), .. } => format!("{path} ({cmdline})"),
        EntryKind::Uki { path, .. } => format!("{path}"),
        EntryKind::Efi { path, args: Some(args), .. } => format!("{path} {args}"),
        EntryKind::Efi { path, args: None, .. } => format!("{path}"),
        EntryKind::FirmwareSetup => "Restart into the firmware setup screen".into(),
        EntryKind::Reboot => "Restart the machine".into(),
        EntryKind::Shutdown => "Power the machine off".into(),
    }
}

/// The countdown line, if the countdown runs.
#[must_use]
pub fn countdown(menu: &Menu) -> Option<String> {
    match (menu.countdown_secs(), menu.default_entry()) {
        (Some(secs), Some(entry)) => Some(format!("Booting {} in {secs} s. Press any key to stop.", entry.title)),
        _ => None,
    }
}

/// The banner over the entries, with the key that opens the problem list.
#[must_use]
pub fn banner(menu: &Menu) -> Option<(Severity, String)> {
    menu.banner().map(|(severity, text)| {
        let more = key_name(menu, Action::Problems).map(|key| format!(" ({key}: details)")).unwrap_or_default();
        (severity, format!("{text}{more}"))
    })
}

/// What the menu says when there is nothing to boot.
#[must_use]
pub fn no_entries(menu: &Menu) -> String {
    let log = key_name(menu, Action::Log).map(|key| format!(" Press {key} for the log.")).unwrap_or_default();
    format!("No boot entries found.{log}")
}

/// The problem list wrapped to `width` columns, after telling the menu how
/// far it may scroll; the lines of the page from its scroll offset.
pub fn problem_lines(menu: &mut Menu, width: usize, page: usize) -> Vec<(Tone, String)> {
    let mut lines = Vec::new();
    if menu.banner().is_some_and(|(_, text)| text.starts_with("Safe mode")) {
        let text = "Safe mode: catnip.toml could not be used, so the built-in defaults are in use.";
        lines.extend(wrap(text, width).into_iter().map(|line| (Tone::Error, line)));
        lines.push((Tone::Normal, String::new()));
    }
    for problem in menu.problems() {
        lines.extend(problem_line(problem, width));
    }
    menu.set_problems_geometry(lines.len(), page);
    let start = menu.problems_offset().min(lines.len());
    lines[start..].iter().take(page).cloned().collect()
}

fn problem_line(problem: &Problem, width: usize) -> Vec<(Tone, String)> {
    let (tone, label) = match problem.severity {
        Severity::Error => (Tone::Error, "error"),
        Severity::Warning => (Tone::Warning, "warning"),
    };
    wrap(&format!("{label}: {problem}"), width).into_iter().map(|line| (tone, line)).collect()
}

/// The log wrapped to `width` columns, after telling the menu how far it
/// may scroll; the page that ends `menu.log_offset()` lines from the newest.
pub fn log_lines(menu: &mut Menu, log: &[(Level, String)], width: usize, page: usize) -> Vec<(Tone, String)> {
    let wrapped: Vec<(Tone, String)> = log
        .iter()
        .flat_map(|(level, line)| {
            let tone = match level {
                Level::Error => Tone::Error,
                Level::Warn => Tone::Warning,
                _ => Tone::Normal,
            };
            wrap(line, width).into_iter().map(move |part| (tone, part))
        })
        .collect();
    menu.set_log_geometry(wrapped.len(), page);
    let end = wrapped.len() - menu.log_offset();
    let start = end.saturating_sub(page);
    wrapped[start..end].to_vec()
}

/// The title row of the log and problem views.
pub const LOG_TITLE: &str = "Log   Up/Down PgUp/PgDn Home/End scroll   Esc back";
pub const PROBLEMS_TITLE: &str = "Problems   Up/Down PgUp/PgDn Home/End scroll   Esc back";
/// The last line of the error dialog.
pub const ERROR_DISMISS: &str = "Press any key to return to the menu.";

/// What the password prompt says. The field itself is drawn by each UI,
/// one mask character per [`PasswordPrompt::typed`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasswordPrompt {
    pub title: String,
    /// Under the title: what the password unlocks.
    pub subtitle: String,
    pub typed: usize,
    /// Under the field: the wait after a wrong password, or how to go on.
    pub status: (Tone, String),
    pub hint: &'static str,
}

pub const PASSWORD_TITLE: &str = "Password required";
pub const PASSWORD_HINT: &str = "Enter unlock   Backspace delete   Esc back";

/// The password prompt's text, while it is open.
#[must_use]
pub fn password_prompt(menu: &Menu) -> Option<PasswordPrompt> {
    let prompt = menu.password_prompt()?;
    let what = match prompt.snapshot {
        Some(snapshot) => format!("snapshot {} of {}", snapshot.number, prompt.entry.title),
        None => prompt.entry.title.clone(),
    };
    let status = match (prompt.wait_secs, prompt.failures) {
        (0, 0) => (Tone::Muted, String::from("Type the password, then press Enter.")),
        (0, _) => (Tone::Warning, String::from("Wrong password. Try again.")),
        (secs, _) => (Tone::Error, format!("Wrong password. Wait {secs} s.")),
    };
    Some(PasswordPrompt {
        title: String::from(PASSWORD_TITLE),
        subtitle: format!("The command-line editor for {what} is locked."),
        typed: prompt.typed,
        status,
        hint: PASSWORD_HINT,
    })
}

/// The editor's rows on a grid of character cells, and which part of each
/// field is scrolled into view.
///
/// ```text
///   Edit Arch Linux                             <- row 1
///   \vmlinuz-linux
///
///   Command line                                <- F2 adds Kernel and Initrds above
///   root=PARTUUID=... rw nomodset quiet         <- keys, values, warnings coloured
///
///   [ ] nomodeset   [ ] systemd.unit=rescue.target   <- preset chips (Tab)
///
///   ! `nomodset`: did you mean `nomodeset`?     <- warnings
///                                               <- message: completions, notes
///   Enter boot  Esc cancel  Tab complete  ...   <- hints, the last row
/// ```
#[derive(Debug, Default)]
pub struct EditorLayout {
    /// First visible row of each field: kernel, initrds, command line.
    field_top: [usize; 3],
}

/// The first row of the editor's header.
const HEADER_ROW: usize = 1;

impl EditorLayout {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets the scroll positions, for an editor opened anew.
    pub fn reset(&mut self) {
        self.field_top = [0; 3];
    }

    /// The editor on a grid `width` cells wide and `height` rows tall.
    pub fn rows(&mut self, editor: &Editor, width: usize, height: usize) -> Vec<Row> {
        let height = height.max(12);
        let mut rows: Vec<Row> = (0..height).map(|_| row(width, "", Tone::Normal)).collect();
        let message_row = height - 2;
        rows[HEADER_ROW] = row(width, &format!("Edit {}", editor.title()), Tone::Strong);
        let what = if editor.is_linux() { String::new() } else { "   (Unified Kernel Image)".into() };
        rows[HEADER_ROW + 1] = row(width, &format!("{}{what}", editor.path()), Tone::Muted);

        let chips = chip_rows(editor, width);
        // Under the command line: a gap, the chips and a gap, then at
        // least one row of warnings above the message.
        let below = if chips.is_empty() { 1 } else { chips.len() + 2 } + 1;
        let mut fields = Vec::new();
        if editor.advanced() {
            fields.extend([(Field::Kernel, "Kernel"), (Field::Initrds, "Initrds, in order, separated by spaces")]);
        }
        fields.push((Field::Cmdline, "Command line"));
        let mut y = HEADER_ROW + 3;
        for (field, label) in fields {
            let focused = editor.focus() == field;
            if let Some(r) = rows.get_mut(y) {
                *r = row(width, label, if focused { Tone::Strong } else { Tone::Muted });
            }
            y += 1;
            let line = editor.line(field);
            let total = line.chars().len() / width.max(1) + 1;
            let field_height = match field {
                Field::Cmdline => total.min(message_row.saturating_sub(y + below)).max(1),
                _ => total.min(2),
            };
            let index = match field {
                Field::Kernel => 0,
                Field::Initrds => 1,
                _ => 2,
            };
            let top = menu::scroll_top(self.field_top[index], line.cursor() / width.max(1), field_height, total);
            self.field_top[index] = top;
            let tones = match field {
                Field::Cmdline => cmdline_tones(line.chars(), editor.warnings()),
                _ => alloc::vec![Tone::Strong; line.chars().len()],
            };
            let cursor = focused.then_some(line.cursor());
            for r in 0..field_height {
                if let Some(slot) = rows.get_mut(y + r) {
                    *slot = field_row(line.chars(), &tones, (top + r) * width, width, cursor);
                }
            }
            y += field_height;
        }
        y += 1;
        if !chips.is_empty() {
            for chip_row in chips {
                if let Some(slot) = rows.get_mut(y) {
                    *slot = chip_row;
                }
                y += 1;
            }
            y += 1;
        }
        let space = message_row.saturating_sub(y);
        for (offset, line) in warning_lines(editor.warnings(), width, space).into_iter().enumerate() {
            rows[y + offset] = line;
        }
        if let Some(message) = editor.message() {
            rows[message_row] = row(width, message, Tone::Strong);
        }
        rows[height - 1] = row(width, &editor_hints(editor), Tone::Muted);
        rows
    }
}

/// Tones for each character of the command line: names, values, flags, and
/// whatever a warning points at.
fn cmdline_tones(line: &[char], warnings: &[Warning]) -> Vec<Tone> {
    let mut tones = alloc::vec![Tone::Normal; line.len()];
    for token in cmdline::tokens(line) {
        let equals = line[token.clone()].iter().position(|&c| c == '=');
        for i in token.clone() {
            tones[i] = match equals {
                Some(at) if i - token.start <= at => Tone::Name,
                Some(_) => Tone::Strong,
                None => Tone::Normal,
            };
        }
    }
    for span in warnings.iter().flat_map(|w| &w.spans) {
        for tone in tones.iter_mut().take(span.end).skip(span.start) {
            *tone = Tone::Warning;
        }
    }
    tones
}

/// One row of a wrapped field from character `start`, with the cursor (if
/// it is in this field) as a highlighted cell.
fn field_row(line: &[char], tones: &[Tone], start: usize, width: usize, cursor: Option<usize>) -> Row {
    let mut b = RowBuilder::new(width);
    for (at, (&c, &tone)) in line.iter().zip(tones).enumerate().skip(start).take(width) {
        b.push(c.encode_utf8(&mut [0; 4]), tone, cursor == Some(at));
    }
    // A cursor after the last character is a blank highlighted cell.
    if let Some(at) = cursor
        && at == line.len()
        && (start..start + width).contains(&at)
    {
        b.push(" ", Tone::Strong, true);
    }
    b.finish()
}

/// The preset chips, `[x] nomodeset` when on, over as many rows as they need.
fn chip_rows(editor: &Editor, width: usize) -> Vec<Row> {
    const GAP: usize = 3;
    let mut rows = Vec::new();
    let mut current: Option<(RowBuilder, usize)> = None;
    for (index, preset) in editor.presets().iter().enumerate() {
        let on = editor.chip_on(index);
        let label = format!("[{}] {preset}", if on { 'x' } else { ' ' });
        let len = label.chars().count();
        let focused = editor.focus() == Field::Chips && editor.chip() == index;
        let tone = if on { Tone::Good } else { Tone::Normal };
        let fits = current.as_ref().is_some_and(|(_, used)| used + GAP + len <= width);
        if !fits && let Some((builder, _)) = current.take() {
            rows.push(builder.finish());
        }
        let (builder, used) = current.get_or_insert_with(|| (RowBuilder::new(width), 0));
        if *used > 0 {
            builder.push("   ", Tone::Normal, false);
            *used += GAP;
        }
        builder.push(&label, tone, focused);
        *used += len;
    }
    rows.extend(current.map(|(builder, _)| builder.finish()));
    rows
}

/// The warnings, wrapped, in at most `space` rows; the last row says how
/// many did not fit.
fn warning_lines(warnings: &[Warning], width: usize, space: usize) -> Vec<Row> {
    if space == 0 {
        return Vec::new();
    }
    if warnings.is_empty() {
        return alloc::vec![row(width, "No warnings.", Tone::Muted)];
    }
    let mut lines = Vec::new();
    for (index, warning) in warnings.iter().enumerate() {
        let wrapped = wrap(&warning.message, width.saturating_sub(2));
        if lines.len() + wrapped.len() > space {
            let left = warnings.len() - index;
            let more = format!("(+{left} more warning{})", if left == 1 { "" } else { "s" });
            lines.truncate(space - 1);
            lines.push(row(width, &more, Tone::Warning));
            return lines;
        }
        for (i, part) in wrapped.iter().enumerate() {
            let prefix = if i == 0 { "! " } else { "  " };
            lines.push(row(width, &format!("{prefix}{part}"), Tone::Warning));
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::{EfiPath, Origin, VolumeRef};
    use crate::menu::Options;

    fn linux() -> Entry {
        let kind = EntryKind::Linux {
            volume: VolumeRef::Esp,
            kernel: EfiPath::from_bls("/vmlinuz-linux"),
            initrds: alloc::vec![EfiPath::from_bls("/initramfs-linux.img")],
            cmdline: "root=/dev/sda2 nomodset quiet".into(),
            legacy_initrd: false,
        };
        Entry::new("arch", "Arch Linux", kind, Origin::Config)
    }

    fn text(row: &Row) -> String {
        row.iter().map(|s| s.text.as_str()).collect()
    }

    #[test]
    fn editor_grid() {
        let editor = Editor::open(0, &linux(), &["nomodeset".into()], None).unwrap();
        let mut layout = EditorLayout::new();
        let rows = layout.rows(&editor, 60, 20);
        assert_eq!(rows.len(), 20);
        assert!(rows.iter().all(|r| text(r).chars().count() == 60));
        assert!(text(&rows[1]).starts_with("Edit Arch Linux"));
        assert!(text(&rows[2]).starts_with("\\vmlinuz-linux"));
        assert!(text(&rows[4]).starts_with("Command line"));
        let line = &rows[5];
        assert!(text(line).starts_with("root=/dev/sda2 nomodset quiet"));
        assert_eq!((line[0].text.as_str(), line[0].tone), ("root=", Tone::Name));
        assert!(line.iter().any(|s| s.text == "nomodset" && s.tone == Tone::Warning));
        // The cursor is at the end, a highlighted blank.
        assert!(line.iter().any(|s| s.highlight && s.text == " "));
        assert!(rows.iter().any(|r| text(r).starts_with("[ ] nomodeset")));
        assert!(rows.iter().any(|r| text(r).starts_with("! `nomodset`: did you mean `nomodeset`?")));
        assert!(text(&rows[19]).starts_with("Enter boot"));
    }

    #[test]
    fn password_prompt_text() {
        let hash = crate::password::Hash::new(b"pw", b"saltsalt", 1000);
        let editor = crate::menu::EditorOptions {
            access: crate::lockdown::EditorAccess::Password(hash),
            ..crate::menu::EditorOptions::default()
        };
        let mut menu = Menu::new(alloc::vec![linux()], Options { default: Some(0), editor, ..Options::default() });
        assert!(hints(&menu).contains("E edit"), "the editor is one password away");
        assert_eq!(password_prompt(&menu), None);
        menu.on_key(crate::key::Key::Char('e'));
        let prompt = password_prompt(&menu).unwrap();
        assert_eq!(prompt.title, PASSWORD_TITLE);
        assert_eq!(prompt.subtitle, "The command-line editor for Arch Linux is locked.");
        assert_eq!(prompt.status, (Tone::Muted, "Type the password, then press Enter.".into()));
        for c in "nope".chars() {
            menu.on_key(crate::key::Key::Char(c));
        }
        assert_eq!(password_prompt(&menu).unwrap().typed, 4);
        menu.on_key(crate::key::Key::Enter);
        assert_eq!(password_prompt(&menu).unwrap().status, (Tone::Error, "Wrong password. Wait 1 s.".into()));
        menu.on_tick(1000);
        assert_eq!(password_prompt(&menu).unwrap().status, (Tone::Warning, "Wrong password. Try again.".into()));

        let off = crate::menu::EditorOptions {
            access: crate::lockdown::EditorAccess::Off(crate::lockdown::Off::Disabled),
            ..crate::menu::EditorOptions::default()
        };
        let menu = Menu::new(alloc::vec![linux()], Options { default: Some(0), editor: off, ..Options::default() });
        assert!(!hints(&menu).contains("edit"), "{}", hints(&menu));
    }

    fn snapshot_menu(count: u64) -> Menu {
        let mut text = String::from("[[group]]\nid = \"root\"\n");
        text.push_str("[[snapshot]]\ngroup = \"root\"\nnumber = 142\nkind = \"pre\"\ntitle = \"pacman -Syu\"\ndate = \"2026-12-08T21:14:00Z\"\nkernel_version = \"6.12.4-arch1-1\"\nkernel = \"/k\"\nreadonly = true\n");
        text.push_str("[[snapshot]]\ngroup = \"root\"\nnumber = 143\nkind = \"post\"\npre = 142\ndate = \"2026-12-08T21:16:00Z\"\nkernel_version = \"6.12.5-arch1-1\"\nkernel = \"/k\"\n");
        for n in 0..count {
            text.push_str(&format!(
                "[[snapshot]]\ngroup = \"root\"\nnumber = {n}\ntitle = \"timeline\"\ndate = \"2026-11-01T00:{:02}:00Z\"\nunavailable = \"no initramfs\"\n",
                n % 60
            ));
        }
        let manifest = crate::snapshot::parse(&text, "m").unwrap().manifest;
        let mut entries = alloc::vec![linux()];
        crate::snapshot::attach(&mut entries, &manifest, &[], Some(0), |_| false, &mut Vec::new());
        Menu::new(entries, Options { default: Some(0), ..Options::default() })
    }

    #[test]
    fn snapshot_grid() {
        let mut menu = snapshot_menu(1);
        assert_eq!(note(&menu.entries()[0]).as_deref(), Some("3 snapshots"));
        assert!(hints(&menu).contains("S snapshots"));
        menu.on_key(crate::key::Key::Char('s'));
        let mut layout = SnapshotLayout::new();
        let rows = layout.rows(&mut menu, 76, 12, crate::snapshot::DATE_FORMAT);
        let lines: Vec<String> = rows.iter().map(text).collect();
        assert!(lines.iter().all(|l| l.chars().count() == 76));
        assert_eq!(lines[1].trim_end(), "Snapshots of Arch Linux (3)");
        assert_eq!(lines[3].trim_end(), "Date              No.  Description                Kernel          Kind");
        assert_eq!(lines[4].trim_end(), "2026-12-08 21:14  142  pacman -Syu                6.12.4-arch1-1  [pre] post");
        assert!(rows[4].iter().all(|seg| seg.highlight), "the selected row");
        assert_eq!(lines[5].trim_end(), "2026-11-01 00:00  0    timeline                                   single");
        assert_eq!(rows[5][0].tone, Tone::Muted, "it cannot boot");
        assert_eq!(lines[10].trim_end(), "Read-only: changes vanish at reboot; keep it with `catnipctl rollback 142`");
        assert_eq!(lines[11].trim_end(), "Up/Down choose   Left/Right pre or post   Enter boot   E edit   Esc back");
        // The post: its kernel, and what booting it does.
        menu.on_key(crate::key::Key::Right);
        let lines: Vec<String> = layout.rows(&mut menu, 76, 12, "%e %b").iter().map(text).collect();
        assert_eq!(lines[4].trim_end(), "8 Dec  142  pacman -Syu                           6.12.5-arch1-1  pre [post]");
        assert_eq!(lines[10].trim_end(), "Snapshot 143 boots read-write: changes are written to it");
        // One that cannot boot says why, and offers no boot.
        menu.on_key(crate::key::Key::Down);
        let lines: Vec<String> = layout.rows(&mut menu, 76, 12, "%e %b").iter().map(text).collect();
        assert_eq!(lines[10].trim_end(), "Snapshot 0 cannot boot: no initramfs");
        assert!(!lines[11].contains("boot"), "{}", lines[11]);
    }

    #[test]
    fn snapshot_grid_scrolls_and_narrows() {
        let mut menu = snapshot_menu(30);
        menu.on_key(crate::key::Key::Char('s'));
        menu.on_key(crate::key::Key::End);
        let mut layout = SnapshotLayout::new();
        let rows = layout.rows(&mut menu, 40, 12, crate::snapshot::DATE_FORMAT);
        let lines: Vec<String> = rows.iter().map(text).collect();
        // Five rows in view, the last selected; the kernel column is gone.
        assert_eq!(lines[2].trim_end(), "  ^ 26 more");
        assert_eq!(lines[3].trim_end(), "Date              No.  De...  Kind");
        assert!(rows[8].iter().all(|seg| seg.highlight));
        assert_eq!(SnapshotLayout::height_for(2), 9);
        // Page Up moves by the five rows in view.
        menu.on_key(crate::key::Key::PageUp);
        assert_eq!(menu.snapshot_list().unwrap().row, 30 - 5);
    }

    #[test]
    fn menu_texts() {
        let menu =
            Menu::new(alloc::vec![linux()], Options { default: Some(0), timeout_ms: Some(5000), ..Options::default() });
        assert_eq!(countdown(&menu).as_deref(), Some("Booting Arch Linux in 5 s. Press any key to stop."));
        assert!(hints(&menu).contains("E edit"));
        assert_eq!(describe(&menu.entries()[0]), "\\vmlinuz-linux root=/dev/sda2 nomodset quiet");
        assert_eq!(banner(&menu), None);
    }
}

/// The snapshot list on a grid of character cells, and which rows are
/// scrolled into view.
///
/// ```text
///   Snapshots of Arch Linux (3)                                <- row 1
///
///   Date              No.  Description       Kernel          Kind
///   2026-12-08 21:14  142  pacman -Syu       6.12.4-arch1-1  [pre] post   <- selected
///   2026-12-07 10:00  140  timeline          6.12.3-arch1-1  single       <- muted: cannot boot
///
///   Read-only: changes vanish at reboot; keep it with `catnipctl rollback 142`
///   Up/Down choose   Left/Right pre or post   Enter boot   E edit   Esc back
/// ```
#[derive(Debug, Default)]
pub struct SnapshotLayout {
    /// The first row in view.
    top: usize,
}

/// The rows above the list: a gap, the title, a gap, the column names.
const SNAPSHOT_HEAD: usize = 4;
/// The rows below it: a gap, the notice, the hints.
const SNAPSHOT_FOOT: usize = 3;

impl SnapshotLayout {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Forgets the scroll position, for a list opened anew.
    pub fn reset(&mut self) {
        self.top = 0;
    }

    /// Rows a list of `rows` snapshot rows needs, all of them in view.
    #[must_use]
    pub fn height_for(rows: usize) -> usize {
        SNAPSHOT_HEAD + rows.max(1) + SNAPSHOT_FOOT
    }

    /// The open snapshot list on a grid `width` cells wide and `height`
    /// rows tall, dates in `date_format` ([`snapshot::format_date`]),
    /// after telling the menu how many rows a page holds. Empty when no
    /// list is open.
    pub fn rows(&mut self, menu: &mut Menu, width: usize, height: usize, date_format: &str) -> Vec<Row> {
        let height = height.max(SNAPSHOT_HEAD + SNAPSHOT_FOOT + 1);
        let page = height - SNAPSHOT_HEAD - SNAPSHOT_FOOT;
        menu.set_snapshots_page(page);
        let edit = menu.can_edit();
        let Some(list) = menu.snapshot_list() else { return Vec::new() };
        let mut rows: Vec<Row> = (0..height).map(|_| row(width, "", Tone::Normal)).collect();
        let count = list.parent.snapshots.len();
        rows[1] = row(width, &format!("Snapshots of {} ({count})", list.parent.title), Tone::Strong);

        let cells: Vec<Cells> = (0..list.rows.len()).map(|r| cells(&list, r, date_format)).collect();
        let widest =
            |f: fn(&Cells) -> &str, min: usize| cells.iter().map(|c| f(c).chars().count()).max().unwrap_or(0).max(min);
        let date_w = widest(|c| &c.date, 4).min(20);
        let number_w = widest(|c| &c.number, 3).min(14);
        let mut kernel_w = widest(|c| &c.kernel, 6).min(24);
        let kind_w = 10;
        let fixed = |kernel_w: usize| date_w + number_w + kernel_w + kind_w + 8;
        if width < fixed(kernel_w) + 12 {
            kernel_w = 0;
        }
        let title_w = width.saturating_sub(fixed(kernel_w) - if kernel_w == 0 { 2 } else { 0 }).max(1);
        let columns = [date_w, number_w, title_w, kernel_w, kind_w];
        let head = Cells {
            date: "Date".into(),
            number: "No.".into(),
            title: "Description".into(),
            kernel: "Kernel".into(),
            kind: "Kind".into(),
        };
        rows[3] = cell_row(width, &head, columns, Tone::Muted, false);

        self.top = menu::scroll_top(self.top, list.row, page, list.rows.len());
        for (y, r) in (self.top..list.rows.len()).take(page).enumerate() {
            let target = list.parent.snapshots[list.rows[r].target(list.second && r == list.row)].bootable();
            let tone = if target { Tone::Normal } else { Tone::Muted };
            rows[SNAPSHOT_HEAD + y] = cell_row(width, &cells[r], columns, tone, r == list.row);
        }
        if self.top > 0 {
            rows[2] = row(width, &format!("  ^ {} more", self.top), Tone::Muted);
        }
        if self.top + page < list.rows.len() {
            rows[height - SNAPSHOT_FOOT] =
                row(width, &format!("  v {} more", list.rows.len() - self.top - page), Tone::Muted);
        }
        let (tone, notice) = snapshot_notice(list.snapshot());
        rows[height - 2] = row(width, &fit(&notice, width), tone);
        rows[height - 1] = row(width, &snapshot_hints(menu, &list, edit), Tone::Muted);
        rows
    }
}

/// The text of one row's columns.
struct Cells {
    date: String,
    number: String,
    title: String,
    kernel: String,
    kind: String,
}

fn cells(list: &SnapshotList<'_>, r: usize, date_format: &str) -> Cells {
    let row = list.rows[r];
    let snapshots = &list.parent.snapshots;
    let first = &snapshots[row.first];
    let chosen = &snapshots[row.target(list.second && r == list.row)];
    let title = match row.second.map(|post| &snapshots[post]) {
        Some(post) if first.title.is_empty() => post.title.clone(),
        _ => first.title.clone(),
    };
    let kind = match row.second {
        Some(_) if r == list.row && list.second => "pre [post]".into(),
        Some(_) if r == list.row => "[pre] post".into(),
        Some(_) => "pre  post".into(),
        None => first.kind.name().into(),
    };
    Cells {
        date: snapshot::format_date(&first.date, date_format),
        number: format!("{}", first.number),
        title: if title.is_empty() { "(no description)".into() } else { title },
        kernel: chosen.kernel_version.clone().unwrap_or_default(),
        kind,
    }
}

fn cell_row(width: usize, cells: &Cells, columns: [usize; 5], tone: Tone, highlight: bool) -> Row {
    let mut b = RowBuilder::new(width);
    let texts = [&cells.date, &cells.number, &cells.title, &cells.kernel, &cells.kind];
    let mut first = true;
    for (text, w) in texts.into_iter().zip(columns) {
        if w == 0 {
            continue;
        }
        if !first {
            b.push("  ", tone, highlight);
        }
        first = false;
        b.push(&fit(text, w), tone, highlight);
    }
    b.finish()
}

/// The line under the snapshot list about the chosen snapshot: why it
/// cannot boot, or what booting it does (DESIGN.md, Booting a read-only
/// snapshot).
#[must_use]
pub fn snapshot_notice(snapshot: &Snapshot) -> (Tone, String) {
    let n = snapshot.number;
    match &snapshot.unavailable {
        Some(why) => (Tone::Warning, format!("Snapshot {n} cannot boot: {why}")),
        None if snapshot.kernel.is_none() => (Tone::Warning, format!("Snapshot {n} cannot boot: it has no kernel")),
        None if snapshot.readonly => {
            (Tone::Normal, format!("Read-only: changes vanish at reboot; keep it with `catnipctl rollback {n}`"))
        }
        None => (Tone::Normal, format!("Snapshot {n} boots read-write: changes are written to it")),
    }
}

/// The snapshot list's hint line, from the active bindings.
fn snapshot_hints(menu: &Menu, list: &SnapshotList<'_>, edit: bool) -> String {
    let mut out = String::from("Up/Down choose");
    if list.rows.iter().any(|r| r.second.is_some()) {
        out.push_str("   Left/Right pre or post");
    }
    if list.snapshot().bootable()
        && let Some(key) = key_name(menu, Action::Boot)
    {
        out.push_str(&format!("   {key} boot"));
    }
    if edit && let Some(key) = key_name(menu, Action::Edit) {
        out.push_str(&format!("   {key} edit"));
    }
    out.push_str("   Esc back");
    out
}

/// What a snapshot is called in one line, for the log: `142 (pre, 2026-12-08 21:14): pacman -Syu`.
#[must_use]
pub fn describe_snapshot(snapshot: &Snapshot) -> String {
    let date = snapshot::format_date(&snapshot.date, snapshot::DATE_FORMAT);
    let kind = if snapshot.kind == Kind::Single { String::new() } else { format!("{}, ", snapshot.kind.name()) };
    format!("{} ({kind}{date}): {}", snapshot.number, snapshot.title)
}
