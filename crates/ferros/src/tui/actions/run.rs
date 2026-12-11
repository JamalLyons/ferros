//! Run control: `c`/`F5`, `n`/`F10`, `s`/`F11`, `f`/`Shift-F11`, `i`, `r` and `q`
//! (`docs/design/tui.md`, "Keymap (normal mode)").
//!
//! Each key is decided here from the [`Model`] and what is in flight, as a pure function, and
//! [`AppState`](super::super::state::AppState) applies the answer:
//!
//! - the resume keys send [`Cmd::Resume`] at a stop (`c` from the entry stop is the REPL's
//!   `run`). Where the REPL would refuse them (the program runs, a resume or relaunch is in
//!   flight, the program is starting or has exited) the key does nothing but say why;
//! - `r` relaunches at once after the program exited and asks [`RELAUNCH_PROMPT`] while it
//!   lives; an attached process cannot be relaunched;
//! - `q` asks [`KILL_PROMPT`] when quitting would kill a launched program that is still
//!   alive, asks [`DETACH_PROMPT`] for an attached process ([`super::attach`]), and quits at
//!   once after an exit (nothing to kill).
//!
//! `Ctrl-C`/`F6` interrupts through the driver's interrupter (`state/`), so it reaches the
//! program even while the driver is blocked in a long request. Kill is `:kill` only.

use ferros_controller::ResumeMode;

use super::super::keymap::Action;
use super::super::msg::{Cmd, Update};
use super::super::state::{Model, RunState};
use super::attach::{self, DETACH_PROMPT};

/// What `r` asks while the program lives.
pub const RELAUNCH_PROMPT: &str = "relaunch? the program is killed and started again: y relaunches, any other key stays";

/// What `q` asks when quitting would kill a launched program.
pub const KILL_PROMPT: &str = "quit and kill the program? y quits, any other key stays";

/// What a resume key says while the program runs.
pub const RUNNING_HINT: &str = "the program is running: Ctrl-C interrupts it";

/// What a run key says while an earlier resume or relaunch has not been answered.
pub const IN_FLIGHT_HINT: &str = "waiting for the last run command: Ctrl-C interrupts";

/// What a resume key says before the first stop.
pub const STARTING_HINT: &str = "the program is starting: wait for its first stop";

/// What a resume key says after the program ended.
pub const EXITED_HINT: &str = "the program exited: r relaunches it, q quits";

/// What `r` says for an attached process.
pub const ATTACHED_HINT: &str = "an attached process cannot be relaunched";

/// What `i` says when no thread is selected.
pub const NO_THREAD_HINT: &str = "no thread is selected";

/// A run command sent and not answered yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending
{
    /// A resume: answered by the program running, stopping or exiting, or a refusal.
    Resume,
    /// A relaunch: answered by the new entry stop or a refusal (the kill's exit comes first).
    Relaunch,
}

/// A question on the message line: `y` does it, any other key closes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confirm
{
    /// Quit ferros ([`KILL_PROMPT`], or `Ctrl-C` twice at a stop).
    Quit,
    /// Kill the program and launch it again ([`RELAUNCH_PROMPT`]).
    Relaunch,
    /// Detach from an attached process and quit, leaving it running ([`DETACH_PROMPT`]).
    Detach,
}

/// What a run key does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome
{
    /// Send this to the driver; the command is in flight as `Pending`.
    Send(Cmd, Pending),
    /// Do nothing but show this on the message line.
    Hint(&'static str),
    /// Ask this question.
    Ask(Confirm),
    /// Quit now.
    Quit,
}

/// The resume a run action asks for, or `None` for an action that is not a resume.
fn resume_mode(action: Action, model: &Model) -> Option<Result<ResumeMode, &'static str>>
{
    Some(Ok(match action {
        Action::Continue => ResumeMode::Continue,
        Action::StepOver => ResumeMode::StepOver,
        Action::StepInto => ResumeMode::StepInto,
        Action::StepOut => ResumeMode::StepOut,
        Action::StepInstruction => match model.selected_thread {
            Some(thread) => ResumeMode::StepInstruction(thread),
            None => return Some(Err(NO_THREAD_HINT)),
        },
        _ => return None,
    }))
}

/// `c`, `n`, `s`, `f` or `i` (`action`) with `pending` in flight; `None` for an `action`
/// that is not a resume.
#[must_use]
pub fn resume(action: Action, model: &Model, pending: Option<Pending>) -> Option<Outcome>
{
    let mode = resume_mode(action, model)?;
    if pending.is_some() {
        return Some(Outcome::Hint(IN_FLIGHT_HINT));
    }
    Some(match model.run {
        RunState::Starting => Outcome::Hint(STARTING_HINT),
        RunState::Running => Outcome::Hint(RUNNING_HINT),
        RunState::Exited => Outcome::Hint(EXITED_HINT),
        RunState::Stopped => match mode {
            Ok(mode) => Outcome::Send(Cmd::Resume(mode), Pending::Resume),
            Err(hint) => Outcome::Hint(hint),
        },
    })
}

/// `r` with `pending` in flight.
#[must_use]
pub fn relaunch(model: &Model, pending: Option<Pending>) -> Outcome
{
    if pending.is_some() {
        return Outcome::Hint(IN_FLIGHT_HINT);
    }
    if model.attached() {
        return Outcome::Hint(ATTACHED_HINT);
    }
    match model.run {
        RunState::Starting => Outcome::Hint(STARTING_HINT),
        RunState::Exited => Outcome::Send(Cmd::Relaunch, Pending::Relaunch),
        RunState::Running | RunState::Stopped => Outcome::Ask(Confirm::Relaunch),
    }
}

/// `q`: ask first when quitting would kill a launched program that is alive or detach an
/// attached one.
#[must_use]
pub fn quit(model: &Model) -> Outcome
{
    if model.run == RunState::Exited {
        Outcome::Quit
    } else if let Some(outcome) = attach::quit(model) {
        outcome
    } else {
        Outcome::Ask(Confirm::Quit)
    }
}

/// The question `confirm` asks.
#[must_use]
pub const fn prompt(confirm: Confirm) -> &'static str
{
    match confirm {
        Confirm::Quit => KILL_PROMPT,
        Confirm::Relaunch => RELAUNCH_PROMPT,
        Confirm::Detach => DETACH_PROMPT,
    }
}

/// Whether `update` answers `pending`: the program runs, stopped or ended, or the command
/// was refused.
#[must_use]
pub const fn answered(pending: Pending, update: &Update) -> bool
{
    match pending {
        Pending::Resume => matches!(
            update,
            Update::Running { .. }
                | Update::Stopped(_)
                | Update::Exited(_)
                | Update::Refused(_)
                | Update::Failed(_)
                | Update::Lost(_)
        ),
        // The relaunch's kill publishes an exit first; only the new stop answers it.
        Pending::Relaunch => matches!(
            update,
            Update::Stopped(_) | Update::Refused(_) | Update::Failed(_) | Update::Lost(_)
        ),
    }
}

#[cfg(test)]
mod tests
{
    use ferros_controller::{ProcessOwnership, Status};

    use super::*;
    use crate::tui::test_util::MAIN_THREAD;

    fn model(run: RunState, ownership: ProcessOwnership) -> Model
    {
        Model {
            run,
            status: Some(Status::new(ferros_controller::SessionState::Stopped).ownership(Some(ownership))),
            selected_thread: Some(MAIN_THREAD),
            ..Model::default()
        }
    }

    #[test]
    fn at_a_stop_each_resume_key_sends_its_resume()
    {
        let stopped = model(RunState::Stopped, ProcessOwnership::Launched);
        let cases = [
            (Action::Continue, ResumeMode::Continue),
            (Action::StepOver, ResumeMode::StepOver),
            (Action::StepInto, ResumeMode::StepInto),
            (Action::StepOut, ResumeMode::StepOut),
            (Action::StepInstruction, ResumeMode::StepInstruction(MAIN_THREAD)),
        ];
        for (action, mode) in cases {
            assert_eq!(
                resume(action, &stopped, None),
                Some(Outcome::Send(Cmd::Resume(mode), Pending::Resume)),
                "{action:?}"
            );
        }
    }

    #[test]
    fn a_resume_key_where_the_repl_would_refuse_it_only_hints()
    {
        let launched = |run| model(run, ProcessOwnership::Launched);
        let stopped = launched(RunState::Stopped);
        assert_eq!(
            resume(Action::StepOver, &stopped, Some(Pending::Resume)),
            Some(Outcome::Hint(IN_FLIGHT_HINT))
        );
        assert_eq!(
            resume(Action::Continue, &stopped, Some(Pending::Relaunch)),
            Some(Outcome::Hint(IN_FLIGHT_HINT))
        );
        assert_eq!(
            resume(Action::Continue, &launched(RunState::Running), None),
            Some(Outcome::Hint(RUNNING_HINT))
        );
        assert_eq!(
            resume(Action::Continue, &launched(RunState::Starting), None),
            Some(Outcome::Hint(STARTING_HINT))
        );
        assert_eq!(
            resume(Action::StepInto, &launched(RunState::Exited), None),
            Some(Outcome::Hint(EXITED_HINT))
        );
        assert_eq!(resume(Action::Quit, &stopped, None), None, "not a resume");
        let mut threadless = launched(RunState::Stopped);
        threadless.selected_thread = None;
        assert_eq!(
            resume(Action::StepInstruction, &threadless, None),
            Some(Outcome::Hint(NO_THREAD_HINT))
        );
    }

    #[test]
    fn r_relaunches_after_an_exit_asks_while_alive_and_refuses_an_attach()
    {
        let launched = |run| model(run, ProcessOwnership::Launched);
        assert_eq!(
            relaunch(&launched(RunState::Exited), None),
            Outcome::Send(Cmd::Relaunch, Pending::Relaunch)
        );
        assert_eq!(relaunch(&launched(RunState::Stopped), None), Outcome::Ask(Confirm::Relaunch));
        assert_eq!(relaunch(&launched(RunState::Running), None), Outcome::Ask(Confirm::Relaunch));
        assert_eq!(
            relaunch(&launched(RunState::Exited), Some(Pending::Relaunch)),
            Outcome::Hint(IN_FLIGHT_HINT)
        );
        assert_eq!(
            relaunch(&model(RunState::Stopped, ProcessOwnership::Attached), None),
            Outcome::Hint(ATTACHED_HINT)
        );
    }

    #[test]
    fn q_asks_before_killing_a_live_launch_or_detaching_and_quits_at_once_after_an_exit()
    {
        for run in [RunState::Starting, RunState::Stopped, RunState::Running] {
            assert_eq!(
                quit(&model(run, ProcessOwnership::Launched)),
                Outcome::Ask(Confirm::Quit),
                "{run:?}"
            );
        }
        assert_eq!(quit(&model(RunState::Exited, ProcessOwnership::Launched)), Outcome::Quit);
        assert_eq!(
            quit(&model(RunState::Stopped, ProcessOwnership::Attached)),
            Outcome::Ask(Confirm::Detach)
        );
        assert_eq!(quit(&model(RunState::Exited, ProcessOwnership::Attached)), Outcome::Quit);
    }

    #[test]
    fn a_relaunch_is_answered_by_its_stop_not_by_the_kill_exit()
    {
        use ferros_controller::StopEvent;

        let exited = Update::Exited(StopEvent::Killed { signal: 9 });
        let refused = Update::Refused(String::new());
        let running = Update::Running { thread: None };
        assert!(!answered(Pending::Relaunch, &exited));
        assert!(answered(Pending::Relaunch, &refused));
        assert!(!answered(Pending::Relaunch, &running));
        assert!(answered(Pending::Resume, &running));
        assert!(answered(Pending::Resume, &exited));
        assert!(!answered(Pending::Resume, &Update::Message(String::new())));
    }
}
