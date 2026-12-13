//! Pane 9 (Memory): a hex and ASCII view of the program's memory, an extra pane
//! (`docs/design/tui.md`, section 2, "Extra panes").
//!
//! It shows memory at an address `:memory <address>` names, or at what a value points to:
//! `m` on a Variables row or `:memory <path>` ([`Cmd::MemoryOf`]) find a pointer's, a
//! reference's or a `Box`'s target, a slice's or a `Vec`'s elements, or a `String`'s or
//! `&str`'s bytes. Each row is an address, the bytes in
//! hex and the same bytes as ASCII (`.` for a byte that is not printable). The row width is
//! 16 bytes, or 8 or 4 when the pane is too narrow. The shown address's byte is selected.
//!
//! Only the rows on screen are read, in one [`Cmd::ReadMemory`] for the rows not read yet in
//! this stop, by [`ROW`]-byte rows. A row that cannot be read (an unmapped page) shows `??`
//! for each byte and `?` in the ASCII column, never an error. A stop drops every read; while
//! the program runs the last stop's bytes stay, dimmed.
//!
//! Keys: `j`/`k` scroll a row, `PgDn`/`PgUp` a page, `Home` goes back to the shown address,
//! and `g` opens the `:` line with `memory ` typed, to go to another address or path.

use std::cell::Cell;
use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};

use super::super::msg::{Cmd, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::state::{Model, RunState};
use super::super::theme::Role;

/// The bytes one read row holds: what [`Cmd::ReadMemory`] reads by and an unreadable range
/// is marked by. A row never crosses a page.
pub const ROW: u64 = 16;

/// [`ROW`] as a length.
pub const ROW_LEN: usize = 16;

/// The rows a scroll or a read uses before the pane is first drawn.
const DEFAULT_HEIGHT: usize = 16;

/// The most rows kept beyond the ones on screen; past it, rows off screen are dropped.
const KEPT_ROWS: usize = 1024;

/// What the pane shows before it has an address.
pub const EMPTY: [&str; 3] = [
    "no address yet",
    ":memory <address or path>",
    "or m on a pointer in Variables",
];

const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "scroll",
    },
    Help {
        keys: "g",
        action: "go to an address",
    },
    Help {
        keys: "Home",
        action: "back to the address",
    },
];

/// One [`ROW`] of memory as this stop has it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Read
{
    /// Asked for, not answered yet.
    Asked,
    /// The row's bytes.
    Bytes(Vec<u8>),
    /// The row could not be read.
    Unreadable,
}

/// One shown byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Byte
{
    /// Not read yet.
    Pending,
    /// Its value.
    Value(u8),
    /// It could not be read.
    Unreadable,
}

/// Pane 9: memory at an address, in hex and ASCII.
#[derive(Debug, Default)]
pub struct MemoryPane
{
    /// The address shown (selected); `None` before the first.
    address: Option<u64>,
    /// The first shown byte's address; rows start at it rounded down to the row width.
    top: u64,
    /// The stop the reads belong to.
    stop_generation: u64,
    /// Every row read or asked for in this stop, by its address (a multiple of [`ROW`]).
    rows: HashMap<u64, Read>,
    /// How many rows the last draw had room for; `0` before the first draw.
    height: Cell<usize>,
    /// How many bytes each row of the last draw showed; `0` before the first draw.
    width: Cell<u64>,
}

impl MemoryPane
{
    /// A pane with no address yet.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// Show `address`: it is on the first row.
    fn go(&mut self, address: u64)
    {
        self.address = Some(address);
        self.top = address;
    }

    fn page_height(&self) -> usize
    {
        match self.height.get() {
            0 => DEFAULT_HEIGHT,
            height => height,
        }
    }

    fn row_width(&self) -> u64
    {
        match self.width.get() {
            0 => ROW,
            width => width,
        }
    }

    /// The first shown row's address.
    fn first_row(&self) -> u64
    {
        self.top - self.top % self.row_width()
    }

    /// Scroll `rows` rows down, or up when negative, keeping the view inside the address space.
    fn scroll_rows(&mut self, rows: i64)
    {
        let step = self.row_width().saturating_mul(rows.unsigned_abs());
        let first = self.first_row();
        self.top = if rows < 0 {
            first.saturating_sub(step)
        } else {
            let last_first = u64::MAX - (u64::MAX % self.row_width()) - self.row_width() * (self.page_height() as u64 - 1);
            first.saturating_add(step).min(last_first.max(first))
        };
    }

    /// The addresses of the [`ROW`]s on screen: from the first shown byte for the page height.
    fn rows_on_screen(&self) -> impl Iterator<Item = u64>
    {
        let shown = self.first_row();
        let first = shown - shown % ROW;
        // From the aligned read start to the end of the last shown row: a view that starts
        // mid-ROW (8-byte rows at 0x8) needs one more read at the end.
        let bytes = (shown - first).saturating_add(self.row_width().saturating_mul(self.page_height() as u64));
        let count = bytes.div_ceil(ROW);
        (0..count).map_while(move |i| first.checked_add(i * ROW))
    }

    fn byte(&self, address: u64) -> Byte
    {
        match self.rows.get(&(address - address % ROW)) {
            Some(Read::Bytes(bytes)) => bytes
                .get(usize::try_from(address % ROW).unwrap_or(0))
                .map_or(Byte::Unreadable, |&b| Byte::Value(b)),
            Some(Read::Unreadable) => Byte::Unreadable,
            Some(Read::Asked) | None => Byte::Pending,
        }
    }

    /// One row of `width` bytes at `address`.
    fn line(&self, view: &View<'_>, address: u64, width: u64, digits: usize) -> Line<'static>
    {
        let mut spans = vec![Span::styled(format!("{address:0digits$x}  "), view.style(Role::Dim))];
        let mut ascii = Vec::new();
        for i in 0..width {
            let Some(at) = address.checked_add(i) else {
                break;
            };
            let style = if self.address == Some(at) {
                view.style(Role::Selection)
            } else {
                Style::default()
            };
            let (hex, text) = match self.byte(at) {
                Byte::Pending => ("  ".to_owned(), ' '),
                Byte::Value(b) => (
                    format!("{b:02x}"),
                    if b.is_ascii_graphic() || b == b' ' {
                        char::from(b)
                    } else {
                        '.'
                    },
                ),
                Byte::Unreadable => ("??".to_owned(), '?'),
            };
            if i > 0 {
                spans.push(Span::raw(if i % 8 == 0 { "  " } else { " " }));
            }
            spans.push(Span::styled(hex, style));
            ascii.push(Span::styled(text.to_string(), style));
        }
        spans.push(Span::raw("  "));
        spans.extend(ascii);
        Line::from(spans)
    }
}

/// The columns a row of `width` bytes takes with an address of `digits` hex digits.
const fn line_width(width: u64, digits: usize) -> u64
{
    // The address, two spaces, `xx` per byte with a space between and an extra space every
    // eight, two spaces, a character per byte.
    let gaps = if width > 8 { width / 8 - 1 } else { 0 };
    digits as u64 + 2 + width * 3 - 1 + gaps + 2 + width
}

/// The widest row (16, 8 or 4 bytes) that fits in `columns`.
fn row_width_for(columns: u16, digits: usize) -> u64
{
    [16, 8]
        .into_iter()
        .find(|&width| line_width(width, digits) <= u64::from(columns))
        .unwrap_or(4)
}

impl Pane for MemoryPane
{
    fn id(&self) -> PaneId
    {
        PaneId::Memory
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        if area.width == 0 || area.height == 0 {
            return;
        }
        if self.address.is_none() {
            let lines: Vec<Line<'_>> = EMPTY.iter().map(|text| Line::styled(*text, view.style(Role::Dim))).collect();
            Paragraph::new(lines).render(area, buf);
            return;
        }
        // Twelve hex digits hold every user-space address; more only above that.
        let digits: usize = if self.top >> 48 == 0 { 12 } else { 16 };
        let width = row_width_for(area.width, digits);
        self.width.set(width);
        self.height.set(usize::from(area.height));
        let first = self.first_row();
        let lines: Vec<Line<'_>> = (0..u64::from(area.height))
            .map_while(|row| first.checked_add(row * width))
            .map(|address| self.line(view, address, width, digits))
            .collect();
        // Bytes of a stop that is over stay, dimmed.
        let style = if view.model.run == RunState::Stopped {
            Style::default()
        } else {
            view.style(Role::Dim)
        };
        Paragraph::new(lines).style(style).render(area, buf);
    }

    fn handle_key(&mut self, key: KeyEvent, _model: &Model) -> KeyOutcome
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return KeyOutcome::Ignored;
        }
        if key.code == KeyCode::Char('g') {
            return KeyOutcome::Prompt("memory ");
        }
        let Some(address) = self.address else {
            return KeyOutcome::Ignored;
        };
        let page = i64::try_from(self.page_height()).unwrap_or(1);
        match key.code {
            KeyCode::Down | KeyCode::Char('j') => self.scroll_rows(1),
            KeyCode::Up | KeyCode::Char('k') => self.scroll_rows(-1),
            KeyCode::PageDown => self.scroll_rows(page),
            KeyCode::PageUp => self.scroll_rows(-page),
            KeyCode::Home => self.top = address,
            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Handled(Vec::new())
    }

    fn help(&self) -> &'static [Help]
    {
        HELP
    }

    fn engine(&mut self, update: &Update) -> bool
    {
        match update {
            Update::Stopped(snapshot) => {
                self.rows.clear();
                self.stop_generation = snapshot.stop_generation;
                self.address.is_some()
            }
            Update::Memory {
                stop_generation,
                address,
                rows,
            } if *stop_generation == self.stop_generation => {
                for (i, row) in rows.iter().enumerate() {
                    let Some(at) = address.checked_add(i as u64 * ROW) else {
                        break;
                    };
                    let read = row.clone().map_or(Read::Unreadable, Read::Bytes);
                    self.rows.insert(at, read);
                }
                true
            }
            Update::MemoryAddress { address, .. } => {
                self.go(*address);
                true
            }
            _ => false,
        }
    }

    fn wants(&mut self, model: &Model) -> Vec<Cmd>
    {
        if model.run != RunState::Stopped || self.address.is_none() {
            return Vec::new();
        }
        let on_screen: Vec<u64> = self.rows_on_screen().collect();
        if self.rows.len() > KEPT_ROWS {
            self.rows.retain(|address, _| on_screen.contains(address));
        }
        let missing: Vec<u64> = on_screen
            .into_iter()
            .filter(|address| !self.rows.contains_key(address))
            .collect();
        let (Some(&first), Some(&last)) = (missing.first(), missing.last()) else {
            return Vec::new();
        };
        for &address in &missing {
            self.rows.insert(address, Read::Asked);
        }
        let len = usize::try_from((last - first) / ROW + 1).unwrap_or(0) * ROW_LEN;
        vec![Cmd::ReadMemory { address: first, len }]
    }

    fn detail(&self, _view: &View<'_>) -> Option<String>
    {
        self.address.map(|address| format!("{address:#x}"))
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.rows.len()
    }
}

#[cfg(test)]
mod tests;
