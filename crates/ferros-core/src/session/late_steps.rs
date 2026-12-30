//! Completions of instruction steps that another stop already ended.
//!
//! An interrupt (or a signal, or another thread's stop) can end a command while a thread runs
//! one instruction. The thread may have executed it already: its completion is raised, and
//! comes later. It may be queued by the time the next command drains the backend, or be
//! published only once that command runs (issue #1514). Either way its step is over, so the
//! completion must not end, or stand in for a step of, a later command.
//!
//! The session remembers the thread of such a step until its completion came or can be told
//! from every other. The completion may also never come: the interrupt can beat the
//! instruction. So an entry only says that a `SingleStep` of that thread is worth a look. It
//! is dropped when it cannot answer the last step request, which has three cases:
//!
//! - No run since stepped the thread. No request is open.
//! - The last run stepped it, and at that run's first event the thread was still where the
//!   run found it. It has not executed the instruction, so the completion is the earlier
//!   step's. An instruction that branches to itself completes there too: then the event is
//!   returned, as it is when the registers cannot be read. (A jump through a register to
//!   itself is not recognized. Alone it is stepped once more; no real program holds one.)
//! - The last run stepped it, and the completion of that step was returned already. A backend
//!   can answer a completion before it publishes it, and then has two for one run.
//!
//! The thread is looked at once, when the run's first event is taken and before anyone can
//! act on it, so what is queued behind that event is judged by the run that made it, not by
//! registers written or runs started later. A thread that did execute its new step settles
//! the entry: it is gone with the next run.
//!
//! `Session::backend_wait` drops the event, and starts the run it cut short again, as for the
//! late stop of a removed trap (see `stale_traps`). Only a `SingleStep` is ever dropped: a
//! breakpoint, watchpoint, signal, fault or exit is always returned.

use super::Session;
use crate::backend::{ResumeRequest, StopEvent, ThreadAction};
use crate::error::Result;
use crate::types::{Address, ThreadId};

/// What the next `SingleStep` of a thread is, if one comes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next
{
    /// The completion of a step that is over.
    Late,
    /// The completion of the last run's step, which the thread executed.
    New,
    /// One too many: the last run's completion was returned already.
    Repeat,
}

/// A step another stop ended, before that stop is judged.
#[derive(Debug, Clone, Copy)]
struct Cut
{
    thread: ThreadId,
    /// The thread's pc before the step, when it was known.
    start: Option<Address>,
    /// Whether it was a `step_instruction` of the caller's.
    requested: bool,
}

/// The steps whose completion can still come, or came late.
#[derive(Debug, Clone, Default)]
pub(super) struct LateSteps
{
    /// The step another stop ended, until that stop is judged: it may be one the engine
    /// consumes, and the command that made the step goes on.
    cut: Option<Cut>,
    /// The thread of a `step_instruction` whose stop was another event. Until the next
    /// command, a queued completion is still returned by `Session::wait`.
    requested: Option<ThreadId>,
    /// Threads with a step that is over, and what their next completion is. At most one
    /// entry per thread.
    owed: Vec<(ThreadId, Next)>,
    /// The thread in `owed` that the run in progress steps, and its pc before (`None` when it
    /// could not be read), until the run's first event.
    stepping: Option<(ThreadId, Option<Address>)>,
}

impl LateSteps
{
    /// The step of `thread` is over: its completion, should it still come, is late.
    pub(super) fn abandon(&mut self, thread: ThreadId)
    {
        self.cut = self.cut.filter(|cut| cut.thread != thread);
        match self.owed.iter_mut().find(|(owed, _)| *owed == thread) {
            Some((_, next)) => *next = Next::Late,
            None => self.owed.push((thread, Next::Late)),
        }
    }

    /// Whether a completion may still have to be dropped.
    pub(super) fn any(&self) -> bool
    {
        !self.owed.is_empty()
    }

    pub(super) fn owes(&self, thread: ThreadId) -> bool
    {
        self.owed.iter().any(|(owed, _)| *owed == thread)
    }

    /// Whether the `SingleStep` of `thread` that comes next is to be dropped.
    pub(super) fn take(&mut self, thread: ThreadId) -> bool
    {
        let Some(index) = self.owed.iter().position(|(owed, _)| *owed == thread) else {
            return false;
        };
        if self.owed[index].1 == Next::New {
            self.owed[index].1 = Next::Repeat;
            return false;
        }
        self.owed.swap_remove(index);
        true
    }

    /// `request` started, with `pc` the pc of the thread it steps. A step that a consumed stop
    /// cut short is over too, though its command goes on, unless the caller waits for it.
    pub(super) fn run_started(&mut self, request: &ResumeRequest, pc: Option<Address>)
    {
        if let Some(cut) = self.cut.take()
            && !cut.requested
        {
            self.abandon(cut.thread);
        }
        self.owed.retain(|(_, next)| *next == Next::Late);
        self.stepping = stepped_thread(request)
            .filter(|thread| self.owes(*thread))
            .map(|thread| (thread, pc));
    }

    /// `event` is returned to the engine. It ends the run that stepped `stepped` (a thread and
    /// its pc before), if one was going; `requested` when that was a `step_instruction` of the
    /// caller's.
    pub(super) fn stop_returned(&mut self, stepped: Option<(ThreadId, Option<Address>)>, requested: bool, event: &StopEvent)
    {
        if let Some((thread, start)) = stepped {
            self.cut = Some(Cut {
                thread,
                start,
                requested,
            });
        }
        if let StopEvent::SingleStep { thread } = event {
            self.cut = self.cut.filter(|cut| cut.thread != *thread);
            self.requested = self.requested.filter(|requested| requested != thread);
        }
    }

    /// A stop is reported: the command is over, and the step it cut short with it.
    pub(super) fn command_ended(&mut self)
    {
        let Some(cut) = self.cut.take() else {
            return;
        };
        if cut.requested {
            self.requested = Some(cut.thread);
        } else {
            self.abandon(cut.thread);
        }
    }

    /// The thread of a `step_instruction` that a stop which is not judged yet cut short.
    pub(super) fn requested_cut(&self) -> Option<ThreadId>
    {
        self.cut.filter(|cut| cut.requested).map(|cut| cut.thread)
    }

    /// The caller starts another command.
    pub(super) fn command_started(&mut self)
    {
        if let Some(thread) = self.requested.take() {
            self.abandon(thread);
        }
    }

    /// Forget the threads that are not in `threads`: an id may name another thread later.
    pub(super) fn retain_threads(&mut self, threads: &[ThreadId])
    {
        self.owed.retain(|(thread, _)| threads.contains(thread));
        self.cut = self.cut.filter(|cut| threads.contains(&cut.thread));
        self.requested = self.requested.filter(|thread| threads.contains(thread));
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
    /// watched access or, for a continue, over a breakpoint.
    pub(super) fn step_is_requested(&self) -> bool
    {
        self.line_plan.is_none()
            && self.handler_exits.is_none()
            && !self.watches.is_stepping()
            && !self.steps_over_to_continue()
    }

    /// Whether `event`, just taken from the backend, is the completion of a step that is over,
    /// to be dropped.
    pub(super) fn take_late_step(&mut self, event: &StopEvent) -> bool
    {
        if let Some((thread, start)) = self.late_steps.stepping.take()
            && !event.is_terminal()
            && self.may_have_stepped(thread, start)
            && let Some((_, next)) = self.late_steps.owed.iter_mut().find(|(owed, _)| *owed == thread)
        {
            *next = Next::New;
        }
        let StopEvent::SingleStep { thread } = *event else {
            return false;
        };
        let late = self.late_steps.take(thread);
        if late {
            tracing::debug!(thread = thread.raw(), "dropping the late completion of a step that is over");
        }
        // A step over a breakpoint in progress takes note of its own completion.
        if late || self.step_plan.is_none() {
            self.left_late(thread);
        }
        late
    }

    /// Whether `thread` may have executed its instruction since a step of it started at
    /// `start`: it did if it moved. What cannot be read, or an instruction that branches to
    /// itself, proves nothing, and a step that may be real is not to be lost.
    fn may_have_stepped(&mut self, thread: ThreadId, start: Option<Address>) -> bool
    {
        let Some(start) = start else {
            return true;
        };
        let stayed = self.stayed_without_a_branch(thread, start);
        !stayed.unwrap_or_else(|error| {
            tracing::debug!(thread = thread.raw(), "could not look for a late step: {error}");
            false
        })
    }

    fn stayed_without_a_branch(&mut self, thread: ThreadId, start: Address) -> Result<bool>
    {
        let arch = self.arch()?;
        if arch.pc(&self.backend.read_registers(thread)?) != start {
            return Ok(false);
        }
        Ok(!self.branches_to_itself(start)?)
    }

    /// Whether the instruction at `address`, under a trap or not, is a direct branch to itself.
    pub(super) fn branches_to_itself(&mut self, address: Address) -> Result<bool>
    {
        let arch = self.arch()?;
        let mut instruction = self.backend.read_memory(address, arch.max_instruction_length())?;
        self.overlay_originals(address, &mut instruction);
        Ok(arch.decode_instruction(address, &instruction)?.branch_target == Some(address))
    }

    /// Whether the step of `thread` that a consumed stop just ended had run its instruction.
    /// It is over then: its own completion, should it still come, is late.
    pub(super) fn cut_step_ran(&mut self, thread: ThreadId) -> Result<bool>
    {
        let Some(Cut { start: Some(start), .. }) = self.late_steps.cut.filter(|cut| cut.thread == thread) else {
            return Ok(false);
        };
        let ran = self.backend.read_registers(thread)?.pc != start;
        if ran {
            self.late_steps.abandon(thread);
        }
        Ok(ran)
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    const THREAD: ThreadId = ThreadId::new(1);
    const START: Address = Address::new(0x1000);
    const STEPPED: StopEvent = StopEvent::SingleStep { thread: THREAD };
    const SIGNAL: StopEvent = StopEvent::Signal {
        thread: THREAD,
        signal: 30,
    };

    /// A step of `THREAD` that `event` ended.
    fn stepped(requested: bool, event: &StopEvent) -> LateSteps
    {
        let mut late = LateSteps::default();
        late.run_started(&ResumeRequest::step(THREAD), Some(START));
        late.stop_returned(Some((THREAD, Some(START))), requested, event);
        late
    }

    /// The stop was consumed and another run started: the completion is late, unless the
    /// caller waits for it.
    #[test]
    fn a_step_cut_by_a_consumed_stop_is_over_when_another_run_starts()
    {
        for requested in [false, true] {
            for request in [ResumeRequest::continue_all(), ResumeRequest::step(THREAD)] {
                let mut late = stepped(requested, &SIGNAL);
                late.run_started(&request, Some(START));
                assert_eq!(late.take(THREAD), !requested, "{request:?}");
                assert!(!late.take(THREAD), "one completion per step");
            }
        }
    }

    #[test]
    fn a_completed_step_owes_nothing()
    {
        for requested in [false, true] {
            let mut late = stepped(requested, &STEPPED);
            late.command_ended();
            late.command_started();
            assert!(!late.any());
        }
        // Its completion was queued behind the stop, and `wait` returned it.
        let mut late = stepped(true, &SIGNAL);
        late.command_ended();
        late.stop_returned(None, false, &STEPPED);
        late.command_started();
        assert!(!late.any());
    }

    #[test]
    fn an_exited_thread_owes_nothing()
    {
        let mut judged = stepped(true, &SIGNAL);
        judged.command_ended();
        let mut late = stepped(false, &SIGNAL);
        late.command_ended();
        for mut state in [stepped(false, &SIGNAL), judged, late] {
            state.retain_threads(&[]);
            state.command_ended();
            state.command_started();
            assert!(!state.any(), "{state:?}");
        }
    }
}
