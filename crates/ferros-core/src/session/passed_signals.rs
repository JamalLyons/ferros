//! Signals passed on to the program without a stop ([`Session::set_signal_pass`]).
//!
//! The backend stops the program for every signal and holds it. For a signal in the pass
//! list, `Session::backend_wait` takes that stop itself: once no other stop is queued it
//! starts the interrupted run again (the same request: a continue, or the step of one
//! thread), so a source step or a step over a breakpoint goes on as if nothing had come. A
//! step whose instruction had already run (a system call that raised the signal) is
//! complete instead: stepping again would run an instruction nobody sees.
//!
//! The signal is sent afresh ([`ResumeRequest::raised`]) by the first resume that
//! continues its thread. A resume that only steps the thread leaves it waiting: delivered
//! there, the step would land in the signal's handler instead of after the instruction.
//!
//! The late stop of a trap the session removed (`stale_traps`) and the late completion of a
//! step that is over (`late_steps`) cut a run short the same way, and the run starts again the
//! same way.

use std::time::{Duration, Instant};

use super::Session;
use super::late_steps::stepped_thread;
use crate::backend::{BackendError, BackendResult, ResumeRequest, StopEvent, ThreadAction};
use crate::error::Result;
use crate::types::{Address, ThreadId};

/// The signals a [`Session`] passes on without a stop, and what is left to do for them.
#[derive(Debug, Default)]
pub(super) struct Passing
{
    /// The signals passed on without a stop.
    pub(super) signals: Vec<i32>,
    /// Signals taken and not delivered yet. The same signal waits once per thread, as a
    /// pending signal does.
    pub(super) waiting: Vec<(ThreadId, i32)>,
    /// How many stops were taken without returning them, those of removed traps and late
    /// steps included, so a caller can tell that a wait took one.
    pub(super) taken: u64,
    /// The last resume the backend started, without its signals, until a stop ends it.
    run: Option<ResumeRequest>,
    /// The last pc read for a thread about to resume, until a resume starts. Kept rather
    /// than read again, so passing signals adds no backend call to a step.
    pub(super) known_pc: Option<(ThreadId, Address)>,
    /// The thread `run` steps and its pc before the step, when it was known.
    stepping: Option<(ThreadId, Address)>,
    /// A stop that was taken (a passed signal, a removed trap, a late step) cut `run` short,
    /// which must be started again.
    pub(super) rerun: bool,
}

impl Passing
{
    /// Whether any signal is passed on without a stop.
    pub(super) fn any(&self) -> bool
    {
        !self.signals.is_empty()
    }

    pub(super) fn passes_signal(&self, signal: i32) -> bool
    {
        self.signals.contains(&signal)
    }

    pub(super) fn passes(&self, event: &StopEvent) -> bool
    {
        matches!(event, StopEvent::Signal { signal, .. } if self.passes_signal(*signal))
    }

    /// `backend_wait` took a stop itself: the run it cut short, if one was going, must start
    /// again.
    fn note_taken(&mut self)
    {
        self.taken = self.taken.wrapping_add(1);
        self.rerun = self.run.is_some();
    }

    /// A stop ended the run.
    pub(super) fn clear_run(&mut self)
    {
        self.run = None;
        self.stepping = None;
        self.rerun = false;
    }

    /// Forget the process; the pass list stays.
    pub(super) fn clear_process(&mut self)
    {
        self.waiting.clear();
        self.known_pc = None;
        self.clear_run();
    }
}

impl Session
{
    /// Pass `signal` on to the program without a stop (`pass`), or stop for it.
    ///
    /// A passed signal is delivered as if no debugger were there: [`wait`](Self::wait)
    /// does not report it, a handler the program installed runs, and a step in progress
    /// goes on. A signal that arrives while its thread runs a single instruction is
    /// delivered by the next resume that lets the thread run freely. One still waiting at
    /// a detach is discarded, as a held signal is.
    ///
    /// The setting starts as the platform's
    /// [`passed_signals`](crate::runtime::TargetRuntime::passed_signals), may change in any
    /// state, applies to signals that arrive afterwards and survives a new process.
    pub fn set_signal_pass(&mut self, signal: i32, pass: bool)
    {
        self.passing.signals.retain(|passed| *passed != signal);
        if pass {
            self.passing.signals.push(signal);
            self.passing.signals.sort_unstable();
        }
    }

    /// The signals passed on without a stop, in ascending order (see [`set_signal_pass`](Self::set_signal_pass)).
    #[must_use]
    pub fn passed_signals(&self) -> &[i32]
    {
        &self.passing.signals
    }

    /// `Backend::wait`, minus the late completions of steps that are over (see `late_steps`),
    /// minus the signals passed on without a stop, and minus the late stops of removed traps
    /// (see `stale_traps`): the run such a stop cut short goes on (see `passed_signals`). A
    /// finite timeout covers the discarded stops and the next wait.
    pub(super) fn backend_wait(&mut self, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        let started = Instant::now();
        let left = || timeout.map(|limit| limit.saturating_sub(started.elapsed()));
        // A run left to start again (its restart failed or was refused) has the backend
        // stopped, where a wait without a timeout could block forever.
        let mut remaining = if self.passing.rerun { Some(Duration::ZERO) } else { timeout };
        loop {
            let event = self.backend.wait(remaining)?;
            if let Some(event) = &event {
                self.stop_generation = self.stop_generation.wrapping_add(1);
                self.invalidate_stack_cache();
                self.value_handles.clear();
                self.note_replaced_program(event);
            }
            if let Some(event) = &event
                && self.take_late_step(event)
            {
                self.passing.note_taken();
                remaining = if self.passing.rerun { Some(Duration::ZERO) } else { left() };
                continue;
            }
            match event {
                Some(StopEvent::Signal { thread, signal }) if self.passing.passes_signal(signal) => {
                    self.take_passed_signal(thread, signal);
                    // Other threads' stops come first; `rerun` once none is queued.
                    remaining = if self.passing.rerun { Some(Duration::ZERO) } else { left() };
                }
                Some(event) if self.take_removed_trap_stop(&event) => {
                    self.passing.note_taken();
                    remaining = if self.passing.rerun { Some(Duration::ZERO) } else { left() };
                }
                None if self.passing.rerun => {
                    if let Some(thread) = self.finished_step()? {
                        let event = StopEvent::SingleStep { thread };
                        self.end_run(&event);
                        // Its own completion, should it still come, is this one.
                        self.late_steps.abandon(thread);
                        return Ok(Some(event));
                    }
                    if self.interrupt_requested {
                        let event = StopEvent::Interrupted { thread: None };
                        self.end_run(&event);
                        return Ok(Some(event));
                    }
                    let restarted = self.rerun_after_passed()?;
                    remaining = left();
                    if !restarted && remaining.is_some_and(|remaining| remaining.is_zero()) {
                        return Ok(None);
                    }
                }
                event => {
                    if let Some(event) = &event {
                        self.end_run(event);
                    }
                    return Ok(event);
                }
            }
        }
    }

    /// `backend_wait` returns `event`, the backend's or one it makes up: the run is over.
    fn end_run(&mut self, event: &StopEvent)
    {
        let stepped = self.passing.run.as_ref().and_then(stepped_thread).map(|thread| {
            let start = self.passing.stepping.filter(|(stepping, _)| *stepping == thread);
            (thread, start.map(|(_, pc)| pc))
        });
        let requested = self.step_is_requested();
        self.late_steps.stop_returned(stepped, requested, event);
        self.passing.clear_run();
        self.removed_traps.stop_returned();
    }

    /// Take a passed signal's stop: keep the signal for delivery, and note that the run it
    /// cut short, if one was going, must start again.
    fn take_passed_signal(&mut self, thread: ThreadId, signal: i32)
    {
        tracing::debug!(thread = thread.raw(), signal, "passing a signal on without a stop");
        if !self.passing.waiting.contains(&(thread, signal)) {
            self.passing.waiting.push((thread, signal));
        }
        self.passing.note_taken();
    }

    /// Start `request` with the waiting signals of every thread it continues.
    pub(super) fn resume_with_passed(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        let mut request = request.clone();
        let (deliver, keep): (Vec<_>, Vec<_>) = self
            .passing
            .waiting
            .iter()
            .copied()
            .partition(|(thread, _)| request.action_for(*thread) == ThreadAction::Continue);
        // The same signal held and forwarded is one pending signal, not two.
        request.raised = deliver
            .into_iter()
            .filter(|(thread, signal)| request.signal_for(*thread) != Some(*signal))
            .collect();
        // Good for this resume only: after a refusal the caller may write the registers.
        let mut stepping = self
            .passing
            .known_pc
            .take()
            .filter(|(thread, _)| request.action_for(*thread) == ThreadAction::Step);
        // A late completion of this thread is told from this step's by the pc.
        if stepping.is_none()
            && let Some(thread) = stepped_thread(&request).filter(|thread| self.late_steps.owes(*thread))
        {
            stepping = self
                .backend
                .read_registers(thread)
                .ok()
                .map(|registers| (thread, registers.pc));
        }
        self.backend.resume(&request)?;
        self.passing.waiting = keep;
        self.passing.stepping = stepping;
        self.late_steps.run_started(&request, stepping.map(|(_, pc)| pc));
        request.signals.clear();
        request.raised.clear();
        self.passing.run = Some(request);
        self.passing.rerun = false;
        Ok(())
    }

    /// The thread whose instruction step `run` was, when a passed signal's stop came after
    /// the instruction had run. An instruction that branches to itself looks unfinished,
    /// and stepping it again changes nothing.
    fn finished_step(&mut self) -> Result<Option<ThreadId>>
    {
        let Some((thread, pc)) = self.passing.stepping else {
            return Ok(None);
        };
        Ok((self.backend.read_registers(thread)?.pc != pc).then_some(thread))
    }

    /// Start the run a passed signal cut short again; `false` when a stop came first (or
    /// the process died) and nothing ran, so the caller waits for that stop.
    fn rerun_after_passed(&mut self) -> Result<bool>
    {
        let Some(mut request) = self.passing.run.clone() else {
            self.passing.rerun = false;
            return Ok(true);
        };
        // A peer kept suspended may have exited since the request was made, and naming it
        // would fail the resume.
        if !request.thread_actions.is_empty() {
            let threads = self.backend.threads()?;
            request
                .thread_actions
                .retain(|(thread, action)| *action != ThreadAction::Suspend || threads.contains(thread));
        }
        // The step did not run (`finished_step`), so its pc is still the one before it.
        self.passing.known_pc = self.passing.stepping;
        match self.resume_with_passed(&request) {
            Ok(()) => Ok(true),
            Err(BackendError::StopPending | BackendError::InvalidState(_)) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }
}
