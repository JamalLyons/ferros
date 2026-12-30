//! Completions of instruction steps that another stop already ended.
//!
//! An interrupt (or a signal, or another thread's stop) can end a command while a thread runs
//! one instruction. The thread may have executed it already: its completion is raised, and
//! comes later. It may be queued by the time the next command drains the backend, or be
//! published only once that command runs (issue #1514). Either way its step is over, so the
//! completion must not end, or stand in for a step of, a later command.
//!
//! `Session::backend_wait` drops it, and starts the run it cut short again, as for the late
//! stop of a removed trap (see `stale_traps`). A thread that raised a completion executes
//! nothing until that stop is answered, so a late one finds its thread exactly where the run
//! started. That tells it from the completion of a new step of the same thread, which has
//! moved. The one instruction that completes where it started branches to itself, and
//! running it again changes nothing.
//!
//! Only a `SingleStep` is ever dropped, once per ended step: a breakpoint, watchpoint, signal,
//! fault or exit is always returned.

use super::Session;
use crate::backend::{ResumeRequest, StopEvent, ThreadAction};
use crate::types::ThreadId;

/// The steps whose completion can still come, or came late.
#[derive(Debug, Default)]
pub(super) struct LateSteps
{
    /// The thread whose step another stop ended, until that stop is judged: it may be one
    /// the engine consumes, and the command that made the step goes on.
    cut: Option<ThreadId>,
    /// The thread of a `step_instruction` whose stop was another event. Until the next
    /// command, a queued completion is still returned by `Session::wait`.
    requested: Option<ThreadId>,
    /// Threads whose next completion, if it is a late one, is dropped.
    abandoned: Vec<ThreadId>,
}

impl LateSteps
{
    /// The step of `thread` is over: its completion, should it still come, is late.
    pub(super) fn abandon(&mut self, thread: ThreadId)
    {
        self.cut = self.cut.filter(|cut| *cut != thread);
        if !self.abandoned.contains(&thread) {
            self.abandoned.push(thread);
        }
    }

    /// Whether a late completion may still come.
    pub(super) fn any(&self) -> bool
    {
        !self.abandoned.is_empty()
    }

    /// Threads whose queued completion `backend_wait` drops while stopped.
    pub(super) fn abandoned(&self) -> &[ThreadId]
    {
        &self.abandoned
    }

    /// A resume started: a step an earlier, consumed stop cut short belongs to the command
    /// that goes on.
    pub(super) fn resumed(&mut self)
    {
        self.cut = None;
    }

    /// `event` is returned to the engine and ends `run`, if one was going.
    pub(super) fn stop_returned(&mut self, run: Option<&ResumeRequest>, event: &StopEvent)
    {
        if let Some(run) = run {
            self.cut = stepped_thread(run);
        }
        if let StopEvent::SingleStep { thread } = event {
            self.cut = self.cut.filter(|cut| cut != thread);
            self.requested = self.requested.filter(|requested| requested != thread);
        }
    }

    /// A stop is reported: the command is over, and the step it cut short with it.
    /// `requested` when that step was a `step_instruction` of the caller's.
    pub(super) fn command_ended(&mut self, requested: bool)
    {
        let Some(thread) = self.cut.take() else {
            return;
        };
        if requested {
            self.requested = Some(thread);
        } else {
            self.abandon(thread);
        }
    }

    /// The caller starts another command.
    pub(super) fn command_started(&mut self)
    {
        if let Some(thread) = self.requested.take() {
            self.abandon(thread);
        }
    }

    /// Forget the process.
    pub(super) fn clear(&mut self)
    {
        *self = Self::default();
    }
}

/// The thread `request` steps: the engine steps one at a time.
pub(super) fn stepped_thread(request: &ResumeRequest) -> Option<ThreadId>
{
    request
        .thread_actions
        .iter()
        .map(|(thread, _)| *thread)
        .find(|thread| request.action_for(*thread) == ThreadAction::Step)
}

impl Session
{
    /// Whether a step in progress is a `step_instruction` of the caller's. The session's own
    /// steps are a source step's, those that follow a handler's exit, and those over a
    /// breakpoint or a watched access, which are abandoned where their stop is judged.
    pub(super) fn step_is_requested(&self) -> bool
    {
        self.line_plan.is_none() && self.handler_exits.is_none()
    }

    /// Whether `event`, just taken from the backend, is the completion of a step that is over,
    /// to be dropped. Reads the thread's registers only after a step was cut short, and once.
    /// When they cannot be read, the stop is returned.
    pub(super) fn take_late_step(&mut self, event: &StopEvent) -> bool
    {
        let StopEvent::SingleStep { thread } = *event else {
            return false;
        };
        let Some(index) = self.late_steps.abandoned.iter().position(|abandoned| *abandoned == thread) else {
            return false;
        };
        // Taken off the list first: either way this was the last one that can be late.
        self.late_steps.abandoned.swap_remove(index);
        let moved = self.step_moved(thread).unwrap_or_else(|error| {
            tracing::debug!(thread = thread.raw(), "could not look for a late step: {error}");
            true
        });
        if moved {
            return false;
        }
        tracing::debug!(thread = thread.raw(), "dropping the late completion of a step that is over");
        true
    }
}
