//! Pane 7 (Console): the transcript of `:` command lines and the REPL text they printed.
//!
//! Design: `docs/design/tui.md`, section 2 ("Panes") and "Command line and Console". Each
//! [`Update::Console`] adds its lines as the REPL prints them: the line after the prompt
//! (`(ferros) print x`), then its output, then `error: <message>` in the error role when it
//! failed. The stop a `:` line resumed into adds the REPL's stop lines when it arrives.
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

use super::super::msg::{ConsoleText, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::search::Searchable;
use super::super::state::Model;
use super::super::theme::Role;
use crate::repl::PROMPT;

/// The most transcript lines the pane keeps; older lines are dropped first.
pub const CAPACITY: usize = 4096;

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

    /// The last top line: the one that shows the newest line at the bottom.
    fn bottom(&self, height: usize) -> usize
    {
        self.lines.len().saturating_sub(height)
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
        self.last_height.set(height);
        if self.lines.is_empty() {
            Paragraph::new(Line::styled("(press : to run a command)", view.style(Role::Dim))).render(area, buf);
            return;
        }
        let top = self.current_top(height);
        for (row, entry) in self.lines.iter().skip(top).take(height).enumerate() {
            let y = area.y + u16::try_from(row).unwrap_or(0);
            Line::styled(entry.text.as_str(), view.style(entry.role)).render(Rect::new(area.x, y, area.width, 1), buf);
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

#[cfg(test)]
mod tests;
