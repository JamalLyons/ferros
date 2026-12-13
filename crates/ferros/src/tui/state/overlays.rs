//! The overlays' keys: help ([`super::super::help`]) and the stop history
//! ([`super::super::history`]).

use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};

use super::super::history::HistoryKey;
use super::super::keymap::Action;
use super::super::mouse;
use super::super::msg::Cmd;
use super::super::pane::PaneId;
use super::{AppState, Message};

impl AppState
{
    /// A key while the help overlay is open: close it, scroll it, or one of the keys that
    /// act everywhere.
    pub(super) fn help_key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        match self.keymap.global(key) {
            Some(Action::Back | Action::Help | Action::Quit) => {
                self.help = None;
                self.flow.redraw = true;
                Vec::new()
            }
            Some(action @ (Action::Interrupt | Action::Redraw | Action::Suspend)) => self.action(action),
            _ => {
                if self.help.as_mut().is_some_and(|help| help.key(key)) {
                    self.flow.redraw = true;
                }
                Vec::new()
            }
        }
    }

    /// A key while the stop history is open: close it, move in it, show a stop's line, or
    /// one of the keys that act everywhere.
    pub(super) fn history_key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        match self.keymap.global(key) {
            Some(action @ (Action::Interrupt | Action::Redraw | Action::Suspend)) => return self.action(action),
            Some(Action::Back | Action::History | Action::Quit) => {
                self.stops.close();
                self.flow.redraw = true;
                return Vec::new();
            }
            _ => {}
        }
        match self.stops.key(key) {
            HistoryKey::Close => self.stops.close(),
            HistoryKey::Moved => {}
            HistoryKey::Show(file, line) => {
                self.stops.close();
                if self.panes.get_mut(PaneId::Source).show(&file, line, &self.model) {
                    self.focus = PaneId::Source;
                }
            }
            HistoryKey::NoLine(number) => {
                self.message = Some(Message::info(format!("stop {number} has no source line")));
            }
            HistoryKey::Ignored => return Vec::new(),
        }
        self.flow.redraw = true;
        Vec::new()
    }

    /// A mouse event while the stop history is open: the wheel moves the selection, a click
    /// does nothing.
    pub(super) fn history_mouse(&mut self, event: MouseEvent) -> Vec<Cmd>
    {
        let rows = match event.kind {
            MouseEventKind::ScrollUp => -mouse::SCROLL_LINES,
            MouseEventKind::ScrollDown => mouse::SCROLL_LINES,
            _ => return Vec::new(),
        };
        self.stops.move_by(isize::from(rows));
        self.flow.redraw = true;
        Vec::new()
    }
}
