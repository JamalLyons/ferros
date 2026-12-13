//! The exited and lost-program states (`docs/design/tui.md`, "States, pending work and
//! errors").
//!
//! After an exit the panes keep the last stop's data, dimmed, and the hints offer
//! `r relaunch` and `q quit`. When the debugger loses the program
//! ([`Update::Lost`](super::super::msg::Update::Lost): waiting failed or the controller
//! stopped) the lost-program modal ([`super::super::modal`]) opens over the panes and takes
//! every key: `r` relaunches, `q` quits, and `Ctrl-C`, `Ctrl-L` and `Ctrl-Z` act as always.
//! The next stop closes it. A failed command's error goes to the message line.

use crossterm::event::KeyEvent;

use super::super::actions::run::Pending;
use super::super::modal::{LostModal, ModalKey};
use super::super::msg::Cmd;
use super::AppState;

impl AppState
{
    /// The debugger lost the program: close whatever is open and show the modal.
    pub(super) fn lose(&mut self, error: String)
    {
        self.help = None;
        self.confirm = None;
        self.command_line = None;
        self.search_line = None;
        // The modal says it; the message line would only repeat it, cut.
        self.message = None;
        self.lost = Some(LostModal::new(error, self.model.attached()));
    }

    /// A key while the lost-program modal is open: relaunch, quit, or one of the keys that
    /// act everywhere.
    pub(super) fn lost_key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        let Some(modal) = &self.lost else {
            return Vec::new();
        };
        match modal.action(self.keymap.global(key)) {
            ModalKey::Relaunch if self.pending.is_none() => {
                self.flow.redraw = true;
                self.send_run(Cmd::Relaunch, Pending::Relaunch)
            }
            ModalKey::Quit => self.quit_now(),
            ModalKey::Global(action) => self.action(action),
            ModalKey::Relaunch | ModalKey::Ignored => Vec::new(),
        }
    }
}
