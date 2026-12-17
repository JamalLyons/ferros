//! Applying what a run key decided ([`super::super::actions::run`]) to the [`AppState`]: send
//! the command and keep it pending, hint, ask, or quit; and clear the pending command when an
//! update answers it.

use std::time::Instant;

use super::super::actions::run::{self, Confirm, Outcome, Pending};
use super::super::msg::{Cmd, Update};
use super::{AppState, DOUBLE_CTRL_C, Message, QUIT_HINT, QUIT_PROMPT, RunState};

impl AppState
{
    /// `P`: turn catch panic the other way. Before the first stop and after the program
    /// ended there is nothing to change.
    pub(super) fn catch_panic(&self) -> Vec<Cmd>
    {
        if matches!(self.model.run, RunState::Starting | RunState::Exited) {
            return Vec::new();
        }
        vec![Cmd::SetBreakOnPanic(!self.model.break_on_panic)]
    }

    /// `u` (caller, `+1`) or `d` (callee, `-1`): select that frame of the stopped thread, or
    /// of the inspected async task's await chain.
    ///
    /// The index changes when the driver's [`Update::Frame`]
    /// arrives, so Source and Variables move with the stack. A step's stop selects the
    /// engine's frame again ([`Model::stopped`](super::Model::stopped)).
    pub(super) fn shift_frame(&self, delta: isize) -> Vec<Cmd>
    {
        if self.model.run != RunState::Stopped {
            return Vec::new();
        }
        // An inspected async task: move along its await chain instead.
        if let Some(task) = &self.model.task {
            return match task.frame.checked_add_signed(delta) {
                Some(next) if next < task.frames.len() => vec![Cmd::SelectAsyncFrame(next)],
                _ => Vec::new(),
            };
        }
        let Some(next) = self.model.selected_frame.checked_add_signed(delta) else {
            return Vec::new();
        };
        if next >= self.model.frames.len() {
            return Vec::new();
        }
        vec![Cmd::SelectFrame(next)]
    }

    /// Apply what a run key decided.
    pub(super) fn run_outcome(&mut self, outcome: Outcome) -> Vec<Cmd>
    {
        match outcome {
            Outcome::Send(cmd, pending) => self.send_run(cmd, pending),
            Outcome::Hint(hint) => {
                self.message = Some(Message::info(hint));
                Vec::new()
            }
            Outcome::Ask(confirm) => {
                self.confirm = Some(confirm);
                self.message = Some(Message::info(run::prompt(confirm)));
                Vec::new()
            }
            Outcome::Quit => self.quit_now(),
        }
    }

    /// Send a resume or relaunch; run keys wait for its answer.
    pub(super) fn send_run(&mut self, cmd: Cmd, pending: Pending) -> Vec<Cmd>
    {
        self.pending = Some(pending);
        self.message = None;
        vec![cmd]
    }

    /// Whether the program may be running: a resume succeeded or is in flight, or the
    /// startup lines may have resumed it before the first stop.
    pub(super) fn may_run(&self) -> bool
    {
        matches!(self.model.run, RunState::Running | RunState::Starting) || self.pending == Some(Pending::Resume)
    }

    /// Leave the loop and release the process.
    pub(super) fn quit_now(&mut self) -> Vec<Cmd>
    {
        self.flow.quit = true;
        vec![Cmd::Quit]
    }

    /// Clear [`pending`](Self::pending) when `update` answers it.
    pub(super) fn answer_pending(&mut self, update: &Update)
    {
        if self.pending.is_some_and(|pending| run::answered(pending, update)) {
            self.pending = None;
        }
    }

    /// `Ctrl-C` at `now`: interrupt a program that may run; at a stop, say how to quit, and
    /// ask [`QUIT_PROMPT`] when the last one was within [`DOUBLE_CTRL_C`].
    pub(super) fn ctrl_c(&mut self, now: Instant)
    {
        if self.may_run() {
            self.flow.interrupt = true;
            self.last_ctrl_c = None;
            return;
        }
        let double = self
            .last_ctrl_c
            .is_some_and(|last| now.saturating_duration_since(last) <= DOUBLE_CTRL_C);
        if double {
            self.last_ctrl_c = None;
            self.confirm = Some(Confirm::Quit);
            self.message = Some(Message::info(QUIT_PROMPT));
        } else {
            self.last_ctrl_c = Some(now);
            self.message = Some(Message::info(QUIT_HINT));
        }
    }
}
