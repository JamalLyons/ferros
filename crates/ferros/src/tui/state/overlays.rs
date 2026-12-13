//! The overlays' keys: help ([`super::super::help`]), the stop history
//! ([`super::super::history`]) and the file and function picker ([`super::super::picker`]).

use crossterm::event::{KeyEvent, MouseEvent, MouseEventKind};

use super::super::history::HistoryKey;
use super::super::keymap::Action;
use super::super::mouse;
use super::super::msg::{Cmd, Listing};
use super::super::pane::PaneId;
use super::super::panes::source::roots;
use super::super::picker::{Entry, NOT_STOPPED, PickerKey};
use super::{AppState, Message, RunState};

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

impl AppState
{
    /// `o`: open the picker. At a stop whose list is not read yet, ask the driver for it;
    /// otherwise open the list read last, or say there is none before the first stop.
    pub(super) fn open_picker(&mut self) -> Vec<Cmd>
    {
        let stopped = self.model.run == RunState::Stopped;
        if stopped && !self.picker.read_at(self.model.stop_generation) && !self.picker.is_loading() {
            self.picker.open_loading();
            return vec![Cmd::Listing];
        }
        if self.picker.has_list() || self.picker.is_loading() {
            self.picker.open();
        } else {
            self.message = Some(Message::info(NOT_STOPPED));
        }
        Vec::new()
    }

    /// The driver's answer to [`Cmd::Listing`].
    pub(super) fn listed(&mut self, stop_generation: u64, listing: Result<Listing, String>)
    {
        match listing {
            Ok(listing) => {
                let roots = roots(&self.model);
                let entries = listing
                    .files
                    .iter()
                    .map(|file| Entry::file(file, &roots))
                    .chain(listing.functions.iter().map(|function| Entry::function(function, &roots)))
                    .collect();
                self.picker.loaded(stop_generation, entries, listing.total);
            }
            Err(error) => {
                self.picker.failed();
                self.message = Some(Message::error(format!("cannot list files and functions: {error}")));
            }
        }
    }

    /// A key while the picker is open: type, move, show the selected entry, or close.
    pub(super) fn picker_key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        if let Some(action @ (Action::Interrupt | Action::Redraw | Action::Suspend)) = self.keymap.global(key) {
            return self.action(action);
        }
        match self.picker.key(key) {
            PickerKey::Close => self.picker.close(),
            PickerKey::Changed => {}
            PickerKey::Show(file, line) => {
                self.picker.close();
                if self.panes.get_mut(PaneId::Source).show(&file, line, &self.model) {
                    self.focus = PaneId::Source;
                }
            }
            PickerKey::Ignored => return Vec::new(),
        }
        self.flow.redraw = true;
        Vec::new()
    }

    /// A mouse event while the picker is open: the wheel moves the selection, a click does
    /// nothing.
    pub(super) fn picker_mouse(&mut self, event: MouseEvent) -> Vec<Cmd>
    {
        let rows = match event.kind {
            MouseEventKind::ScrollUp => -mouse::SCROLL_LINES,
            MouseEventKind::ScrollDown => mouse::SCROLL_LINES,
            _ => return Vec::new(),
        };
        self.picker.move_by(isize::from(rows));
        self.flow.redraw = true;
        Vec::new()
    }
}
