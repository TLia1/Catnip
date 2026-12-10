//! The text-mode UI: the menu model drawn with `SimpleTextOutput`.
//!
//! This is the whole UI until M4 and, from M4 on, the fallback when there
//! is no GOP (DESIGN.md, Display). It redraws only what the menu reports as
//! stale: two rows for a selection change, one line for the countdown, and
//! in the editor the rows whose contents changed.
//!
//! ```text
//!   Catnip 0.2.0
//!   catnip.toml:12:9: unknown key `timout` (P: details)   <- banner, if any problems
//!
//!    Arch Linux  6.12.10-arch1-1                <- list, selected row highlighted
//!       Arch Linux (fallback)                   <- a sub-entry
//!    Windows Boot Manager
//!
//!    Reboot
//!
//!   \vmlinuz-linux root=PARTUUID=... rw        <- details of the selection
//!   Booting Arch Linux in 5 s. Press any key to stop.
//!
//!   Up/Down select   Enter boot   L log   P problems   <- from the key bindings
//! ```
//!
//! The editor (`e` on a Linux entry or a UKI):
//!
//! ```text
//!   Edit Arch Linux
//!   \vmlinuz-linux
//!
//!   Command line                                <- F2 adds Kernel and Initrds above
//!   root=PARTUUID=... rw nomodset quiet         <- keys, values, warnings coloured
//!
//!   [ ] nomodeset   [ ] systemd.unit=rescue.target   <- preset chips (Tab)
//!
//!   ! `nomodset`: did you mean `nomodeset`?     <- warnings
//!                                               <- message: completions, notes
//!   Enter boot  Esc cancel  Tab complete  ...   <- hints
//! ```
//!
//! Nothing is ever written to the last row or the last column, where some
//! consoles scroll.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use catnip_core::cmdline::{self, Warning};
use catnip_core::diag::Severity;
use catnip_core::editor::{Editor, Field};
use catnip_core::entry::{Entry, EntryKind};
use catnip_core::key::Action;
use catnip_core::menu::{self, Menu, Redraw, View};
use catnip_core::text::{fit, wrap};
use log::Level;
use uefi::proto::console::text::{Color, Output};

use crate::{logger, screen};

const MARGIN: usize = 2;
const HEADER_ROW: usize = 1;
const BANNER_ROW: usize = 2;
/// The first list row without a banner, and the error dialog's first line.
const LIST_TOP: usize = 3;
/// Sub-entries are indented under their parent.
const INDENT: &str = "   ";

pub struct Tui {
    cols: usize,
    rows: usize,
    /// First visible list row.
    top: usize,
    /// The screen row of the list's first line: one lower under a banner.
    list_top: usize,
    /// The editor rows on screen, by screen row, to rewrite only changed ones.
    drawn: Vec<Option<Row>>,
    /// First visible row of each editor field: kernel, initrds, command line.
    field_top: [usize; 3],
}

/// A run of text in one pair of colours.
#[derive(Debug, Clone)]
struct Seg {
    text: String,
    fg: Color,
    bg: Color,
}

impl PartialEq for Seg {
    fn eq(&self, other: &Self) -> bool {
        self.text == other.text && same(self.fg, other.fg) && same(self.bg, other.bg)
    }
}

/// `Color` has no `PartialEq`; compare the console's colour numbers.
fn same(a: Color, b: Color) -> bool {
    a as u8 == b as u8
}

/// One screen row from the left margin, exactly as wide as the text area.
type Row = Vec<Seg>;

/// Builds a [`Row`], cutting what does not fit and padding the rest.
struct RowBuilder {
    segs: Row,
    left: usize,
}

impl RowBuilder {
    fn new(width: usize) -> Self {
        Self { segs: Vec::new(), left: width }
    }

    fn push(&mut self, text: &str, fg: Color, bg: Color) {
        for c in text.chars() {
            if self.left == 0 {
                return;
            }
            // Tabs and other controls would move the console's cursor.
            let c = if c.is_control() { ' ' } else { c };
            match self.segs.last_mut() {
                Some(last) if same(last.fg, fg) && same(last.bg, bg) => last.text.push(c),
                _ => self.segs.push(Seg { text: c.into(), fg, bg }),
            }
            self.left -= 1;
        }
    }

    fn finish(mut self) -> Row {
        let pad: String = core::iter::repeat_n(' ', self.left).collect();
        self.push(&pad, Color::LightGray, Color::Black);
        self.segs
    }
}

fn row(width: usize, text: &str, fg: Color) -> Row {
    let mut b = RowBuilder::new(width);
    b.push(text, fg, Color::Black);
    b.finish()
}

impl Tui {
    pub fn new() -> Self {
        let (cols, rows) = screen::with(|out| {
            let _ = out.enable_cursor(false);
            out.current_mode().ok().flatten().map(|mode| (mode.columns(), mode.rows()))
        })
        .flatten()
        .unwrap_or((80, 25));
        // Below this the layout cannot fit; firmware guarantees 80x25.
        Self {
            cols: cols.max(40),
            rows: rows.max(12),
            top: 0,
            list_top: LIST_TOP,
            drawn: Vec::new(),
            field_top: [0; 3],
        }
    }

    /// Characters per row of the text area.
    fn width(&self) -> usize {
        self.cols - 2 * MARGIN
    }

    /// Redraws what `redraw` names. Returns early if the console is busy.
    pub fn draw(&mut self, menu: &mut Menu, redraw: Redraw) {
        if redraw.all {
            self.draw_all(menu);
            return;
        }
        if matches!(menu.view(), View::Editor) {
            if redraw.editor {
                self.draw_editor(menu);
            }
            return;
        }
        if !matches!(menu.view(), View::Menu) {
            return;
        }
        if let Some((old, new)) = redraw.selection {
            let rows = menu::list_rows(menu.entries());
            let top = self.top;
            self.scroll(menu, &rows);
            screen::with(|out| {
                if top == self.top {
                    for index in [old, new] {
                        if let Some(row) = rows.iter().position(|&r| r == Some(index)) {
                            self.list_row(out, menu, &rows, row);
                        }
                    }
                } else {
                    self.list(out, menu, &rows);
                }
                self.details(out, menu);
                // `E edit` comes and goes with the selection.
                put(out, MARGIN, self.rows - 2, Color::DarkGray, &fit(&hints(menu), self.width()));
            });
        }
        if redraw.countdown {
            screen::with(|out| self.countdown(out, menu));
        }
    }

    fn draw_all(&mut self, menu: &mut Menu) {
        let (cols, rows) = (self.cols, self.rows);
        let banner = menu.banner();
        self.list_top = if banner.is_some() { LIST_TOP + 1 } else { LIST_TOP };
        let log = matches!(menu.view(), View::Log).then(|| self.log_lines(menu));
        let problems = matches!(menu.view(), View::Problems).then(|| self.problem_lines(menu));
        let menu_rows = menu::list_rows(menu.entries());
        self.scroll(menu, &menu_rows);
        self.drawn.clear();
        screen::with(|out| {
            let _ = out.set_color(Color::LightGray, Color::Black);
            let _ = out.clear();
        });
        if matches!(menu.view(), View::Editor) {
            self.field_top = [0; 3];
            self.draw_editor(menu);
            return;
        }
        screen::with(|out| {
            match menu.view() {
                View::Menu => {
                    let width = cols - 2 * MARGIN;
                    put(out, MARGIN, HEADER_ROW, Color::White, &format!("Catnip {}", catnip_core::VERSION));
                    if let Some((severity, text)) = &banner {
                        let more = key_name(menu, Action::Problems).map(|key| format!(" ({key}: details)"));
                        let color = if *severity == Severity::Error { Color::LightRed } else { Color::Yellow };
                        put(
                            out,
                            MARGIN,
                            BANNER_ROW,
                            color,
                            &fit(&format!("{text}{}", more.unwrap_or_default()), width),
                        );
                    }
                    if menu.entries().is_empty() {
                        let log = key_name(menu, Action::Log)
                            .map(|key| format!(" Press {key} for the log."))
                            .unwrap_or_default();
                        put(
                            out,
                            MARGIN,
                            self.list_top,
                            Color::Yellow,
                            &fit(&format!("No boot entries found.{log}"), width),
                        );
                    }
                    self.list(out, menu, &menu_rows);
                    self.details(out, menu);
                    self.countdown(out, menu);
                    put(out, MARGIN, rows - 2, Color::DarkGray, &fit(&hints(menu), width));
                }
                View::Log => {
                    let title = "Log   Up/Down PgUp/PgDn Home/End scroll   Esc back";
                    put(out, 1, 0, Color::White, &fit(title, cols - 2));
                    for (row, (level, line)) in log.iter().flatten().enumerate() {
                        let color = match level {
                            Level::Error => Color::LightRed,
                            Level::Warn => Color::Yellow,
                            _ => Color::LightGray,
                        };
                        put(out, 1, 2 + row, color, line);
                    }
                }
                View::Problems => {
                    let title = "Problems   Up/Down PgUp/PgDn Home/End scroll   Esc back";
                    put(out, 1, 0, Color::White, &fit(title, cols - 2));
                    for (row, (color, line)) in problems.iter().flatten().enumerate() {
                        put(out, 1, 2 + row, *color, line);
                    }
                }
                View::Editor => {}
                View::Error(report) => {
                    let width = cols - 2 * MARGIN;
                    let _ = out.set_color(Color::White, Color::Red);
                    let _ = out.set_cursor_position(MARGIN, HEADER_ROW);
                    let _ = out.write_str(&fit(&format!(" {}", report.title), width));
                    let lines = report.lines.iter().flat_map(|line| wrap(line, width));
                    for (row, line) in (LIST_TOP..rows - 3).zip(lines) {
                        put(out, MARGIN, row, Color::LightGray, &line);
                    }
                    put(out, MARGIN, rows - 2, Color::DarkGray, "Press any key to return to the menu.");
                }
            }
            let _ = out.set_color(Color::LightGray, Color::Black);
        });
    }

    /// Draws the editor, writing only the rows that changed since the last
    /// time.
    fn draw_editor(&mut self, menu: &mut Menu) {
        let width = self.width();
        menu.set_editor_width(width);
        let Some(editor) = menu.editor() else { return };
        let rows = self.editor_rows(editor);
        self.drawn.resize(rows.len(), None);
        screen::with(|out| {
            for (y, row) in rows.into_iter().enumerate() {
                if self.drawn[y].as_ref() == Some(&row) {
                    continue;
                }
                let _ = out.set_cursor_position(MARGIN, y);
                for seg in &row {
                    let _ = out.set_color(seg.fg, seg.bg);
                    let _ = out.write_str(&seg.text);
                }
                self.drawn[y] = Some(row);
            }
            let _ = out.set_color(Color::LightGray, Color::Black);
        });
    }

    /// The editor screen, one [`Row`] per screen row but the last.
    fn editor_rows(&mut self, editor: &Editor) -> Vec<Row> {
        let width = self.width();
        let mut rows: Vec<Row> = (0..self.rows - 1).map(|_| row(width, "", Color::LightGray)).collect();
        let message_row = self.rows - 3;
        rows[HEADER_ROW] = row(width, &format!("Edit {}", editor.title()), Color::White);
        let what = if editor.is_linux() { String::new() } else { "   (Unified Kernel Image)".into() };
        rows[HEADER_ROW + 1] = row(width, &format!("{}{what}", editor.path()), Color::DarkGray);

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
        for (slot, (field, label)) in fields.into_iter().enumerate() {
            let focused = editor.focus() == field;
            let label_color = if focused { Color::White } else { Color::DarkGray };
            if let Some(r) = rows.get_mut(y) {
                *r = row(width, label, label_color);
            }
            y += 1;
            let line = editor.line(field);
            let total = line.chars().len() / width + 1;
            let height = match field {
                Field::Cmdline => total.min(message_row.saturating_sub(y + below)).max(1),
                _ => total.min(2),
            };
            let index = match field {
                Field::Kernel => 0,
                Field::Initrds => 1,
                _ => 2,
            };
            let top = menu::scroll_top(self.field_top[index], line.cursor() / width, height, total);
            self.field_top[index] = top;
            let colors = match field {
                Field::Cmdline => cmdline_colors(line.chars(), editor.warnings()),
                _ => alloc::vec![Color::White; line.chars().len()],
            };
            let cursor = focused.then_some(line.cursor());
            for r in 0..height {
                if let Some(slot) = rows.get_mut(y + r) {
                    *slot = field_row(line.chars(), &colors, (top + r) * width, width, cursor);
                }
            }
            y += height;
            let _ = slot;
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
            rows[message_row] = row(width, message, Color::White);
        }
        rows[self.rows - 2] = row(width, &editor_hints(editor), Color::DarkGray);
        rows
    }

    /// Rows available to the entry list.
    fn list_height(&self) -> usize {
        self.details_row().saturating_sub(self.list_top + 1).max(1)
    }

    fn details_row(&self) -> usize {
        self.rows - 5
    }

    fn countdown_row(&self) -> usize {
        self.rows - 4
    }

    fn scroll(&mut self, menu: &Menu, rows: &[Option<usize>]) {
        let row = rows.iter().position(|&r| r == Some(menu.selected())).unwrap_or(0);
        self.top = menu::scroll_top(self.top, row, self.list_height(), rows.len());
    }

    fn list(&self, out: &mut Output, menu: &Menu, rows: &[Option<usize>]) {
        let end = rows.len().min(self.top + self.list_height());
        for row in self.top..end {
            self.list_row(out, menu, rows, row);
        }
    }

    fn list_row(&self, out: &mut Output, menu: &Menu, rows: &[Option<usize>], row: usize) {
        let Some(y) = row.checked_sub(self.top).filter(|&y| y < self.list_height()).map(|y| self.list_top + y) else {
            return;
        };
        let width = self.cols - 2 * MARGIN;
        let mut parts: Vec<(String, Color)> = Vec::new();
        let mut selected = false;
        if let Some(index) = rows[row] {
            let entry = &menu.entries()[index];
            selected = index == menu.selected();
            let indent = if entry.parent.is_some() { INDENT } else { "" };
            parts.push((format!(" {indent}{}", entry.title), Color::LightGray));
            if let Some(subtitle) = &entry.subtitle {
                parts.push((format!("  {subtitle}"), Color::DarkGray));
            }
            if entry.is_bad() {
                parts.push(("  (no tries left)".into(), Color::Yellow));
            }
            if row + 1 == self.top + self.list_height() && row + 1 < rows.len() {
                parts.push(("  v".into(), Color::DarkGray));
            }
        }
        // Fit the whole row, then colour it part by part.
        let whole: String = parts.iter().map(|(text, _)| text.as_str()).collect();
        let fitted: Vec<char> = fit(&whole, width).chars().collect();
        let _ = out.set_cursor_position(MARGIN, y);
        let mut start = 0;
        for (text, color) in parts.iter().map(|(t, c)| (t.chars().count(), *c)).chain([(width, Color::LightGray)]) {
            let end = (start + text).min(fitted.len());
            let (fg, bg) = if selected { (Color::Black, Color::LightGray) } else { (color, Color::Black) };
            let _ = out.set_color(fg, bg);
            let _ = out.write_str(&fitted[start..end].iter().collect::<String>());
            start = end;
        }
        let _ = out.set_color(Color::LightGray, Color::Black);
    }

    fn details(&self, out: &mut Output, menu: &Menu) {
        let text = menu.selected_entry().map(describe).unwrap_or_default();
        put(out, MARGIN, self.details_row(), Color::DarkGray, &fit(&text, self.cols - 2 * MARGIN));
    }

    fn countdown(&self, out: &mut Output, menu: &Menu) {
        let text = match (menu.countdown_secs(), menu.default_entry()) {
            (Some(secs), Some(entry)) => format!("Booting {} in {secs} s. Press any key to stop.", entry.title),
            _ => String::new(),
        };
        put(out, MARGIN, self.countdown_row(), Color::Yellow, &fit(&text, self.cols - 2 * MARGIN));
    }

    /// The problem lines on screen, wrapped to the console width, after
    /// telling the menu how far it may scroll.
    fn problem_lines(&self, menu: &mut Menu) -> Vec<(Color, String)> {
        let width = self.cols - 2;
        let page = self.rows - 3;
        let mut lines = Vec::new();
        if menu.banner().is_some_and(|(_, text)| text.starts_with("Safe mode")) {
            let text = "Safe mode: catnip.toml could not be used, so the built-in defaults are in use.";
            lines.extend(wrap(text, width).into_iter().map(|line| (Color::LightRed, line)));
            lines.push((Color::LightGray, String::new()));
        }
        for problem in menu.problems() {
            let (color, label) = match problem.severity {
                Severity::Error => (Color::LightRed, "error"),
                Severity::Warning => (Color::Yellow, "warning"),
            };
            lines.extend(wrap(&format!("{label}: {problem}"), width).into_iter().map(|line| (color, line)));
        }
        menu.set_problems_geometry(lines.len(), page);
        let start = menu.problems_offset().min(lines.len());
        lines[start..].iter().take(page).cloned().collect()
    }

    /// The log lines on screen, wrapped to the console width, after telling
    /// the menu how far it may scroll.
    fn log_lines(&self, menu: &mut Menu) -> Vec<(Level, String)> {
        let width = self.cols - 2;
        let page = self.rows - 3;
        let wrapped: Vec<(Level, String)> = logger::lines()
            .into_iter()
            .flat_map(|(level, line)| wrap(&line, width).into_iter().map(move |part| (level, part)))
            .collect();
        menu.set_log_geometry(wrapped.len(), page);
        let end = wrapped.len() - menu.log_offset();
        let start = end.saturating_sub(page);
        wrapped[start..end].to_vec()
    }
}

/// The name of the first key bound to `action`.
fn key_name(menu: &Menu, action: Action) -> Option<String> {
    menu.bindings().keys(action).first().map(|key| key.name())
}

/// The hint line, from the active bindings so it is never wrong.
fn hints(menu: &Menu) -> String {
    let mut out = String::from("Up/Down select");
    let mut actions = alloc::vec![Action::Boot];
    if menu.can_edit() {
        actions.push(Action::Edit);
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
fn editor_hints(editor: &Editor) -> String {
    let paths = if editor.is_linux() { "  F2 paths" } else { "" };
    match editor.focus() {
        Field::Chips => "Space on/off  Left/Right choose  Up back  Enter boot  Esc cancel".into(),
        Field::Cmdline => format!("Enter boot  Esc cancel  Tab complete{paths}  Ctrl+Z undo  Ctrl+R revert"),
        Field::Kernel | Field::Initrds => {
            format!("Enter boot  Esc cancel  Tab next{paths}  Ctrl+Z undo  Ctrl+R revert")
        }
    }
}

/// Colours for each character of the command line: names cyan, values
/// white, flags grey, and whatever a warning points at yellow.
fn cmdline_colors(line: &[char], warnings: &[Warning]) -> Vec<Color> {
    let mut colors = alloc::vec![Color::LightGray; line.len()];
    for token in cmdline::tokens(line) {
        let equals = line[token.clone()].iter().position(|&c| c == '=');
        for i in token.clone() {
            colors[i] = match equals {
                Some(at) if i - token.start <= at => Color::LightCyan,
                Some(_) => Color::White,
                None => Color::LightGray,
            };
        }
    }
    for span in warnings.iter().flat_map(|w| &w.spans) {
        for color in colors.iter_mut().take(span.end).skip(span.start) {
            *color = Color::Yellow;
        }
    }
    colors
}

/// One row of a wrapped field from character `start`, with the cursor (if
/// it is in this field) as an inverted cell.
fn field_row(line: &[char], colors: &[Color], start: usize, width: usize, cursor: Option<usize>) -> Row {
    let mut b = RowBuilder::new(width);
    for (at, (&c, &fg)) in line.iter().zip(colors).enumerate().skip(start).take(width) {
        if cursor == Some(at) {
            b.push(c.encode_utf8(&mut [0; 4]), Color::Black, Color::LightGray);
        } else {
            b.push(c.encode_utf8(&mut [0; 4]), fg, Color::Black);
        }
    }
    // A cursor after the last character is a blank inverted cell.
    if let Some(at) = cursor
        && at == line.len()
        && (start..start + width).contains(&at)
    {
        b.push(" ", Color::Black, Color::LightGray);
    }
    b.finish()
}

/// The preset chips, `[x] nomodeset` when on, laid out over as many rows as
/// they need.
fn chip_rows(editor: &Editor, width: usize) -> Vec<Row> {
    const GAP: usize = 3;
    let mut rows = Vec::new();
    let mut current: Option<(RowBuilder, usize)> = None;
    for (index, preset) in editor.presets().iter().enumerate() {
        let on = editor.chip_on(index);
        let label = format!("[{}] {preset}", if on { 'x' } else { ' ' });
        let len = label.chars().count();
        let (fg, bg) = if editor.focus() == Field::Chips && editor.chip() == index {
            (Color::Black, Color::LightGray)
        } else if on {
            (Color::LightGreen, Color::Black)
        } else {
            (Color::LightGray, Color::Black)
        };
        let fits = current.as_ref().is_some_and(|(_, used)| used + GAP + len <= width);
        if !fits && let Some((builder, _)) = current.take() {
            rows.push(builder.finish());
        }
        let (builder, used) = current.get_or_insert_with(|| (RowBuilder::new(width), 0));
        if *used > 0 {
            builder.push("   ", Color::LightGray, Color::Black);
            *used += GAP;
        }
        builder.push(&label, fg, bg);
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
        return alloc::vec![row(width, "No warnings.", Color::DarkGray)];
    }
    let mut lines = Vec::new();
    for (index, warning) in warnings.iter().enumerate() {
        let wrapped = wrap(&warning.message, width.saturating_sub(2));
        if lines.len() + wrapped.len() > space {
            let left = warnings.len() - index;
            let more = format!("(+{left} more warning{})", if left == 1 { "" } else { "s" });
            lines.truncate(space - 1);
            lines.push(row(width, &more, Color::Yellow));
            return lines;
        }
        for (i, part) in wrapped.iter().enumerate() {
            let prefix = if i == 0 { "! " } else { "  " };
            lines.push(row(width, &format!("{prefix}{part}"), Color::Yellow));
        }
    }
    lines
}

/// One line about an entry: what it will load, and with which arguments.
fn describe(entry: &Entry) -> String {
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

fn put(out: &mut Output, col: usize, row: usize, color: Color, text: &str) {
    let _ = out.set_color(color, Color::Black);
    let _ = out.set_cursor_position(col, row);
    let _ = out.write_str(text);
}
