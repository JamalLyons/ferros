//! The `/` search line's keys and `]`/`[`: searching the focused pane ([`super::super::search`]).

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use super::super::msg::Cmd;
use super::super::pane::PaneId;
use super::super::search::{self, Direction, Query};
use super::super::theme::Role;
use super::{AppState, Message, NO_SEARCH, SEARCH_WRAPPED, Search};

impl AppState
{
    /// A key while the `/` line is open: edit it, search (`Enter`) or close it (`Esc`).
    pub(super) fn search_key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        self.flow.redraw = true;
        let Some(line) = self.search_line.as_mut() else {
            return Vec::new();
        };
        match key.code {
            KeyCode::Esc => self.search_line = None,
            KeyCode::Backspace if line.is_empty() => self.search_line = None,
            KeyCode::Backspace => {
                line.pop();
            }
            KeyCode::Enter => {
                let line = self.search_line.take().unwrap_or_default();
                let query = Query::new(&line);
                if query.is_empty() {
                    return Vec::new();
                }
                self.search = Some(Search {
                    pane: self.focus,
                    query,
                    last: None,
                });
                return self.next_match(Direction::Forward);
            }
            KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => line.push(c),
            _ => {}
        }
        Vec::new()
    }

    /// `]` or `[` (and `Enter` on the `/` line): move the focused pane to the next or previous
    /// match of the search, wrapping around its rows, and say where it is.
    pub(super) fn next_match(&mut self, direction: Direction) -> Vec<Cmd>
    {
        let Some(search) = self.search.as_mut() else {
            self.message = Some(Message::info(NO_SEARCH));
            return Vec::new();
        };
        if search.pane != self.focus {
            // The search follows focus: `]` searches the pane now focused.
            search.pane = self.focus;
            search.last = None;
        }
        let Some(pane) = self.panes.get(self.focus).searchable() else {
            self.message = Some(Message::info(format!("nothing to search in {}", self.focus.title())));
            return Vec::new();
        };
        let rows = pane.search_rows(&self.model);
        let from = search.last.or_else(|| pane.search_origin(&self.model));
        let Some(found) = search::find(&rows, &search.query, from, direction) else {
            self.message = Some(Message::info(format!("no match for /{}", search.query.text())));
            return Vec::new();
        };
        search.last = Some(found.row);
        let position = format!("{}/{}", found.index, found.total);
        self.message = Some(if found.wrapped {
            Message {
                text: format!("{SEARCH_WRAPPED}  {position}"),
                role: Role::Warning,
            }
        } else {
            Message::info(format!("/{}  {position}", search.query.text()))
        });
        if let Some(pane) = self.panes.get_mut(self.focus).searchable_mut() {
            pane.reveal(found.row, &self.model);
        }
        Vec::new()
    }

    /// The user moved pane `id`: the next `]` or `[` there starts from where it now is.
    pub(super) fn moved(&mut self, id: PaneId)
    {
        if let Some(search) = self.search.as_mut().filter(|search| search.pane == id) {
            search.last = None;
        }
    }
}
