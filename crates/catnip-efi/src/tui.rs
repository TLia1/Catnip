//! The text-mode UI: the menu model drawn with `SimpleTextOutput`.
//!
//! The fallback when there is no GOP or setting a graphics mode fails
//! (DESIGN.md, Display). It redraws only what the menu reports as stale:
//! two rows for a selection change, one line for the countdown, and in the
//! editor the rows whose contents changed. What it says comes from
//! [`catnip_core::present`], shared with the graphical UI.
//!
//! ```text
//!   Catnip 0.2.0
//!   catnip.toml:12:9: unknown key `timout` (P: details)   <- banner, if any problems
//!
//!    Arch Linux  6.12.10-arch1-1  3 snapshots   <- list, selected row highlighted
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
//! The editor's layout is [`EditorLayout`]'s, the snapshot list's
//! [`SnapshotLayout`]'s. The password prompt shows one `*` per character
//! typed, never the characters. Nothing is ever written to the last row or the
//! last column, where some consoles scroll.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use catnip_core::diag::Severity;
use catnip_core::menu::{self, Menu, Redraw, View};
use catnip_core::present::{self, EditorLayout, Row, SnapshotLayout, Tone};
use catnip_core::snapshot;
use catnip_core::text::{fit, wrap};
use uefi::proto::console::text::{Color, Output};

use crate::{logger, screen};

const MARGIN: usize = 2;
const HEADER_ROW: usize = 1;
const BANNER_ROW: usize = 2;
/// The first list row without a banner, and the error dialog's first line.
const LIST_TOP: usize = 3;
/// Sub-entries are indented under their parent.
const INDENT: &str = "   ";
/// The password prompt's rows: its field, and the line under it.
const PASSWORD_FIELD_ROW: usize = LIST_TOP + 3;
const PASSWORD_STATUS_ROW: usize = PASSWORD_FIELD_ROW + 2;

pub struct Tui {
    cols: usize,
    rows: usize,
    /// First visible list row.
    top: usize,
    /// The screen row of the list's first line: one lower under a banner.
    list_top: usize,
    /// The editor or snapshot list rows on screen, by screen row, to
    /// rewrite only changed ones.
    drawn: Vec<Option<Row>>,
    editor: EditorLayout,
    snapshots: SnapshotLayout,
}

/// The console colour of a tone.
fn color(tone: Tone) -> Color {
    match tone {
        Tone::Normal => Color::LightGray,
        Tone::Strong => Color::White,
        Tone::Muted => Color::DarkGray,
        Tone::Name => Color::LightCyan,
        Tone::Warning => Color::Yellow,
        Tone::Error => Color::LightRed,
        Tone::Good => Color::LightGreen,
    }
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
            editor: EditorLayout::new(),
            snapshots: SnapshotLayout::new(),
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
        if matches!(menu.view(), View::Snapshots) {
            if redraw.snapshots {
                self.draw_snapshots(menu);
            }
            return;
        }
        if matches!(menu.view(), View::Password) {
            if redraw.password {
                screen::with(|out| self.password_field(out, menu));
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
                put(out, MARGIN, self.rows - 2, Color::DarkGray, &fit(&present::hints(menu), self.width()));
            });
        }
        if redraw.countdown {
            screen::with(|out| self.countdown(out, menu));
        }
    }

    fn draw_all(&mut self, menu: &mut Menu) {
        let (cols, rows) = (self.cols, self.rows);
        let banner = present::banner(menu);
        self.list_top = if banner.is_some() { LIST_TOP + 1 } else { LIST_TOP };
        let page = rows - 3;
        let log = matches!(menu.view(), View::Log).then(|| present::log_lines(menu, &logger::lines(), cols - 2, page));
        let problems = matches!(menu.view(), View::Problems).then(|| present::problem_lines(menu, cols - 2, page));
        let menu_rows = menu::list_rows(menu.entries());
        self.scroll(menu, &menu_rows);
        self.drawn.clear();
        screen::with(|out| {
            let _ = out.set_color(Color::LightGray, Color::Black);
            let _ = out.clear();
        });
        if matches!(menu.view(), View::Editor) {
            self.editor.reset();
            self.draw_editor(menu);
            return;
        }
        if matches!(menu.view(), View::Snapshots) {
            self.snapshots.reset();
            self.draw_snapshots(menu);
            return;
        }
        screen::with(|out| {
            match menu.view() {
                View::Menu => {
                    let width = cols - 2 * MARGIN;
                    put(out, MARGIN, HEADER_ROW, Color::White, &format!("Catnip {}", catnip_core::VERSION));
                    if let Some((severity, text)) = &banner {
                        let color = if *severity == Severity::Error { Color::LightRed } else { Color::Yellow };
                        put(out, MARGIN, BANNER_ROW, color, &fit(text, width));
                    }
                    if menu.entries().is_empty() {
                        put(out, MARGIN, self.list_top, Color::Yellow, &fit(&present::no_entries(menu), width));
                    }
                    self.list(out, menu, &menu_rows);
                    self.details(out, menu);
                    self.countdown(out, menu);
                    put(out, MARGIN, rows - 2, Color::DarkGray, &fit(&present::hints(menu), width));
                }
                View::Log | View::Problems => {
                    let (title, lines) = match (&log, &problems) {
                        (Some(lines), _) => (present::LOG_TITLE, lines),
                        (_, Some(lines)) => (present::PROBLEMS_TITLE, lines),
                        _ => return,
                    };
                    put(out, 1, 0, Color::White, &fit(title, cols - 2));
                    for (row, (tone, line)) in lines.iter().enumerate() {
                        put(out, 1, 2 + row, color(*tone), line);
                    }
                }
                View::Editor | View::Snapshots => {}
                View::Password => {
                    let Some(prompt) = present::password_prompt(menu) else { return };
                    let width = cols - 2 * MARGIN;
                    put(out, MARGIN, HEADER_ROW, Color::White, &fit(&prompt.title, width));
                    put(out, MARGIN, LIST_TOP, Color::LightGray, &fit(&prompt.subtitle, width));
                    put(out, MARGIN, PASSWORD_FIELD_ROW - 1, Color::DarkGray, "Password:");
                    put(out, MARGIN, rows - 2, Color::DarkGray, &fit(prompt.hint, width));
                    self.password_field(out, menu);
                }
                View::Error(report) => {
                    let width = cols - 2 * MARGIN;
                    let _ = out.set_color(Color::White, Color::Red);
                    let _ = out.set_cursor_position(MARGIN, HEADER_ROW);
                    let _ = out.write_str(&fit(&format!(" {}", report.title), width));
                    let lines = report.lines.iter().flat_map(|line| wrap(line, width));
                    for (row, line) in (LIST_TOP..rows - 3).zip(lines) {
                        put(out, MARGIN, row, Color::LightGray, &line);
                    }
                    put(out, MARGIN, rows - 2, Color::DarkGray, present::ERROR_DISMISS);
                }
            }
            let _ = out.set_color(Color::LightGray, Color::Black);
        });
    }

    /// The password field and the line under it.
    fn password_field(&self, out: &mut Output, menu: &Menu) {
        let Some(prompt) = present::password_prompt(menu) else { return };
        let width = self.width();
        let mask: String = "*".repeat(prompt.typed.min(width.saturating_sub(2)));
        put(out, MARGIN, PASSWORD_FIELD_ROW, Color::White, &fit(&format!("{mask}_"), width));
        let (tone, text) = &prompt.status;
        put(out, MARGIN, PASSWORD_STATUS_ROW, color(*tone), &fit(text, width));
        let _ = out.set_color(Color::LightGray, Color::Black);
    }

    /// Draws the editor, writing only the rows that changed since the last
    /// time.
    fn draw_editor(&mut self, menu: &mut Menu) {
        let width = self.width();
        menu.set_editor_width(width);
        let Some(editor) = menu.editor() else { return };
        // Every row but the console's last.
        let rows = self.editor.rows(editor, width, self.rows - 1);
        self.draw_rows(rows);
    }

    /// Draws the snapshot list, writing only the rows that changed.
    fn draw_snapshots(&mut self, menu: &mut Menu) {
        let rows = self.snapshots.rows(menu, self.width(), self.rows - 1, snapshot::DATE_FORMAT);
        self.draw_rows(rows);
    }

    /// Writes the rows of a grid that differ from what is on screen.
    fn draw_rows(&mut self, rows: Vec<Row>) {
        self.drawn.resize(rows.len(), None);
        screen::with(|out| {
            for (y, row) in rows.into_iter().enumerate() {
                if self.drawn[y].as_ref() == Some(&row) {
                    continue;
                }
                let _ = out.set_cursor_position(MARGIN, y);
                for seg in &row {
                    let (fg, bg) =
                        if seg.highlight { (Color::Black, Color::LightGray) } else { (color(seg.tone), Color::Black) };
                    let _ = out.set_color(fg, bg);
                    let _ = out.write_str(&seg.text);
                }
                self.drawn[y] = Some(row);
            }
            let _ = out.set_color(Color::LightGray, Color::Black);
        });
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
            if let Some(count) = present::note(entry) {
                parts.push((format!("  {count}"), Color::DarkGray));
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
        let text = menu.selected_entry().map(present::describe).unwrap_or_default();
        put(out, MARGIN, self.details_row(), Color::DarkGray, &fit(&text, self.cols - 2 * MARGIN));
    }

    fn countdown(&self, out: &mut Output, menu: &Menu) {
        let text = present::countdown(menu).unwrap_or_default();
        put(out, MARGIN, self.countdown_row(), Color::Yellow, &fit(&text, self.cols - 2 * MARGIN));
    }
}

fn put(out: &mut Output, col: usize, row: usize, color: Color, text: &str) {
    let _ = out.set_color(color, Color::Black);
    let _ = out.set_cursor_position(col, row);
    let _ = out.write_str(text);
}
