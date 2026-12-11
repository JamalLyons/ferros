//! An attached process (`ferros attach --tui`, `docs/design/tui.md`, U2): ferros did not start
//! it, so quitting never kills it.
//!
//! - `q` asks [`DETACH_PROMPT`]; `y` detaches, the process keeps running, and ferros prints
//!   `detached from process <pid>` after the terminal is restored. `:detach` does the same
//!   without asking.
//! - `c` continues (the REPL's `continue`, never `run`: an attached process has no entry
//!   stop), as from any stop ([`super::run::resume`]).
//! - `r` cannot relaunch it ([`super::run::ATTACHED_HINT`]).

use super::super::state::Model;
use super::run::{Confirm, Outcome};

/// What `q` asks for an attached process.
pub const DETACH_PROMPT: &str = "detach and leave it running? y detaches, any other key stays";

/// `q` for an attached process: ask before detaching. `None` when the process was launched.
#[must_use]
pub fn quit(model: &Model) -> Option<Outcome>
{
    model.attached().then_some(Outcome::Ask(Confirm::Detach))
}

#[cfg(test)]
mod tests
{
    use ferros_controller::{ProcessOwnership, SessionState, Status};

    use super::*;
    use crate::tui::state::RunState;

    fn model(ownership: ProcessOwnership) -> Model
    {
        Model {
            run: RunState::Stopped,
            status: Some(Status::new(SessionState::Stopped).ownership(Some(ownership))),
            ..Model::default()
        }
    }

    #[test]
    fn q_on_an_attach_asks_to_detach_and_leaves_a_launch_to_run_control()
    {
        assert_eq!(quit(&model(ProcessOwnership::Attached)), Some(Outcome::Ask(Confirm::Detach)));
        assert_eq!(quit(&model(ProcessOwnership::Launched)), None);
    }
}
