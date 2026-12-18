//! Mouse input for [`LauncherState`]: clicks on tabs, fields, toggles and list rows, and
//! the wheel.

use crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;

use super::{LaunchField, LauncherAction, LauncherState, Tab};

impl LauncherState
{
    pub(super) fn handle_mouse(&mut self, mouse: MouseEvent) -> LauncherAction
    {
        let hits = self.hits.get();
        let point = Position::new(mouse.column, mouse.row);
        match mouse.kind {
            MouseEventKind::Down(MouseButton::Left) => {
                if hits.launch_tab.contains(point) {
                    return self.switch_tab(Tab::Launch);
                }
                if hits.attach_tab.contains(point) {
                    return self.switch_tab(Tab::Attach);
                }
                match self.tab {
                    Tab::Launch => {
                        let fields = [
                            (hits.program, LaunchField::Program),
                            (hits.args, LaunchField::Args),
                            (hits.cwd, LaunchField::Cwd),
                            (hits.env, LaunchField::Env),
                            (hits.resign, LaunchField::Resign),
                            (hits.stdin, LaunchField::Stdin),
                        ];
                        if let Some(&(_, field)) = fields.iter().find(|(area, _)| area.contains(point)) {
                            self.field = field;
                            self.completions.clear();
                            // A click on a toggle also flips it.
                            self.toggle(field);
                            return LauncherAction::Redraw;
                        }
                        if hits.list.contains(point) {
                            let row = usize::from(mouse.row - hits.list.y);
                            if self.completions.is_empty() {
                                let idx = self.recent_top.get() + row;
                                if idx < self.recent.entries().len() {
                                    self.field = LaunchField::Recent;
                                    self.recent_selected = idx;
                                    return LauncherAction::Redraw;
                                }
                            } else {
                                let idx = self.completion_top.get() + row;
                                if idx < self.completions.len() {
                                    self.completion_selected = idx;
                                    return LauncherAction::Redraw;
                                }
                            }
                        }
                    }
                    Tab::Attach => {
                        if hits.list.contains(point) {
                            let row = usize::from(mouse.row - hits.list.y);
                            let idx = self.process_top.get() + row;
                            if idx < self.filtered.len() {
                                self.process_selected = idx;
                                return LauncherAction::Redraw;
                            }
                        }
                    }
                }
            }
            MouseEventKind::ScrollDown => match self.tab {
                Tab::Launch if !self.completions.is_empty() => {
                    self.completion_selected = (self.completion_selected + 1).min(self.completions.len() - 1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch if !self.recent.entries().is_empty() => {
                    self.recent_selected = (self.recent_selected + 1).min(self.recent.entries().len() - 1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch => {}
                Tab::Attach => {
                    self.move_process(1);
                    return LauncherAction::Redraw;
                }
            },
            MouseEventKind::ScrollUp => match self.tab {
                Tab::Launch if !self.completions.is_empty() => {
                    self.completion_selected = self.completion_selected.saturating_sub(1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch if !self.recent.entries().is_empty() => {
                    self.recent_selected = self.recent_selected.saturating_sub(1);
                    return LauncherAction::Redraw;
                }
                Tab::Launch => {}
                Tab::Attach => {
                    self.move_process(-1);
                    return LauncherAction::Redraw;
                }
            },
            _ => {}
        }
        LauncherAction::None
    }
}
