//! The commands that act on Variables: `:expand <path>`, and the watch list (`:display <path>`,
//! `w` on a Variables row, `:undisplay <n>`; `super::super::watch`).

use super::super::msg::{Cmd, ConsoleText};
use super::super::pane::PaneId;
use super::{AppState, Message, RunState};

impl AppState
{
    /// `:expand <path>`: Variables opens the values on the way and selects it, focused.
    pub(super) fn expand(&mut self, path: &str, console: &mut ConsoleText) -> Vec<Cmd>
    {
        if self.model.run != RunState::Stopped {
            console.error = Some("the program is not stopped: values are read at a stop".to_owned());
            return Vec::new();
        }
        self.panes.get_mut(PaneId::Variables).expand_path(path);
        self.focus = PaneId::Variables;
        // The walk starts at once with the pages already loaded; `update` asks for the rest
        // (`wants`).
        Vec::new()
    }

    /// Add `path` to the watch list and send the list to the driver, which answers with
    /// its values at a stop. A path already watched only says so.
    pub(super) fn watch(&mut self, path: &str) -> Vec<Cmd>
    {
        self.flow.redraw = true;
        if !self.model.watches.add(path) {
            self.message = Some(Message::info(format!("already watching {}", path.trim())));
            return Vec::new();
        }
        self.message = Some(Message::info(format!("watching {}", path.trim())));
        self.layout.changed(&[PaneId::Variables], self.focus);
        vec![Cmd::SetWatches(self.model.watches.exprs())]
    }

    /// `:undisplay <n>`: remove the `n`th watch and send the list to the driver.
    pub(super) fn unwatch(&mut self, n: usize, console: &mut ConsoleText) -> Vec<Cmd>
    {
        let Some(expr) = self.model.watches.remove(n) else {
            console.error = Some(format!("no watch expression {n} (display lists the numbers)"));
            return Vec::new();
        };
        self.message = Some(Message::info(format!("stopped displaying {expr}")));
        vec![Cmd::SetWatches(self.model.watches.exprs())]
    }
}
