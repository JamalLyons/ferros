//! The commands that open the Memory pane: `:memory <address or path>` and `m` on a
//! Variables row (`super::super::panes::memory`).

use super::super::commands::MemoryTarget;
use super::super::msg::{Cmd, ConsoleText, Update};
use super::super::pane::PaneId;
use super::{AppState, Message, RunState};

impl AppState
{
    /// `:memory <address>` shows it at once; `:memory <path>` asks the driver where the value
    /// points.
    pub(super) fn memory_line(&mut self, target: MemoryTarget, console: &mut ConsoleText) -> Vec<Cmd>
    {
        match target {
            MemoryTarget::Address(address) => {
                console.output = format!("memory at {address:#x}\n");
                self.engine(Update::MemoryAddress { path: None, address });
                Vec::new()
            }
            MemoryTarget::Path(_) if self.model.run != RunState::Stopped => {
                console.error = Some("the program is not stopped: values are read at a stop".to_owned());
                Vec::new()
            }
            MemoryTarget::Path(path) => vec![Cmd::MemoryOf(path)],
        }
    }

    /// `m` on a Variables row: show the memory its value points at.
    pub(super) fn memory_of(&mut self, path: String) -> Vec<Cmd>
    {
        self.flow.redraw = true;
        vec![Cmd::MemoryOf(path)]
    }

    /// The Memory pane took an address (`Pane::engine`): focus it, and say where a value's
    /// address came from.
    pub(super) fn memory_shown(&mut self, path: Option<String>, address: u64)
    {
        self.focus = PaneId::Memory;
        if let Some(path) = path {
            self.message = Some(Message::info(format!("memory at {path}: {address:#x}")));
        }
    }
}
