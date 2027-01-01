//! Resumable, serial step-overs of software breakpoints and hardware breakpoint sites.
//!
//! A thread resumed from a trap or a hardware breakpoint site would stop there again
//! without running. Each such thread is stepped alone first, with the trap's original
//! instruction back in memory, or with the hardware breakpoints cleared (see
//! `hardware_breakpoints`), and then the trap or the hardware breakpoints are put back.
//!
//! # Map of this file
//!
//! In source order:
//!
//! - `---- Plans ----`: `StepSite`, `HandlerReturn`, `Follow`, `StepPlan`, `Refusal`,
//!   `is_stop_pending`.
//! - `---- Sites and starting ----`: `runs_a_handler`, `steps_over_to_continue`,
//!   `breakpoint_at_pc`, `resume_backend`, `resume_backend_over`, `start_continue`,
//!   `start_plan`, `put_back_rendezvous`, `continue_handler`, `continue_after_drain`.
//! - `---- Refused resumes ----`: `refusal_limit`, `settle_refusal_cleanup`, `refused_wait`,
//!   `refusal`, `note_refusal_cleanup`, `retry_refused`, `continue_plan`.
//! - `---- Instruction steps ----`: `step_instruction`, `start_instruction_step`,
//!   `step_thread`, `enter_running`, `pending_event`.
//! - `---- Stops ----`: `drive_step_overs`, `finish_step`, `finish_breakpoint_condition`.
//! - `---- Handler returns and exits ----`: `note_handler_continue`, `release_handler_exits`,
//!   `retry_handler_cleanup`, `release_handler_exits_after_error`, `finish_handler_return`,
//!   `handler_return_stop`, `handler_exit_stop`, `follow_handler_exit`.
//! - `---- Completion ----`: `finish_breakpoint_step`.

use std::collections::VecDeque;

use super::exits::{ExitHooks, ExitStep};
use super::lifecycle::SignalPolicy;
use super::{Session, SessionState};
use crate::backend::{BackendError, BackendResult, ResumeRequest, StopEvent, ThreadAction};
use crate::breakpoints::{BreakpointEntry, BreakpointKind};
use crate::error::{DebuggerError, Result};
use crate::types::{Address, ThreadId};

// ---- Plans ----

#[derive(Clone)]
pub(super) struct StepSite
{
    thread: ThreadId,
    /// The thread's pc: the site.
    address: Address,
    /// The enabled software trap there, if any.
    pub(super) entry: Option<BreakpointEntry>,
    /// Whether an enabled hardware breakpoint is there too.
    pub(super) hardware: bool,
}

/// A step-resume whose signal handler stopped before returning (another breakpoint, an
/// interrupt): the handler's later return to `address` with `sp` is the rendezvous, not a
/// user hit.
pub(super) struct HandlerReturn
{
    thread: ThreadId,
    address: Address,
    sp: Address,
    /// The user's continue since the handler stopped, reissued after stepping over the
    /// original instruction. The signal policy applies to whatever is still held then.
    request: Option<(ResumeRequest, SignalPolicy)>,
}

impl HandlerReturn
{
    pub(super) fn address(&self) -> Address
    {
        self.address
    }

    pub(super) fn matches(&self, thread: ThreadId, address: Address) -> bool
    {
        self.thread == thread && self.address == address
    }
}

/// The next move after a stop of a pending handler return's exit traps.
enum Follow
{
    /// Single-step the handler's thread through the exit.
    Step,
    /// Reissue the user's continue.
    Continue,
    /// Report this stop.
    Report(StopEvent),
}

#[derive(Clone)]
pub(super) struct StepPlan
{
    current: StepSite,
    remaining: VecDeque<StepSite>,
    // None means the user requested a single step: report its completion.
    final_request: Option<ResumeRequest>,
    signal_return_sp: Option<Address>,
}

/// How long `refused_wait` waits for the stop a resume was refused for. The backend has
/// it queued already, so this bounds only the case where the target died meanwhile and
/// its terminal event is still being collected. Inside [`Session::wait`] the caller's
/// remaining timeout bounds it too (see `refusal`).
const REFUSED_STOP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(1);

/// What a resume the backend refused ([`BackendError::StopPending`]) comes to; nothing
/// ran. See `refusal`.
pub(super) enum Refusal
{
    /// The stop the resume was refused for, to report.
    Stop(StopEvent),
    /// It was one `pending_event` drops: drain the rest and resume again.
    Retry,
    /// Nothing came in time: the target died after the refusal and its terminal event is
    /// still on its way. The session runs on, as if the resume had started, and a later
    /// `wait` takes that event.
    Pending,
}

/// Whether `error` is the backend's refusal to resume because a stop arrived after the
/// session's last drain (see [`BackendError::StopPending`]).
pub(super) fn is_stop_pending(error: &DebuggerError) -> bool
{
    matches!(error, DebuggerError::Backend(BackendError::StopPending))
}

impl Session
{
    // ---- Sites and starting ----

    /// Whether `thread` runs a signal handler with the trap it was at armed, before the step
    /// over it.
    pub(super) fn runs_a_handler(&self, thread: ThreadId) -> bool
    {
        self.step_plan
            .as_ref()
            .is_some_and(|plan| plan.current.thread == thread && plan.signal_return_sp.is_some())
    }

    /// Whether a thread is being stepped over a breakpoint for a continue, not for a
    /// `step_instruction`.
    pub(super) fn steps_over_to_continue(&self) -> bool
    {
        self.step_plan.as_ref().is_some_and(|plan| plan.final_request.is_some())
    }

    /// The breakpoint `thread` must be stepped over to go on from its pc. `None` when it is at
    /// none, or has yet to hit the one it is at (see `arrivals`).
    fn breakpoint_at_pc(&mut self, thread: ThreadId) -> Result<Option<StepSite>>
    {
        let registers = self.backend.read_registers(thread)?;
        let arch = self.arch()?;
        let pc = arch.pc(&registers);
        self.passing.known_pc = Some((thread, pc));
        let entry = self
            .breakpoints
            .id_for_kind(pc, BreakpointKind::Software)
            .and_then(|id| self.breakpoints.get(id))
            .filter(|entry| entry.info.enabled)
            .cloned();
        let hardware = self.hardware_breakpoints_armed() && self.hardware_site_at(pc);
        if entry.is_none() && !hardware {
            return Ok(None);
        }
        if self.arrivals.is_ahead(thread, pc, arch.as_ref()) {
            tracing::debug!(thread = thread.raw(), %pc, "a thread has yet to hit the breakpoint it is at");
            return Ok(None);
        }
        if !self.arrivals.is_noted(thread, pc, arch.as_ref()) {
            self.arrivals.pass(thread, pc);
        }
        Ok(Some(StepSite {
            thread,
            address: pc,
            entry,
            hardware,
        }))
    }

    /// A successful resume consumes held signals for the threads it starts.
    ///
    /// This is every resume the backend actually starts, including an internal
    /// continue or step the caller does not make itself (a handler return, a
    /// breakpoint step-over, a line-step continuation). The process is running
    /// again: the session is [`SessionState::Running`](super::SessionState::Running),
    /// [`last_stop`](Self::last_stop) is cleared, and a frame selected at the previous
    /// stop no longer applies. A refused resume ran nothing and leaves the state and
    /// the selection as they were.
    pub(super) fn resume_backend(&mut self, request: &ResumeRequest) -> BackendResult<()>
    {
        // The step over a watched access can come in the middle of one over a breakpoint.
        let over = self.step_plan.as_ref().map(|plan| plan.current.thread);
        self.resume_backend_over(request, over)
    }

    /// `resume_backend`, with `over` the thread it takes over a breakpoint.
    fn resume_backend_over(&mut self, request: &ResumeRequest, over: Option<ThreadId>) -> BackendResult<()>
    {
        tracing::trace!(?request, "backend resume");
        self.resume_with_passed(request)?;
        self.arrivals.resumed(request, over);
        self.carried_signals
            .retain(|(thread, _)| request.action_for(*thread) == ThreadAction::Suspend);
        self.leave_stop();
        Ok(())
    }

    pub(super) fn start_continue(&mut self, request: ResumeRequest) -> Result<()>
    {
        if !self.hardware_breakpoints_armed() && !self.breakpoints.any_enabled() {
            return Ok(self.resume_backend(&request)?);
        }
        let mut sites = VecDeque::new();
        let mut refreshed = false;
        for thread in self.threads.clone() {
            if request.action_for(thread) == ThreadAction::Suspend {
                continue;
            }
            match self.breakpoint_at_pc(thread) {
                Ok(Some(site)) => sites.push_back(site),
                Ok(None) => {}
                // Threads may have run since `self.threads` was listed, so one in it may
                // have exited (#771). Only a fresh listing can say so: a thread missing
                // from it is skipped, and any other failure stands.
                Err(error) => {
                    if !refreshed {
                        let threads = self.backend.threads()?;
                        self.update_threads(threads);
                        refreshed = true;
                    }
                    if self.threads.contains(&thread) {
                        return Err(error);
                    }
                    tracing::debug!(thread = thread.raw(), "skipping a thread that exited: {error}");
                }
            }
        }
        if let Some(current) = sites.pop_front() {
            self.start_plan(StepPlan {
                current,
                remaining: sites,
                final_request: Some(request),
                signal_return_sp: None,
            })
        } else {
            Ok(self.resume_backend(&request)?)
        }
    }

    #[tracing::instrument(level = "debug", name = "breakpoint_step_over", skip_all, fields(
        thread = plan.current.thread.raw(),
        address = %plan.current.address,
        remaining = plan.remaining.len(),
    ))]
    fn start_plan(&mut self, mut plan: StepPlan) -> Result<()>
    {
        let site = &plan.current;
        let mut request = ResumeRequest::step(site.thread);
        let mut rendezvous = None;
        if let Some(final_request) = &mut plan.final_request
            && let Some(signal) = final_request.signal_for(site.thread)
        {
            // Deliver the signal with the original trap still armed. A Step with a
            // signal executes the handler's first instruction, not the instruction
            // under this trap. Wait for the handler to return to this exact frame
            // before removing the trap and executing the original instruction.
            tracing::debug!(signal, "delivering a carried signal with the trap armed");
            plan.signal_return_sp = Some(self.backend.read_registers(site.thread)?.sp);
            request = ResumeRequest::all(ThreadAction::Suspend)
                .with_thread(site.thread, ThreadAction::Continue)
                .with_signal(site.thread, signal);
            final_request.signals.retain(|(thread, _)| *thread != site.thread);
        } else {
            plan.signal_return_sp = None;
            self.passing.known_pc = Some((site.thread, site.address));
            // Removing the trap gives up a stopped handler's rendezvous there (see
            // `restore_original`), but only once the step really runs.
            rendezvous = self.handler_return.take_if(|pending| pending.address == site.address);
            if let Err(error) = self.lift_site(site) {
                self.put_back_rendezvous(rendezvous);
                return Err(error);
            }
        }
        if let Err(error) = self.resume_backend_over(&request, Some(site.thread)) {
            // The backend guarantees that a failed resume ran nothing: with the trap back,
            // the handler can still return to it.
            let rearmed = self.rearm(site);
            if rearmed.is_ok() {
                self.put_back_rendezvous(rendezvous);
            }
            // A refusal is still a refusal when the trap cannot be put back: the target
            // may have died after it, and the stop it was refused for (its terminal event)
            // is the caller's to report (#155; see `refusal`).
            if error == BackendError::StopPending {
                self.note_refusal_cleanup(rearmed);
            } else {
                rearmed?;
            }
            return Err(error.into());
        }
        self.step_plan = Some(plan);
        Ok(())
    }

    /// Put back the rendezvous `start_plan` took for a step that did not run. `None` means
    /// it took none, and a pending handler return at another address stays as it is.
    fn put_back_rendezvous(&mut self, rendezvous: Option<HandlerReturn>)
    {
        if rendezvous.is_some() {
            self.handler_return = rendezvous;
        }
    }

    /// Start a pending handler return's continue `request` (see `HandlerReturn`) in place
    /// of the user's resume it completes: the session consumed the handler's stop instead
    /// of reporting it. Apply the user's signal policy to the signals still held, including
    /// when the original continue was deferred or a step-over was cut short.
    fn continue_handler(&mut self, request: &ResumeRequest, signal_policy: SignalPolicy) -> Result<Option<StopEvent>>
    {
        self.retry_refused(|session| session.start_continue(session.prepare_signals(request.clone(), signal_policy)))
    }

    /// Drain the events still queued from the last stop, then start the continue of
    /// `request` (see `start_continue`); `Some(event)` instead when one is pending, for
    /// the caller to defer. A stop that arrives after the drain makes the backend refuse
    /// the resume ([`BackendError::StopPending`]); nothing ran, so the pending handler
    /// return is put back as before and that stop is taken (see `refusal`), or the resume
    /// tried again if it was one `pending_event` drops. When that stop does not come in
    /// time (the target died), `None` as for a started continue: a later `wait` takes
    /// the terminal event.
    pub(super) fn continue_after_drain(
        &mut self,
        request: &ResumeRequest,
        signal_policy: SignalPolicy,
    ) -> Result<Option<StopEvent>>
    {
        let deferred = loop {
            if let Some(event) = self.pending_event()? {
                break event;
            }
            self.retry_line_cleanup()?;
            self.retry_handler_cleanup()?;
            let noted = self.handler_return.as_ref().map(|pending| pending.request.clone());
            let armed = self.handler_exits.is_none();
            self.note_handler_continue(request, signal_policy)?;
            match self.start_continue(request.clone()) {
                Err(error) if is_stop_pending(&error) => {
                    if let (Some(pending), Some(noted)) = (&mut self.handler_return, noted) {
                        pending.request = noted;
                    }
                    if armed {
                        let released = self.release_handler_exits();
                        self.note_refusal_cleanup(released);
                    }
                    match self.refusal()? {
                        Refusal::Stop(event) => break event,
                        Refusal::Retry => {}
                        Refusal::Pending => return Ok(None),
                    }
                }
                started => {
                    if started.is_err() {
                        self.release_handler_exits_after_error();
                    }
                    return started.map(|()| None);
                }
            }
        };
        // If wait consumes this stop as a handler rendezvous, it completes the
        // deferred resume with the user's latest signal policy.
        if let Some(pending) = &mut self.handler_return
            && let Some((_, policy)) = &mut pending.request
        {
            *policy = signal_policy;
        }
        Ok(Some(deferred))
    }

    // ---- Refused resumes ----

    /// How long a refused resume waits for its stop: `REFUSED_STOP_TIMEOUT`, and inside
    /// [`Session::wait`] no longer than the caller's remaining timeout.
    fn refusal_limit(&self) -> std::time::Duration
    {
        self.wait_deadline.map_or(REFUSED_STOP_TIMEOUT, |deadline| {
            deadline
                .saturating_duration_since(std::time::Instant::now())
                .min(REFUSED_STOP_TIMEOUT)
        })
    }

    /// Combine a refused resume's outcome with the failure, if any, to put its traps
    /// back: the failure is returned when the resume would be tried again (or no outcome
    /// could be read), and only logged when a stop is reported or the target died.
    fn settle_refusal_cleanup(cleanup: Option<DebuggerError>, refusal: Result<Refusal>) -> Result<Refusal>
    {
        let Some(error) = cleanup else {
            return refusal;
        };
        match refusal {
            Ok(Refusal::Retry) => Err(error),
            Ok(refusal) => {
                tracing::warn!("could not put back the traps of a refused resume: {error}");
                Ok(refusal)
            }
            Err(other) => {
                tracing::warn!("could not put back the traps of a refused resume: {error}");
                Err(other)
            }
        }
    }

    /// Take the stop a resume was refused for. The backend has it queued, so a
    /// zero-timeout wait returns it, except in these cases. It may be one `backend_wait`
    /// takes itself (a late step's completion, a signal passed on without a stop): `Retry`.
    /// Or the target died after the refusal: the macOS backend then drops the dead task's
    /// nonterminal events and its terminal event may still be on its way, so the wait goes
    /// on for at most `limit`, and `Pending` when nothing came.
    fn refused_wait(&mut self, limit: std::time::Duration) -> Result<Refusal>
    {
        let passed = self.passing.taken;
        if let Some(event) = self.backend_wait(Some(std::time::Duration::ZERO))? {
            return Ok(Refusal::Stop(event));
        }
        if self.passing.taken != passed {
            return Ok(Refusal::Retry);
        }
        if limit.is_zero() {
            return Ok(Refusal::Pending);
        }
        Ok(self.backend_wait(Some(limit))?.map_or(Refusal::Pending, Refusal::Stop))
    }

    /// The stop the backend refused a resume for ([`BackendError::StopPending`]): it
    /// arrived after the last drain, and the next `wait` returns it. For `resume`,
    /// `step_instruction`, source steps, the next step and final continue of a step-over,
    /// and the internal resumes of a stopped handler's return, which retry the resume
    /// instead of failing: `Retry` when the stop is one `pending_event` drops, the rest of
    /// the queue being drained before the retry, and `Pending` when none came in time
    /// (#155).
    ///
    /// The wait is bounded by `REFUSED_STOP_TIMEOUT` and, inside [`Session::wait`], by the
    /// caller's remaining timeout, so a refused internal resume never blocks `wait` past
    /// it: a dead target's terminal event that is still on its way is left to the next
    /// `wait`.
    ///
    /// A failure to put the resume's traps back after the refusal (see
    /// `note_refusal_cleanup`) does not hide the stop: on a target that died after the
    /// refusal the writes fail, and its terminal event is what the caller must see. The
    /// failure is logged, and returned only when the resume would be tried again.
    pub(super) fn refusal(&mut self) -> Result<Refusal>
    {
        let cleanup = self.refusal_cleanup.take();
        let refusal = self.refused_wait(self.refusal_limit()).and_then(|refusal| match refusal {
            Refusal::Stop(event) if self.stale_trap(&event)? => Ok(Refusal::Retry),
            refusal => Ok(refusal),
        });
        match &refusal {
            Ok(Refusal::Stop(event)) => tracing::debug!(?event, "resume refused for a pending stop"),
            Ok(Refusal::Retry) => tracing::debug!("resume refused for a stale stop; retrying"),
            Ok(Refusal::Pending) => tracing::debug!("resume refused and no stop came in time"),
            Err(error) => tracing::debug!(%error, "resume refused; reading the stop failed"),
        }
        Self::settle_refusal_cleanup(cleanup, refusal)
    }

    /// Keep a failure to put back what a resume the backend refused had changed (a trap
    /// removed for a step-over, a temporary trap armed for it) for `refusal`, which takes
    /// the refused stop next. The first failure is kept.
    pub(super) fn note_refusal_cleanup(&mut self, cleanup: Result<()>)
    {
        if let Err(error) = cleanup {
            if self.refusal_cleanup.is_none() {
                self.refusal_cleanup = Some(error);
            } else {
                tracing::warn!("could not put back the traps of a refused resume: {error}");
            }
        }
    }

    /// Start an internal resume with `start`: `None` when it
    /// started, or was refused and no stop came in time (the target died: a later `wait`
    /// takes its terminal event, #155). Otherwise the stop it was refused for, to report
    /// instead, unless it is one `pending_event` drops (see `refusal`): the rest of the
    /// queue is drained and the resume started again (#165). A refused start ran nothing
    /// and left the rendezvous, carried signals and exit traps as they were.
    pub(super) fn retry_refused(&mut self, mut start: impl FnMut(&mut Self) -> Result<()>) -> Result<Option<StopEvent>>
    {
        loop {
            match start(self) {
                Ok(()) => return Ok(None),
                Err(error) if is_stop_pending(&error) => match self.refusal()? {
                    Refusal::Stop(event) => return Ok(Some(event)),
                    Refusal::Retry => {
                        if let Some(event) = self.pending_event()? {
                            return Ok(Some(event));
                        }
                    }
                    Refusal::Pending => return Ok(None),
                },
                Err(error) => return Err(error),
            }
        }
    }

    /// Start the next step of an internal step-over `plan`. If a stop arrived first, the
    /// backend runs nothing. A reportable stop ends the plan and is returned. When
    /// `pending_event` drops the stop (see `refusal`), retry after draining the queue
    /// (#158). If the target died and no stop comes in time, drop the plan and return
    /// `None`. A later `wait` takes the terminal event (#155).
    fn continue_plan(&mut self, plan: StepPlan) -> Result<Option<StopEvent>>
    {
        // A refused start discards its copy of the plan. A retry still needs that
        // thread's signal in the final request.
        self.retry_refused(|session| session.start_plan(plan.clone()))
    }

    // ---- Instruction steps ----

    /// Execute one instruction of `thread`, leaving every other thread suspended.
    ///
    /// Requires a stopped process. A pending event defers the step exactly as for
    /// [`resume`](Self::resume): the session becomes running, and the next
    /// [`wait`](Self::wait) returns that event without executing an instruction. That
    /// includes a stop the backend refuses the step for because it arrived after the
    /// drain. A pending breakpoint stop at an address that no longer holds a trap is
    /// dropped as for `resume`.
    /// At an enabled software breakpoint its original instruction is executed and the
    /// trap is restored before the stop is returned. Completion is reported as
    /// [`StopEvent::SingleStep`]. Other events are reported normally. The stepping
    /// thread's held signal is discarded when the step starts it; a deferred or failed
    /// start keeps it held. Peers keep their held signals.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::ThreadNotFound`] for an unknown thread, or a
    /// backend error. Failed starts follow the trap-restoration rules of
    /// [`resume`](Self::resume) and stay stopped. A failed re-arm disables the address
    /// entry and every logical owner; their other sites may remain armed.
    #[tracing::instrument(level = "debug", name = "step_instruction", skip(self), fields(thread = thread.raw()))]
    pub fn step_instruction(&mut self, thread: ThreadId) -> Result<()>
    {
        let started = self.start_instruction_step(thread);
        self.defer_replaced(started)
    }

    fn start_instruction_step(&mut self, thread: ThreadId) -> Result<()>
    {
        self.require_stopped()?;
        if !self.threads.contains(&thread) {
            return Err(DebuggerError::ThreadNotFound(thread.raw()));
        }
        self.carry_last_signal();
        self.interrupt_requested = false;
        self.late_steps.command_started();
        // An instruction step reports a handler's return like any other stop.
        self.handler_return = None;
        loop {
            if let Some(event) = self.pending_event()? {
                if self.swallow_queued_breakpoint(&event)? {
                    continue;
                }
                tracing::debug!(?event, "retaining a queued stop instead of stepping");
                self.deferred = Some(event);
                return self.enter_running();
            }
            self.retry_line_cleanup()?;
            self.retry_handler_cleanup()?;
            match self.step_thread(thread) {
                // A stop arrived after the drain and nothing ran: report it, or step again
                // if it was one `pending_event` drops or a swallowed breakpoint. If none
                // comes in time the target died: the session runs, and a later `wait`
                // takes its terminal event.
                Err(error) if is_stop_pending(&error) => match self.refusal()? {
                    Refusal::Stop(event) => {
                        if self.swallow_queued_breakpoint(&event)? {
                            continue;
                        }
                        self.deferred = Some(event);
                        return self.enter_running();
                    }
                    Refusal::Retry => {}
                    Refusal::Pending => return self.enter_running(),
                },
                started => {
                    started?;
                    return self.enter_running();
                }
            }
        }
    }

    /// Start one instruction step of `thread` with the others suspended, stepping over an
    /// enabled software breakpoint at its pc; its completion is a `SingleStep` of `thread`.
    fn step_thread(&mut self, thread: ThreadId) -> Result<()>
    {
        if let Some(current) = self.breakpoint_at_pc(thread)? {
            self.start_plan(StepPlan {
                current,
                remaining: VecDeque::new(),
                final_request: None,
                signal_return_sp: None,
            })
        } else {
            Ok(self.resume_backend(&ResumeRequest::step(thread))?)
        }
    }

    pub(super) fn enter_running(&mut self) -> Result<()>
    {
        self.leave_stop();
        Ok(())
    }

    /// The program runs: nothing of the last stop holds any more.
    fn leave_stop(&mut self)
    {
        self.state = SessionState::Running;
        self.last_stop = None;
        self.error_returns.forget_replaced();
        self.reset_selected_frame();
        self.invalidate_stack_cache();
    }

    /// An event still queued from the last stop, taken without blocking, for `resume`
    /// and `step_instruction`. A breakpoint stop of a private trap that is gone (see
    /// `stale_trap`) belongs to no request of the caller and is dropped; the thread has
    /// not executed the instruction there yet, so the resume runs it. Draining goes on
    /// until a reportable event or nothing is left.
    pub(super) fn pending_event(&mut self) -> Result<Option<StopEvent>>
    {
        while let Some(event) = self.backend_wait(Some(std::time::Duration::ZERO))? {
            if !self.stale_trap(&event)? {
                return Ok(Some(event));
            }
            tracing::debug!(?event, "dropping a stop of a private trap that is gone");
        }
        Ok(None)
    }

    // ---- Stops ----

    /// Drive the step-overs started by `resume` until the final continue is issued, so the
    /// program runs without the caller calling `wait`.
    ///
    /// Each step is awaited for at most [`STEP_OVER_TIMEOUT`](super::STEP_OVER_TIMEOUT);
    /// on a timeout the sequence is left to [`wait`](Self::wait). Another event (the step
    /// did not complete) or a backend `wait` error is kept for the next `wait`. A failure
    /// to start the next step or the final continue stops the session, as in `wait`.
    #[tracing::instrument(level = "debug", skip_all)]
    pub(super) fn drive_step_overs(&mut self) -> Result<()>
    {
        while self.step_plan.as_ref().is_some_and(|plan| plan.final_request.is_some()) {
            let event = match self.backend_wait(Some(super::STEP_OVER_TIMEOUT)) {
                Ok(Some(event)) => event,
                Ok(None) => return Ok(()),
                Err(error) => {
                    self.deferred_error = Some(error);
                    return Ok(());
                }
            };
            match self.finish_step(event) {
                Ok(None) => {}
                Ok(Some(event)) => {
                    self.deferred = Some(event);
                    return Ok(());
                }
                Err(error) => {
                    self.late_steps.command_ended();
                    self.state = SessionState::Stopped;
                    self.sync_threads(None);
                    self.last_stop = None;
                    self.reset_selected_frame();
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// None means an internal completion was consumed and execution resumed.
    #[tracing::instrument(level = "trace", skip(self))]
    pub(super) fn finish_step(&mut self, event: StopEvent) -> Result<Option<StopEvent>>
    {
        // Whatever was running went with the old program (see `replaced_program`).
        if matches!(event, StopEvent::Exec { .. }) {
            return Ok(Some(event));
        }
        // A watched access is stepped over first, with the trap of a step-over still out
        // of the way: the instruction under it is the one that made the access.
        let event = match self.finish_watchpoint(event) {
            Ok(Some(event)) => event,
            Ok(None) => return Ok(None),
            Err(error) => {
                if let Err(cleanup) = self.cancel_line_step() {
                    tracing::warn!("could not cancel a source step: {cleanup}");
                }
                self.release_handler_exits_after_error();
                return Err(error);
            }
        };
        let event = match self.finish_breakpoint_step(event) {
            Ok(event) => event,
            Err(error) => {
                if let Err(cleanup) = self.cancel_line_step() {
                    tracing::warn!("could not cancel a source step: {cleanup}");
                }
                self.release_handler_exits_after_error();
                return Err(error);
            }
        };
        match event {
            Some(event) if self.line_plan.is_none() => match self.finish_handler_return(event)? {
                Some(event) => self.finish_breakpoint_condition(event),
                None => Ok(None),
            },
            Some(event) => self.finish_line_step(event),
            None => Ok(None),
        }
    }

    /// Consume a breakpoint stop whose enabled logical breakpoints all carry an
    /// unsatisfied hit condition: count the hit, refresh the thread list, step over
    /// the trap, and continue. Returns `Ok(None)` when swallowed and execution resumed,
    /// or `Ok(Some(event))` for a stop to report (the original stop if any condition
    /// matched, `Interrupted` if an interrupt raced, or a concurrent stop drained from
    /// the backend).
    fn finish_breakpoint_condition(&mut self, mut event: StopEvent) -> Result<Option<StopEvent>>
    {
        if self.state != SessionState::Running {
            // A stop another thread left behind: only one that was never to be seen is taken.
            if let StopEvent::Breakpoint { thread, pc } = event
                && let address = self.arch()?.pc_after_trap(pc)
                && self.breakpoint_at(address).is_none()
                && self.is_error_trap(address)
                && self.swallow_breakpoint_hit(thread, address)
            {
                return Ok(None);
            }
            return Ok(Some(event));
        }
        loop {
            let StopEvent::Breakpoint { thread, pc } = event else {
                return Ok(Some(event));
            };
            let address = self.arch()?.pc_after_trap(pc);
            if !self.swallow_image_load_hit(thread, address) && !self.swallow_breakpoint_hit(thread, address) {
                return Ok(Some(event));
            }
            self.end_full_error_record();
            if self.interrupt_requested {
                return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
            }
            // Other threads' events reported with this stop belong to the caller (or
            // another conditional breakpoint to evaluate in the next iteration).
            if let Some(other) = self.pending_event()? {
                event = other;
                continue;
            }
            // Threads may have been spawned or exited since the last stop; `start_continue`
            // steps over traps only for the threads in `self.threads` (#585).
            let threads = self.backend.threads()?;
            self.update_threads(threads);
            // A `step_instruction` the stop cut short goes on as one (#1538).
            let resumed = if let Some(stepping) = self.late_steps.requested_cut() {
                if self.cut_step_ran(stepping)? {
                    return Ok(Some(StopEvent::SingleStep { thread: stepping }));
                }
                self.retry_refused(|session| session.step_thread(stepping))?
            } else {
                self.retry_refused(|session| {
                    session.start_continue(session.prepare_signals(ResumeRequest::continue_all(), SignalPolicy::Forward))
                })?
            };
            match resumed {
                None => return Ok(None),
                Some(other) => event = other,
            }
        }
    }

    // ---- Handler returns and exits ----

    /// Note the continue `request` for a pending handler return (see `HandlerReturn`), and
    /// trap the non-local exits of its thread for the continue, so a handler that leaves
    /// by `siglongjmp` gives the rendezvous up. Requires a stopped session.
    fn note_handler_continue(&mut self, request: &ResumeRequest, signal_policy: SignalPolicy) -> Result<()>
    {
        let Some(pending) = &mut self.handler_return else {
            return Ok(());
        };
        let mut request = request.clone();
        request.signals.clear();
        pending.request = Some((request, signal_policy));
        let thread = pending.thread;
        if self.handler_exits.is_none() {
            let mut exits = None;
            let armed = self.arm_exit_hooks(&mut exits, thread);
            if armed.is_err()
                && let Err(cleanup) = self.restore_exit_hooks(&mut exits)
            {
                tracing::warn!("could not remove a temporary exit breakpoint: {cleanup}");
            }
            self.handler_exits = exits;
            armed?;
        }
        Ok(())
    }

    /// Remove the exit traps of a pending handler return. They exist only while a continue
    /// runs; the backend is stopped whenever this is called. The hooks whose restore fails
    /// stay in `handler_exits` solely for `retry_handler_cleanup` before the next resume.
    fn release_handler_exits(&mut self) -> Result<()>
    {
        let mut exits = self.handler_exits.take();
        if exits.is_none() {
            return Ok(());
        }
        let state = std::mem::replace(&mut self.state, SessionState::Stopped);
        let result = self.restore_exit_hooks(&mut exits);
        self.state = state;
        self.handler_exits = exits;
        result
    }

    /// Remove the exit traps a failed release left (see `release_handler_exits`) before
    /// the process runs again. Requires a stopped session, where no continue is running
    /// for them: a pending handler return arms its exit traps afresh for the next one.
    pub(super) fn retry_handler_cleanup(&mut self) -> Result<()>
    {
        self.release_handler_exits()
    }

    /// Remove the exit traps of a pending handler return, logging a failure.
    pub(super) fn release_handler_exits_after_error(&mut self)
    {
        if let Err(cleanup) = self.release_handler_exits() {
            tracing::warn!("could not remove a temporary exit breakpoint: {cleanup}");
        }
    }

    /// A breakpoint stop that is a stopped handler's return to its step-resume trap, in the
    /// frame it interrupted, is consumed: the original instruction is stepped over and the
    /// user's continue reissued. So are the stops of the exit traps armed for the continue.
    /// Any other event is returned, and the exit traps are removed with it.
    fn finish_handler_return(&mut self, event: StopEvent) -> Result<Option<StopEvent>>
    {
        if event.is_terminal() {
            self.handler_return = None;
            self.handler_exits = None;
            return Ok(Some(event));
        }
        let result = self.handler_return_stop(event);
        if !matches!(result, Ok(None))
            && let Err(cleanup) = self.release_handler_exits()
        {
            if result.is_ok() {
                return Err(cleanup);
            }
            tracing::warn!("could not remove a temporary exit breakpoint: {cleanup}");
        }
        result
    }

    fn handler_return_stop(&mut self, event: StopEvent) -> Result<Option<StopEvent>>
    {
        if let Some(consumed) = self.handler_exit_stop(&event)? {
            return Ok(consumed);
        }
        let Some(pending) = &self.handler_return else {
            return Ok(Some(event));
        };
        let StopEvent::Breakpoint { thread, pc } = event else {
            return Ok(Some(event));
        };
        if thread != pending.thread || self.arch()?.pc_after_trap(pc) != pending.address {
            return Ok(Some(event));
        }
        let Some((request, signal_policy)) = pending.request.clone() else {
            return Ok(Some(event));
        };
        if self.backend.read_registers(thread)?.sp != pending.sp {
            return Ok(Some(event));
        }
        self.handler_return = None;
        if self.interrupt_requested {
            return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
        }
        // Other threads' events reported with this stop are the caller's, except a
        // breakpoint stop of a private trap that is gone (see `pending_event`), which
        // belongs to no request and is dropped (#165).
        if let Some(other) = self.pending_event()? {
            return Ok(Some(other));
        }
        // The rendezvous is over, and its exit traps with it.
        self.release_handler_exits()?;
        self.continue_handler(&request, signal_policy)
    }

    /// Consume `event` if it belongs to the exit traps of a pending handler return:
    /// `Some(None)` when it was consumed and execution goes on, `Some(Some(event))` for an
    /// event to report instead, `None` when it is not theirs.
    ///
    /// The handler's thread at an exit entry is single-stepped alone until it lands. A
    /// landing in the frame the handler interrupted or an outer one means the handler is
    /// gone without returning (`siglongjmp`), so the rendezvous is given up. Another thread
    /// at an exit trap steps over it.
    fn handler_exit_stop(&mut self, event: &StopEvent) -> Result<Option<Option<StopEvent>>>
    {
        let (Some(exits), Some(pending)) = (&self.handler_exits, &self.handler_return) else {
            return Ok(None);
        };
        if exits.cleanup_pending() {
            return Ok(None);
        }
        let Some((request, signal_policy)) = pending.request.clone() else {
            return Ok(None);
        };
        let (thread, interrupted_sp) = (exits.thread(), pending.sp);
        let stepped = exits.leaving() && *event == (StopEvent::SingleStep { thread });
        let Some(exits) = self.handler_exits.take() else {
            return Ok(None);
        };
        let hit = self.exit_hook_hit(&exits, event);
        self.handler_exits = Some(exits);
        let hit = hit?;
        if hit.is_none() && !stepped {
            return Ok(None);
        }
        if self.interrupt_requested {
            return Ok(Some(Some(StopEvent::Interrupted {
                thread: event.thread().or(Some(thread)),
            })));
        }
        // Other threads' events reported with this stop are the caller's, except a
        // breakpoint stop of a private trap that is gone (see `pending_event`), which is
        // dropped (#165).
        if let Some(other) = self.pending_event()? {
            return Ok(Some(Some(other)));
        }
        let Some(mut exits) = self.handler_exits.take() else {
            return Ok(None);
        };
        // Adding and removing traps needs a stopped session; the backend is stopped.
        // A resume started below leaves the process running, and that state must
        // outlive this temporary stop.
        let saved = std::mem::replace(&mut self.state, SessionState::Stopped);
        let follow = self.follow_handler_exit(&mut exits, hit, interrupted_sp);
        let mut exits = Some(exits);
        let result = follow.and_then(|follow| {
            if self.handler_return.is_none() {
                self.restore_exit_hooks(&mut exits)?;
            }
            match follow {
                Follow::Step => self.retry_refused(|session| session.step_thread(thread)),
                Follow::Continue => self.continue_handler(&request, signal_policy),
                Follow::Report(event) => Ok(Some(event)),
            }
        });
        if self.state != SessionState::Running {
            self.state = saved;
        }
        self.handler_exits = exits;
        result.map(Some)
    }

    /// What to do after a stop of a pending handler return's exit traps.
    fn follow_handler_exit(
        &mut self,
        exits: &mut ExitHooks,
        hit: Option<(ThreadId, usize)>,
        interrupted_sp: Address,
    ) -> Result<Follow>
    {
        let thread = exits.thread();
        match hit {
            Some((hit_thread, image)) if hit_thread == thread => {
                self.begin_exit(exits, image)?;
                return Ok(Follow::Step);
            }
            // Another thread at an exit trap: the continue steps it over the trap.
            Some(_) => return Ok(Follow::Continue),
            None => {}
        }
        match self.exit_stepped(exits)? {
            ExitStep::Stepping => Ok(Follow::Step),
            ExitStep::Landed { pc, sp } => {
                if sp >= interrupted_sp {
                    // The handler left the frame it interrupted without returning.
                    self.handler_return = None;
                }
                // A user breakpoint at the landing is that breakpoint's hit; the continue
                // must not step over it. One that does not stop is judged here, not by
                // `finish_breakpoint_condition`: the exit traps and the user's continue stay.
                if self.armed_site_at(pc) && !self.swallow_breakpoint_hit(thread, pc) {
                    return Ok(Follow::Report(StopEvent::Breakpoint { thread, pc }));
                }
                Ok(Follow::Continue)
            }
            ExitStep::Lost => Ok(Follow::Continue),
        }
    }

    // ---- Completion ----

    fn finish_breakpoint_step(&mut self, event: StopEvent) -> Result<Option<StopEvent>>
    {
        let Some(mut plan) = self.step_plan.take() else {
            return Ok(Some(event));
        };
        if event.is_terminal() {
            return Ok(Some(event));
        }
        if let Some(sp) = plan.signal_return_sp {
            if let StopEvent::Breakpoint { thread, pc } = event
                && thread == plan.current.thread
                && self.arch()?.pc_after_trap(pc) == plan.current.address
                && self.backend.read_registers(thread)?.sp == sp
            {
                // This trap is the step-resume rendezvous, not another user hit.
                plan.signal_return_sp = None;
                return self.continue_plan(plan);
            }
            // The handler stopped before returning. Remember the rendezvous so its later
            // return to this trap, in this frame, is not reported as a second hit.
            self.handler_return = Some(HandlerReturn {
                thread: plan.current.thread,
                address: plan.current.address,
                sp,
                request: None,
            });
            return Ok(Some(event));
        }
        let site = plan.current.clone();
        self.rearm(&site)?;
        if event
            != (StopEvent::SingleStep {
                thread: plan.current.thread,
            })
        {
            // The caller's own step ends only with the stop that is reported.
            if plan.final_request.is_some() {
                self.late_steps.abandon(plan.current.thread);
            }
            return Ok(Some(event));
        }
        // Executed: at an instruction that branches to itself the thread has arrived again.
        self.arrivals.left(plan.current.thread);
        // A step the caller asked for is reported as such, interrupt or not.
        if plan.final_request.is_none() {
            return Ok(Some(event));
        }
        if self.interrupt_requested {
            let thread = plan.current.thread;
            return Ok(Some(StopEvent::Interrupted { thread: Some(thread) }));
        }
        // The stop that completed the step may have reported other threads' events too;
        // the backend refuses to resume until they are drained, and they are the caller's,
        // except a breakpoint stop of a private trap that is gone (see `pending_event`),
        // which belongs to no request and is dropped (#158).
        if let Some(pending) = self.pending_event()? {
            return Ok(Some(pending));
        }
        if let Some(next) = plan.remaining.pop_front() {
            plan.current = next;
            return self.continue_plan(plan);
        }
        let Some(request) = plan.final_request else {
            return Ok(None);
        };
        self.retry_refused(|session| Ok(session.resume_backend(&request)?))
    }
}
