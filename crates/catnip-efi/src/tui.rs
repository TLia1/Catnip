//! The text-mode UI: the menu model drawn with `SimpleTextOutput`.
//!
//! This is the whole UI in M1 and, from M4 on, the fallback when there is no
//! GOP (DESIGN.md, Display). It redraws only what the menu reports as stale:
//! two rows for a selection change, one line for the countdown.
//!
//! ```text
//!   Catnip 0.1.0
//!
//!    Arch Linux                                 <- list, selected row highlighted
//!    Windows Boot Manager
//!
//!    Reboot
//!
//!   \vmlinuz-linux root=PARTUUID=... rw        <- details of the selection
//!   Booting Arch Linux in 5 s. Press any key to stop.
//!
//!   Up/Down select   Enter boot   L log
//! ```
//!
//! Nothing is ever written to the last row or the last column, where some
//! consoles scroll.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;

use catnip_core::entry::{EfiPath, Entry, EntryKind};
use catnip_core::menu::{self, Menu, Redraw, View};
use catnip_core::text::{fit, wrap};
use log::Level;
use uefi::proto::console::text::{Color, Output};

use crate::{logger, screen};

const MARGIN: usize = 2;
const HEADER_ROW: usize = 1;
const LIST_TOP: usize = 3;

pub struct Tui {
    cols: usize,
    rows: usize,
    /// First visible list row.
    top: usize,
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
        Self { cols: cols.max(40), rows: rows.max(12), top: 0 }
    }

    /// Redraws what `redraw` names. Returns early if the console is busy.
    pub fn draw(&mut self, menu: &mut Menu, redraw: Redraw) {
        if redraw.all {
            self.draw_all(menu);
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
            });
        }
        if redraw.countdown {
            screen::with(|out| self.countdown(out, menu));
        }
    }

    fn draw_all(&mut self, menu: &mut Menu) {
        let (cols, rows) = (self.cols, self.rows);
        let log = matches!(menu.view(), View::Log).then(|| self.log_lines(menu));
        let menu_rows = menu::list_rows(menu.entries());
        self.scroll(menu, &menu_rows);
        screen::with(|out| {
            let _ = out.set_color(Color::LightGray, Color::Black);
            let _ = out.clear();
            match menu.view() {
                View::Menu => {
                    put(out, MARGIN, HEADER_ROW, Color::White, &format!("Catnip {}", catnip_core::VERSION));
                    if menu.entries().is_empty() {
                        put(out, MARGIN, LIST_TOP, Color::Yellow, "No boot entries found. Press L for the log.");
                    }
                    self.list(out, menu, &menu_rows);
                    self.details(out, menu);
                    self.countdown(out, menu);
                    let hints = "Up/Down select   Enter boot   L log";
                    put(out, MARGIN, rows - 2, Color::DarkGray, &fit(hints, cols - 2 * MARGIN));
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

    /// Rows available to the entry list.
    fn list_height(&self) -> usize {
        self.details_row().saturating_sub(LIST_TOP + 1).max(1)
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
        let Some(y) = row.checked_sub(self.top).filter(|&y| y < self.list_height()).map(|y| LIST_TOP + y) else {
            return;
        };
        let width = self.cols - 2 * MARGIN;
        let (text, fg, bg) = match rows[row] {
            Some(index) => {
                let title = &menu.entries()[index].title;
                let more = if row + 1 == self.top + self.list_height() && row + 1 < rows.len() { "  v" } else { "" };
                let text = fit(&format!(" {title}{more}"), width);
                if index == menu.selected() {
                    (text, Color::Black, Color::LightGray)
                } else {
                    (text, Color::LightGray, Color::Black)
                }
            }
            None => (fit("", width), Color::LightGray, Color::Black),
        };
        let _ = out.set_color(fg, bg);
        let _ = out.set_cursor_position(MARGIN, y);
        let _ = out.write_str(&text);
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

/// One line about an entry: what it will load, and with which arguments.
fn describe(entry: &Entry) -> String {
    match &entry.kind {
        EntryKind::Linux { kernel, cmdline, .. } if cmdline.is_empty() => {
            format!("{kernel}   (no command line: write one to {})", EfiPath::from_bls(catnip_core::cmdline::PATH))
        }
        EntryKind::Linux { kernel, cmdline, .. } => format!("{kernel} {cmdline}"),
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
