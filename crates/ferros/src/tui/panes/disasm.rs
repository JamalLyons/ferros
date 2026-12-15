//! The Source pane's disassembly view: the instructions around the selected frame's pc,
//! shown in place of the source (`docs/design/tui.md`, epic #864 criterion C1).
//!
//! The Source pane shows it for a frame without source (no line, or a file that cannot be
//! read) once the listing has arrived, and for any frame after `D` (`D` again goes back to
//! the source). A row is drawn as
//!
//! ```text
//! ●▶ 0x100000bf0  +16   bl      0x100000a58
//! ```
//!
//! a breakpoint mark (an instruction with a breakpoint site), `▶` at the pc (or `›` on the
//! cursor row when the cursor left the pc), the address, the offset into the function, the
//! mnemonic and the operands; the first instruction of another function names it after a
//! `;`. The title names the function; the bottom border shows the
//! cursor instruction's source line, when it has one, and `row/rows`.
//!
//! - A stop or a frame selection asks for the listing ([`Cmd::Disassemble`]) and puts the
//!   cursor on the pc, centered. `i` (stepi) stops one instruction on: the next listing
//!   moves `▶` and the cursor with it.
//! - Cursor keys (`jk`, arrows, `PgUp`/`PgDn`, `g`/`G`) move the cursor; `.` goes back to
//!   the pc.
//! - `b`/`F9` toggles a breakpoint at the cursor's instruction
//!   ([`Pane::breakpoint_address`](super::super::pane::Pane::breakpoint_address)); a click
//!   in the gutter (mark, pointer and address columns) toggles one at the clicked row.
//! - While the program runs, the last listing stays, dimmed, without `▶`.

use std::cell::Cell;
use std::fmt::Write as _;

use crossterm::event::{KeyCode, KeyEvent};
use ferros_controller::{DisassembledInstruction, LogicalBreakpoint};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Widget as _;

use super::super::glyphs::Glyphs;
use super::super::msg::{Cmd, Update};
use super::super::pane::{KeyOutcome, View};
use super::super::state::{Model, RunState};
use super::super::theme::Role;

/// Columns of the gutter a click toggles a breakpoint in: the mark, the pointer and a space.
const GUTTER: u16 = 3;

/// A listing and what it was decoded for.
#[derive(Debug, Clone)]
struct Listing
{
    /// The stop it belongs to.
    stop_generation: u64,
    /// The pc it was decoded around.
    pc: u64,
    /// The instructions, or why there are none.
    instructions: Result<Vec<DisassembledInstruction>, String>,
}

/// The disassembly the Source pane shows for the selected frame.
#[derive(Debug, Default)]
pub struct DisasmView
{
    /// The stop and pc last asked for.
    asked: Option<(u64, u64)>,
    /// The last listing received.
    listing: Option<Listing>,
    /// The cursor's row.
    cursor: Cell<usize>,
    /// The first row shown.
    top: Cell<usize>,
    /// Rows the last draw had, for page moves and centering.
    height: Cell<u16>,
    /// The stop and pc the cursor was last placed for: a new one puts it on the pc.
    placed: Cell<Option<(u64, u64)>>,
    /// Center the view on the cursor at the next draw.
    center: Cell<bool>,
}

impl DisasmView
{
    /// The selected frame's pc.
    fn frame_pc(model: &Model) -> Option<u64>
    {
        model.frame().map(|frame| frame.pc.value())
    }

    /// The instructions for the selected frame at this stop, once they arrived.
    fn instructions(&self, model: &Model) -> Option<&[DisassembledInstruction]>
    {
        let listing = self.listing.as_ref()?;
        if listing.stop_generation != model.stop_generation || Some(listing.pc) != Self::frame_pc(model) {
            return None;
        }
        listing.instructions.as_deref().ok().filter(|rows| !rows.is_empty())
    }

    /// Whether the listing for the selected frame is here: the Source pane shows it then.
    pub fn ready(&self, model: &Model) -> bool
    {
        self.instructions(model).is_some()
    }

    /// The row of the pc in `rows`.
    fn pc_row(rows: &[DisassembledInstruction], pc: u64) -> Option<usize>
    {
        rows.iter().position(|row| row.address.value() == pc)
    }

    /// Follow the model: on a new stop or frame, put the cursor on the pc and center it.
    fn sync(&self, model: &Model)
    {
        let (Some(rows), Some(pc)) = (self.instructions(model), Self::frame_pc(model)) else {
            return;
        };
        let key = (model.stop_generation, pc);
        if self.placed.get() == Some(key) {
            return;
        }
        self.cursor.set(Self::pc_row(rows, pc).unwrap_or(0));
        self.center.set(true);
        self.placed.set(Some(key));
    }

    /// Take a listing that answers the last ask. Returns whether it changed the view.
    pub fn engine(&mut self, update: &Update) -> bool
    {
        let Update::Disassembly {
            stop_generation,
            pc,
            instructions,
        } = update
        else {
            return false;
        };
        if self.asked != Some((*stop_generation, *pc)) {
            return false;
        }
        self.listing = Some(Listing {
            stop_generation: *stop_generation,
            pc: *pc,
            instructions: instructions.clone(),
        });
        true
    }

    /// Ask for the selected frame's listing when it is not asked for at this stop yet.
    pub fn wants(&mut self, model: &Model) -> Vec<Cmd>
    {
        if model.run != RunState::Stopped {
            return Vec::new();
        }
        let Some(pc) = Self::frame_pc(model) else {
            return Vec::new();
        };
        let key = (model.stop_generation, pc);
        if self.asked == Some(key) {
            return Vec::new();
        }
        self.asked = Some(key);
        vec![Cmd::Disassemble { pc }]
    }

    /// Why the listing for the selected frame failed, once it did.
    pub fn error(&self, model: &Model) -> Option<&str>
    {
        let listing = self.listing.as_ref()?;
        if listing.stop_generation != model.stop_generation || Some(listing.pc) != Self::frame_pc(model) {
            return None;
        }
        listing.instructions.as_ref().err().map(String::as_str)
    }

    /// The title detail: the pc's function, then the run state.
    pub fn detail(&self, view: &View<'_>) -> Option<String>
    {
        let model = view.model;
        let rows = self.instructions(model)?;
        let pc = Self::frame_pc(model)?;
        let row = Self::pc_row(rows, pc).map_or(&rows[0], |index| &rows[index]);
        let mut detail = row
            .symbol
            .as_ref()
            .map_or_else(|| format!("{pc:#x}"), |symbol| symbol.display_name().to_owned());
        detail.push_str(" (disassembly)");
        match model.run {
            RunState::Running => {
                let _ = write!(detail, " {} program running", view.glyphs.separator);
            }
            RunState::Exited => {
                let _ = write!(detail, " {} program exited", view.glyphs.separator);
            }
            RunState::Starting | RunState::Stopped => {}
        }
        Some(detail)
    }

    /// The bottom border: the cursor instruction's `file:line`, then `row/rows`.
    pub fn footer(&self, view: &View<'_>) -> Option<String>
    {
        let rows = self.instructions(view.model)?;
        self.sync(view.model);
        let cursor = self.cursor.get().min(rows.len() - 1);
        let position = format!("{}/{}", cursor + 1, rows.len());
        let location = rows[cursor].location.as_ref().and_then(|location| {
            let file = std::path::Path::new(&location.file)
                .file_name()?
                .to_string_lossy()
                .into_owned();
            Some(match location.line {
                Some(line) => format!("{file}:{line}"),
                None => file,
            })
        });
        Some(match location {
            Some(location) => format!("{location} {} {position}", view.glyphs.separator),
            None => position,
        })
    }

    /// The first row to show so `cursor` is in a view of `height` rows over `rows` rows.
    fn top_for(&self, cursor: usize, rows: usize, height: usize, center: bool) -> usize
    {
        let height = height.max(1);
        let last_top = rows.saturating_sub(height);
        let top = if center {
            cursor.saturating_sub(height / 2)
        } else {
            let top = self.top.get();
            if cursor < top {
                cursor
            } else if cursor >= top + height {
                cursor + 1 - height
            } else {
                top
            }
        };
        top.min(last_top)
    }

    /// Draw the listing.
    pub fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        let model = view.model;
        let Some(rows) = self.instructions(model) else {
            return;
        };
        self.sync(model);
        let cursor = self.cursor.get().min(rows.len() - 1);
        let top = self.top_for(cursor, rows.len(), usize::from(area.height), self.center.get());
        self.top.set(top);
        self.center.set(false);
        self.height.set(area.height);

        let running = model.run != RunState::Stopped;
        let pc = Self::frame_pc(model).filter(|_| !running);
        let dim = view.style(Role::Dim);
        let address_width = rows
            .iter()
            .map(|row| format!("{:#x}", row.address.value()).len())
            .max()
            .unwrap_or(0);
        for (offset, row) in rows.iter().skip(top).take(usize::from(area.height)).enumerate() {
            let index = top + offset;
            let address = row.address.value();
            let is_current = pc == Some(address);
            let is_cursor = index == cursor && !is_current;
            let (mark, mark_role) = mark_at(&model.breakpoints, address, view.glyphs).unwrap_or((" ", Role::Normal));
            let pointer = if is_current {
                view.glyphs.current
            } else if is_cursor {
                view.glyphs.cursor
            } else {
                " "
            };
            let text_style = if running {
                dim
            } else if is_current {
                view.style(Role::CurrentLine)
            } else {
                view.style(Role::Normal)
            };
            let offset_text = row.symbol_offset.map_or_else(String::new, |offset| format!("+{offset}"));
            let mut spans = vec![
                Span::styled(mark, if running { dim } else { view.style(mark_role) }),
                Span::styled(format!("{pointer} "), text_style),
                Span::styled(
                    format!("{:<address_width$}", format!("{address:#x}")),
                    if is_current { text_style } else { dim },
                ),
                Span::styled(format!("  {offset_text:<6}"), if is_current { text_style } else { dim }),
                Span::styled(format!("{:<7}", row.mnemonic), text_style),
            ];
            if !row.operands.is_empty() {
                spans.push(Span::styled(format!(" {}", row.operands), text_style));
            }
            // Where another function starts, its name.
            if index > 0
                && row.symbol_offset == Some(0)
                && let Some(symbol) = &row.symbol
            {
                spans.push(Span::styled(format!("  ; {}", symbol.display_name()), dim));
            }
            let mut line = Line::from(spans);
            if is_cursor {
                line = line.patch_style(Style::new().add_modifier(Modifier::UNDERLINED));
            }
            let y = area.y + u16::try_from(offset).unwrap_or(u16::MAX);
            line.render(Rect::new(area.x, y, area.width, 1), buf);
        }
    }

    /// Move the cursor; `None` when the key is not one of the view's.
    pub fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        let Some(rows) = self.instructions(model) else {
            return KeyOutcome::Ignored;
        };
        self.sync(model);
        let last = rows.len() - 1;
        let page = usize::from(self.height.get().saturating_sub(1).max(1));
        let cursor = self.cursor.get().min(last);
        let moved = match key.code {
            KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => (cursor + 1).min(last),
            KeyCode::PageUp => cursor.saturating_sub(page),
            KeyCode::PageDown => (cursor + page).min(last),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => last,
            KeyCode::Char('.') => {
                self.center.set(true);
                Self::frame_pc(model).and_then(|pc| Self::pc_row(rows, pc)).unwrap_or(cursor)
            }
            _ => return KeyOutcome::Ignored,
        };
        self.cursor.set(moved);
        KeyOutcome::Handled(Vec::new())
    }

    /// The cursor instruction's address: where `b`/`F9` toggles a breakpoint.
    pub fn cursor_address(&self, model: &Model) -> Option<u64>
    {
        let rows = self.instructions(model)?;
        self.sync(model);
        rows.get(self.cursor.get().min(rows.len() - 1)).map(|row| row.address.value())
    }

    /// A click: in the gutter, toggle a breakpoint at that row; elsewhere, move the cursor.
    pub fn click(&mut self, at: Position, model: &Model) -> KeyOutcome
    {
        let Some(rows) = self.instructions(model) else {
            return KeyOutcome::Handled(Vec::new());
        };
        self.sync(model);
        let index = self.top.get() + usize::from(at.y);
        let Some(row) = rows.get(index) else {
            return KeyOutcome::Handled(Vec::new());
        };
        let address = row.address.value();
        self.cursor.set(index);
        let editable = !matches!(model.run, RunState::Starting | RunState::Exited);
        if at.x < GUTTER && editable {
            return KeyOutcome::Handled(vec![Cmd::ToggleAddressBreakpoint { address }]);
        }
        KeyOutcome::Handled(Vec::new())
    }

    /// Rows kept, for the memory footprint tests.
    #[cfg(test)]
    pub fn footprint(&self) -> usize
    {
        self.listing
            .as_ref()
            .and_then(|listing| listing.instructions.as_ref().ok())
            .map_or(0, Vec::len)
    }
}

/// The mark of the breakpoint most likely to stop at `address`, if one has a site there.
fn mark_at(breakpoints: &[LogicalBreakpoint], address: u64, glyphs: &'static Glyphs) -> Option<(&'static str, Role)>
{
    breakpoints
        .iter()
        .filter(|breakpoint| breakpoint.sites.iter().any(|site| site.address.value() == address))
        .max_by_key(|breakpoint| u8::from(breakpoint.enabled))
        .map(|breakpoint| super::breakpoints::mark(breakpoint, glyphs))
}
