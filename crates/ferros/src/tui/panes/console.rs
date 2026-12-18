//! Pane 7 (Console): the transcript of `:` command lines and the REPL text they printed.
//!
//! Design: `docs/design/tui.md`, section 2 ("Panes") and "Command line and Console". Each
//! [`Update::Console`] adds its lines as the REPL prints them: the line after the prompt
//! (`(ferros) print x`), then its output, then `error: <message>` in the error role when it
//! failed, followed by `hint: <remedy>` when the error has one. The stop a `:` line resumed
//! into adds the REPL's stop lines when it arrives.
//!
//! A line wider than the pane wraps onto the rows below it (continuation rows indented by
//! [`INDENT`]) instead of being cut, so a long error and its hint stay readable. Scrolling
//! still moves by transcript line.
//!
//! The transcript keeps the last [`CAPACITY`] lines. Like Output, the pane follows the tail
//! (`follow` on its border); scrolling up pauses that, and `G` or scrolling back to the
//! bottom resumes it.

use std::cell::Cell;
use std::collections::VecDeque;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget as _};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

use super::super::msg::{ConsoleText, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::search::Searchable;
use super::super::state::Model;
use super::super::theme::Role;
use crate::repl::PROMPT;

/// The most transcript lines the pane keeps; older lines are dropped first.
pub const CAPACITY: usize = 4096;

/// What a wrapped line's continuation rows start with.
const INDENT: &str = "  ";

/// The Console pane's own keys, for the help overlay and the hints line.
const HELP: &[Help] = &[
    Help {
        keys: "↑↓/jk",
        action: "scroll",
    },
    Help {
        keys: "g/G",
        action: "top / follow",
    },
];

/// One transcript line and how it is styled.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry
{
    text: String,
    role: Role,
}

/// Pane 7: the `:` transcript.
#[derive(Debug)]
pub struct ConsolePane
{
    lines: VecDeque<Entry>,
    /// When `true`, the view shows the newest lines and `follow` is on the border.
    follow: bool,
    /// The first line shown when not following, as an index into `lines`.
    top: usize,
    /// The inner height of the last draw, for page scrolls and the bottom.
    last_height: Cell<usize>,
    /// The inner width of the last draw, for how many rows a wrapped line takes; `0`
    /// before the first draw (no wrapping).
    last_width: Cell<usize>,
}

impl Default for ConsolePane
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl ConsolePane
{
    /// An empty transcript, following.
    #[must_use]
    pub const fn new() -> Self
    {
        Self {
            lines: VecDeque::new(),
            follow: true,
            top: 0,
            last_height: Cell::new(1),
            last_width: Cell::new(0),
        }
    }

    /// Every transcript line, oldest first.
    #[cfg(test)]
    pub fn lines(&self) -> Vec<&str>
    {
        self.lines.iter().map(|entry| entry.text.as_str()).collect()
    }

    /// Add `entry`'s lines.
    fn push(&mut self, entry: &ConsoleText)
    {
        if let Some(input) = &entry.input {
            self.push_line(&format!("{PROMPT}{input}"), Role::Normal);
        }
        for line in entry.output.lines() {
            self.push_line(line, Role::Normal);
        }
        if let Some(error) = &entry.error {
            self.push_line(&format!("error: {error}"), Role::Error);
        }
        if let Some(hint) = &entry.hint {
            self.push_line(&format!("hint: {hint}"), Role::Normal);
        }
    }

    fn push_line(&mut self, text: &str, role: Role)
    {
        if self.lines.len() == CAPACITY {
            self.lines.pop_front();
            self.top = self.top.saturating_sub(1);
        }
        // Tabs would leave cells unwritten; control characters are shown, never run.
        let text = text
            .replace('\t', "    ")
            .chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect();
        self.lines.push_back(Entry { text, role });
    }

    /// The last top line: the first of the newest lines whose wrapped rows fit in
    /// `height` (the newest line alone when it takes more).
    fn bottom(&self, height: usize) -> usize
    {
        let width = self.last_width.get();
        let mut rows = 0;
        for (index, entry) in self.lines.iter().enumerate().rev() {
            rows += wrap(&entry.text, width).len();
            if rows > height {
                return (index + 1).min(self.lines.len() - 1);
            }
        }
        0
    }

    /// The first line shown at `height`.
    fn current_top(&self, height: usize) -> usize
    {
        let bottom = self.bottom(height);
        if self.follow { bottom } else { self.top.min(bottom) }
    }

    /// Show from `top`; at or past the bottom, follow again.
    fn scroll_to(&mut self, top: usize, height: usize)
    {
        let bottom = self.bottom(height);
        if top >= bottom {
            self.follow = true;
            self.top = bottom;
        } else {
            self.follow = false;
            self.top = top;
        }
    }
}

impl Pane for ConsolePane
{
    fn id(&self) -> PaneId
    {
        PaneId::Console
    }

    fn footer(&self, _view: &View<'_>) -> Option<String>
    {
        self.follow.then(|| "follow".to_owned())
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let height = usize::from(area.height);
        let width = usize::from(area.width);
        self.last_height.set(height);
        self.last_width.set(width);
        if self.lines.is_empty() {
            Paragraph::new(Line::styled("(press : to run a command)", view.style(Role::Dim))).render(area, buf);
            return;
        }
        let top = self.current_top(height);
        let rows = self
            .lines
            .iter()
            .skip(top)
            .flat_map(|entry| wrap(&entry.text, width).into_iter().map(move |row| (row, entry.role)))
            .take(height);
        for (index, (row, role)) in rows.enumerate() {
            let y = area.y + u16::try_from(index).unwrap_or(0);
            Line::styled(row, view.style(role)).render(Rect::new(area.x, y, area.width, 1), buf);
        }
    }

    fn handle_key(&mut self, key: KeyEvent, _model: &Model) -> KeyOutcome
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return KeyOutcome::Ignored;
        }
        let height = self.last_height.get().max(1);
        let top = self.current_top(height);
        let page = height.saturating_sub(1).max(1);
        let to = match key.code {
            KeyCode::Up | KeyCode::Char('k') => top.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => top.saturating_add(1),
            KeyCode::PageUp => top.saturating_sub(page),
            KeyCode::PageDown => top.saturating_add(page),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => usize::MAX,
            _ => return KeyOutcome::Ignored,
        };
        self.scroll_to(to, height);
        KeyOutcome::Handled(Vec::new())
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.lines.len()
    }

    fn help(&self) -> &'static [Help]
    {
        HELP
    }

    fn searchable(&self) -> Option<&dyn Searchable>
    {
        Some(self)
    }

    fn searchable_mut(&mut self) -> Option<&mut dyn Searchable>
    {
        Some(self)
    }

    fn engine(&mut self, update: &Update) -> bool
    {
        match update {
            Update::Console(entry) => {
                self.push(entry);
                true
            }
            _ => false,
        }
    }
}

impl Searchable for ConsolePane
{
    fn search_rows(&self, _model: &Model) -> Vec<String>
    {
        self.lines.iter().map(|entry| entry.text.clone()).collect()
    }

    fn search_origin(&self, _model: &Model) -> Option<usize>
    {
        self.current_top(self.last_height.get().max(1)).checked_sub(1)
    }

    /// Scroll so `row` is on screen, a third of the way down when it was off it.
    fn reveal(&mut self, row: usize, _model: &Model)
    {
        let height = self.last_height.get().max(1);
        let top = self.current_top(height);
        if !(top..top + height).contains(&row) {
            self.scroll_to(row.saturating_sub(height / 3), height);
        }
    }
}

/// `text` as rows at most `width` cells wide: broken at the last space that fits past the
/// row's first half, or mid-word when none does (a long path or value fills its rows),
/// continuation rows starting with [`INDENT`]. One row when it
/// fits or `width` is `0`.
pub(in crate::tui) fn wrap(text: &str, width: usize) -> Vec<String>
{
    if width == 0 || text.width() <= width {
        return vec![text.to_owned()];
    }
    let mut rows = Vec::new();
    let mut rest = text;
    let mut indent = "";
    loop {
        let room = width.saturating_sub(indent.len()).max(1);
        if rest.width() <= room {
            rows.push(format!("{indent}{rest}"));
            return rows;
        }
        let mut cells = 0;
        let mut cut = rest.len();
        let mut space = None;
        for (at, c) in rest.char_indices() {
            let w = c.width().unwrap_or(0);
            if cells + w > room {
                cut = at;
                break;
            }
            // A break past the row's first half; an earlier one would waste the row.
            if c == ' ' && cells * 2 >= room {
                space = Some(at);
            }
            cells += w;
        }
        let at = if rest.get(cut..).is_some_and(|tail| tail.starts_with(' ')) {
            cut
        } else {
            match space {
                Some(at) => at,
                // No space to break at: cut mid-word, at least one character.
                _ => cut.max(rest.chars().next().map_or(rest.len(), char::len_utf8)),
            }
        };
        let (row, tail) = rest.split_at(at);
        rows.push(format!("{indent}{}", row.trim_end()));
        rest = tail.trim_start_matches(' ');
        if rest.is_empty() {
            return rows;
        }
        indent = INDENT;
    }
}

#[cfg(test)]
mod tests;
