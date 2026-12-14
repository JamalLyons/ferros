//! The driver's half of hardware watchpoints: `W` on a Variables row
//! ([`Cmd::SetWatchpoint`]) and `x` on a watchpoint in the Breakpoints pane
//! ([`Cmd::DeleteWatchpoint`]).
//!
//! [`Cmd::SetWatchpoint`]: crate::tui::msg::Cmd::SetWatchpoint
//! [`Cmd::DeleteWatchpoint`]: crate::tui::msg::Cmd::DeleteWatchpoint

use ferros_controller::{Controller, Path, WatchAccess, WatchpointId};

use super::super::msg::Update;
use super::edit_refused;

/// Watch the value at `path` in the selected frame for writes. Answered with every
/// watchpoint and a message naming the new one, or a message saying why not.
pub fn set(controller: &Controller, path: &str) -> Vec<Update>
{
    let parsed = match Path::parse(path) {
        Ok(parsed) => parsed,
        Err(error) => return vec![Update::Message(format!("cannot watch {path}: {error}"))],
    };
    match controller.set_watchpoint(parsed, WatchAccess::Write) {
        Ok(watchpoint) => answer(
            controller,
            format!(
                "watchpoint {}: {} ({} bytes, {})",
                watchpoint.id,
                watchpoint.expression,
                watchpoint.len,
                watchpoint.access.as_str()
            ),
        ),
        Err(error) => vec![Update::Message(edit_refused(error, &format!("cannot watch {path}")))],
    }
}

/// Delete watchpoint `id`. Answered with every watchpoint and a message, or a message
/// saying why not.
pub fn delete(controller: &Controller, id: WatchpointId) -> Vec<Update>
{
    match controller.delete_watchpoint(id) {
        Ok(()) => answer(controller, format!("watchpoint {id} deleted")),
        Err(error) => vec![Update::Message(edit_refused(
            error,
            &format!("cannot delete watchpoint {id}"),
        ))],
    }
}

/// Every watchpoint, then `message`.
fn answer(controller: &Controller, message: String) -> Vec<Update>
{
    match controller.watchpoints() {
        Ok(watchpoints) => vec![Update::Watchpoints(watchpoints), Update::Message(message)],
        Err(error) => vec![Update::Message(format!("cannot read watchpoints: {error}"))],
    }
}
