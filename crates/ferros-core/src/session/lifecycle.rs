//! Process lifecycle: launch, attach, detach, resume and wait.

use std::time::{Duration, Instant};

use super::{ProcessOwnership, SIGKILL, Session, SessionState};
use crate::backend::{BackendError, DetachMode, LaunchSpec, ResumeRequest, StopEvent, ThreadAction};
use crate::error::{DebuggerError, Result};
use crate::types::{FrameOrigin, ProcessId, ThreadId};

#[derive(Clone, Copy)]
pub(super) enum SignalPolicy
{
    Forward,
    Suppress,
}

impl Session
{
    /// Typed error for `launch` and `attach` while a process exists.
    fn require_no_process(&self) -> Result<()>
    {
        match self.state {
            SessionState::NotStarted | SessionState::Exited => Ok(()),
            SessionState::Stopped | SessionState::Running => Err(DebuggerError::AlreadyAttached),
        }
    }

    /// Enter the initial stop of a new process.
    fn begin_process(&mut self, pid: ProcessId)
    {
        self.clear_process();
        self.error_returns.clear_record();
        // Earlier images may sit at other addresses; retain discovery options, not mappings.
        self.symbols.retain_images(&[]);
        self.loaded_images.clear();
        self.stop_generation = self.stop_generation.wrapping_add(1);
        self.pid = Some(pid);
        self.state = SessionState::Stopped;
        self.ownership = None;
        self.last_stop = None;
        self.sync_threads(None);
    }

    /// Start `spec.program`, stopped before its first instruction.
    ///
    /// Afterwards the session is [`SessionState::Stopped`], the first thread is
    /// selected and [`last_stop`](Self::last_stop) is `None`.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::AlreadyAttached`] while a process exists, or the backend's
    /// error (a [`BackendError::PermissionDenied`]
    /// surfaces as [`DebuggerError::PermissionDenied`]).
    pub fn launch(&mut self, spec: &LaunchSpec) -> Result<ProcessId>
    {
        self.require_no_process()?;
        let pid = self.backend.launch(spec)?;
        self.begin_process(pid);
        self.ownership = Some(ProcessOwnership::Launched);
        self.resolve_logical_breakpoints();
        self.sync_panic_hooks();
        self.sync_error_sites();
        self.sync_image_load_hook();
        Ok(pid)
    }

    /// Attach to the running process `pid` and stop it.
    ///
    /// Afterwards the session is [`SessionState::Stopped`], the first thread is
    /// selected and [`last_stop`](Self::last_stop) is `None`.
    ///
    /// # Errors
    ///
    /// As for [`launch`](Self::launch).
    pub fn attach(&mut self, pid: ProcessId) -> Result<()>
    {
        self.require_no_process()?;
        self.backend.attach(pid)?;
        self.begin_process(pid);
        self.ownership = Some(ProcessOwnership::Attached);
        self.resolve_logical_breakpoints();
        self.sync_panic_hooks();
        self.sync_error_sites();
        self.sync_image_load_hook();
        Ok(())
    }

    /// Remove every inserted trap, then release the process, which keeps running.
    ///
    /// Each inserted software breakpoint gets its original bytes back first; the
    /// backend knows nothing about them. On macOS this also resumes a target stopped
    /// before attach and may invoke its `SIGCONT` handler. Afterwards the session is
    /// [`SessionState::NotStarted`] and the breakpoint table is empty.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, or the backend's error. If restoring a trap fails, the process is
    /// not detached: breakpoints already restored are left disabled, the others stay
    /// inserted, and the session stays stopped. Every logical owner of a restored site
    /// is marked disabled, even if its other sites remain armed. If the backend's
    /// `detach` fails, every breakpoint is left disabled and the session stays stopped,
    /// except for [`BackendError::DetachCleanup`]: local teardown completed, so the session is
    /// cleared and becomes [`SessionState::NotStarted`] while returning the error. After
    /// a failed attempt, a later successful detach still re-enables, for the next run,
    /// the logical breakpoints that were enabled before the first attempt, unless they
    /// were disabled explicitly in between.
    ///
    /// Same as [`detach_with`](Self::detach_with) and [`DetachMode::Resume`].
    pub fn detach(&mut self) -> Result<()>
    {
        self.detach_with(DetachMode::Resume)
    }

    /// Remove every inserted trap, then release the process as `mode` says: running
    /// ([`DetachMode::Resume`], as [`detach`](Self::detach)) or stopped
    /// ([`DetachMode::LeaveSuspended`], see [`Backend::detach`](crate::backend::Backend::detach)
    /// for how a backend stops it). Everything else, errors included, is as for
    /// [`detach`](Self::detach).
    ///
    /// # Errors
    ///
    /// As for [`detach`](Self::detach).
    pub fn detach_with(&mut self, mode: DetachMode) -> Result<()>
    {
        self.require_stopped()?;
        // Restoring traps disables their logical owners while the process is still
        // ours. Successful teardown keeps source-breakpoint intent across runs, also
        // when an earlier detach attempt failed after it had disabled them.
        let mut enabled = self.detach_intent.take().unwrap_or_default();
        for breakpoint in &self.logical {
            if breakpoint.enabled && !enabled.contains(&breakpoint.id) {
                enabled.push(breakpoint.id);
            }
        }
        self.detach_intent = Some(enabled.clone());
        self.restore_all_traps()?;
        self.release_watchpoints()?;
        self.release_hardware_breakpoints()?;
        let detached = match self.backend.detach(mode) {
            Err(err @ BackendError::DetachCleanup(_)) => Err(err),
            Err(err) => return Err(err.into()),
            Ok(()) => Ok(()),
        };
        self.clear_process();
        for breakpoint in &mut self.logical {
            breakpoint.enabled = enabled.contains(&breakpoint.id);
        }
        self.state = SessionState::NotStarted;
        self.ownership = None;
        self.last_stop = None;
        detached.map_err(Into::into)
    }

    /// Continue every thread; the session becomes [`SessionState::Running`].
    ///
    /// As the backend contract requires, events still queued from the last stop (for
    /// example two threads that stopped at once) are drained first with a zero-timeout
    /// wait. If one is pending, the process is not resumed: the session still becomes
    /// running and the next [`wait`](Self::wait) returns that event. So does a stop that
    /// arrives after the drain, when the backend refuses the resume for it
    /// ([`BackendError::StopPending`]). A pending
    /// breakpoint stop at an address with no trap any more (none in the breakpoint table
    /// and none in memory) is dropped instead: it is left over from a source step's
    /// private trap that an interrupt raced, and the thread has not executed the
    /// instruction there yet.
    ///
    /// Once the stopped-state check passes, all held signals are discarded, even if
    /// another stop defers the resume or the backend cannot start it. A signal passed on
    /// without a stop ([`set_signal_pass`](Self::set_signal_pass)) is not held and is
    /// delivered all the same. Use
    /// [`resume_with_signal`](Self::resume_with_signal) to pass held signals on.
    ///
    /// Every thread that has hit the enabled breakpoint at its pc is stepped over it, one
    /// at a time in thread-list order, before continuing all threads. So is a thread at a
    /// breakpoint that was added, or armed again, at its pc, or whose pc was written to
    /// it, matching GDB: that is no hit. A thread that ran to the breakpoint and was stopped
    /// there by something else (an interrupt, another thread's stop, the end of an
    /// instruction step) has not hit it yet. It runs into the breakpoint, and the next
    /// [`wait`](Self::wait) reports the hit. The same holds for every kind of step.
    /// Disabled and removed breakpoints are skipped.
    /// `resume` performs these steps itself, waiting at most
    /// [`STEP_OVER_TIMEOUT`](super::STEP_OVER_TIMEOUT) for each, and then continues, so
    /// the program runs whether or not the caller calls [`wait`](Self::wait). A step that
    /// does not complete in time (its thread is blocked) is left running and
    /// [`wait`](Self::wait) finishes the sequence. Internal step stops are never reported;
    /// any other event that arrives during a step is returned by the next `wait`, and so is
    /// a backend `wait` error. Only real breakpoint events increment hit counts. A passed
    /// signal goes on its thread's step if it steps over, otherwise on the final continue.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, or the backend's error (the session then stays stopped).
    /// A failed initial step start restores the removed trap before returning the
    /// error; if that restoration also fails, the address entry and every logical owner
    /// are disabled (other sites may remain armed) and the restoration error is returned.
    /// A failed re-arm after step completion disables owners the same way. If a later
    /// step or the final continue fails to start after an internal step completed, the
    /// session is stopped (threads refreshed,
    /// [`last_stop`](Self::last_stop) `None`) and that error is returned.
    pub fn resume(&mut self) -> Result<()>
    {
        self.resume_request(SignalPolicy::Suppress)
    }

    /// Like [`resume`](Self::resume), but delivers held signals to their threads.
    ///
    /// A signal passed to a thread stopped at an enabled breakpoint runs that thread's
    /// whole handler with the other threads suspended, so the breakpoint is not counted
    /// again when the handler returns. A handler that waits for another thread blocks
    /// until interrupted. If the handler stops before returning (another breakpoint, an
    /// interrupt), the original breakpoint stays armed; when a later `resume` or
    /// `resume_with_signal` lets the handler return to it in the frame it interrupted,
    /// that return is not reported or counted: the original instruction is executed and
    /// the continue goes on. A `step_instruction` or source step started after the
    /// handler stopped gives this up, and so does removing or disabling that breakpoint;
    /// the return is then reported as a hit. So does a handler that never returns: when it
    /// leaves by `longjmp` or `siglongjmp` for the frame it interrupted or an outer one,
    /// the thread's next arrival at the breakpoint is a hit.
    ///
    /// The latest held signal for each thread is delivered once, when a backend resume
    /// lets that thread run. A thread that stays suspended keeps its signal. Deferred
    /// or failed starts keep signals for the threads that did not run, so a later
    /// forwarding resume can deliver them.
    ///
    /// # Errors
    ///
    /// As for [`resume`](Self::resume).
    pub fn resume_with_signal(&mut self) -> Result<()>
    {
        self.resume_request(SignalPolicy::Forward)
    }

    fn resume_request(&mut self, signal_policy: SignalPolicy) -> Result<()>
    {
        self.require_stopped()?;
        match signal_policy {
            SignalPolicy::Forward => self.carry_last_signal(),
            SignalPolicy::Suppress => {
                self.last_signal_taken = true;
                self.carried_signals.clear();
            }
        }
        let request = self.prepare_signals(ResumeRequest::continue_all(), signal_policy);
        self.interrupt_requested = false;
        self.late_steps.command_started();
        let started = self.continue_after_drain(&request, signal_policy);
        self.deferred = self.or_replaced(started)?;
        self.state = SessionState::Running;
        self.last_stop = None;
        self.reset_selected_frame();
        self.invalidate_stack_cache();
        let driven = self.drive_step_overs();
        self.defer_replaced(driven)
    }

    /// Transfer the last reported signal into the held list once, leaving the stop
    /// available for inspection even if the signal is later discarded.
    pub(super) fn carry_last_signal(&mut self)
    {
        if !self.last_signal_taken
            && let Some(StopEvent::Signal { thread, signal }) = self.last_stop
        {
            tracing::debug!(thread = thread.raw(), signal, "carrying the reported signal");
            self.carried_signals.retain(|(carried, _)| *carried != thread);
            self.carried_signals.push((thread, signal));
            self.last_signal_taken = true;
        }
    }

    /// Add held signals to a forwarding resume for the threads it allows to run.
    pub(super) fn prepare_signals(&self, mut request: ResumeRequest, signal_policy: SignalPolicy) -> ResumeRequest
    {
        if matches!(signal_policy, SignalPolicy::Forward) {
            request.signals = self
                .carried_signals
                .iter()
                .copied()
                .filter(|(thread, _)| request.action_for(*thread) != ThreadAction::Suspend)
                .collect();
            if !request.signals.is_empty() {
                tracing::debug!(signals = ?request.signals, "forwarding carried signals");
            }
        }
        request
    }

    /// Ask a running process to stop; returns immediately.
    ///
    /// The stop is reported by a later [`wait`](Self::wait), as
    /// [`StopEvent::Interrupted`] or as another event that raced it. While the process is
    /// stopped this does nothing and calls no backend method. The session state does not
    /// change until `wait` returns the event.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, or the backend's error (the
    /// state does not change).
    pub fn interrupt(&mut self) -> Result<()>
    {
        match self.state {
            SessionState::Stopped => Ok(()),
            SessionState::Running => {
                self.backend.interrupt()?;
                // A step plan or a source step may already have an internal stop queued, in
                // which case the backend does not deliver another; remember the request so
                // that stop ends the operation instead of starting the next instruction.
                self.interrupt_requested = self.step_plan.is_some()
                    || self.line_plan.is_some()
                    || self.handler_return.is_some()
                    || self.has_conditional_breakpoints()
                    || self.image_load_hook.is_some()
                    || self.error_returns.any()
                    || self.passing.any()
                    || self.removed_traps.any()
                    || self.late_steps.any()
                    || self.arrivals.any();
                Ok(())
            }
            SessionState::NotStarted | SessionState::Exited => Err(DebuggerError::NotAttached),
        }
    }

    /// Terminate the process, stopped or running, and return the event that records it.
    ///
    /// The backend reports no terminal event for a kill, so the session makes one:
    /// afterwards it is [`SessionState::Exited`], [`last_stop`](Self::last_stop) is
    /// `StopEvent::killed(SIGKILL)` (also the return value), and the pid,
    /// threads, selection and breakpoint table are cleared. Traps are not restored: the
    /// memory that held them is gone.
    ///
    /// If the process already ended while `resume` was stepping over a breakpoint (its
    /// terminal event is waiting for the next [`wait`](Self::wait)), nothing is killed:
    /// that event, for example `Exited { code }`, is recorded and returned instead.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, or the backend's error (the
    /// state and the breakpoint table do not change), except
    /// [`BackendError::KillCleanup`]: local teardown completed, so the session becomes
    /// [`SessionState::Exited`] and clears its process and breakpoints while returning
    /// the error. No terminal stop is fabricated when death/reaping was not confirmed.
    pub fn kill(&mut self) -> Result<StopEvent>
    {
        self.require_process()?;
        // A terminal event `resume` already took from the backend means the process is
        // gone and the backend has nothing left to kill: report how it really ended.
        if let Some(event) = self.deferred.take_if(|event| event.is_terminal()) {
            self.clear_process();
            self.state = SessionState::Exited;
            self.ownership = None;
            self.last_stop = Some(event.clone());
            return Ok(event);
        }
        let killed = match self.backend.kill() {
            Err(err @ BackendError::KillCleanup(_)) => Err(err),
            Err(err) => return Err(err.into()),
            Ok(()) => Ok(()),
        };
        self.clear_process();
        self.state = SessionState::Exited;
        self.ownership = None;
        if let Err(err) = killed {
            self.last_stop = None;
            return Err(err.into());
        }
        let event = StopEvent::killed(SIGKILL);
        self.last_stop = Some(event.clone());
        Ok(event)
    }

    /// Wait for the process to stop and return the event.
    ///
    /// - While running: `timeout = Some(d)` returns `Ok(None)` if nothing happened within
    ///   `d` (the session stays running); `None` blocks until an event arrives.
    /// - While stopped: returns an event still queued from the last stop, if any. With a
    ///   finite timeout `Ok(None)` means none is pending. With `timeout = None` the
    ///   backend is polled without blocking, and [`DebuggerError::NotRunning`] is returned
    ///   when nothing is pending, because the wait would never end.
    ///
    /// On an event the session becomes [`SessionState::Stopped`], or
    /// [`SessionState::Exited`] for a terminal event. A thread named by the event is
    /// selected. For [`StopEvent::Breakpoint`] the pc is mapped with
    /// [`Arch::pc_after_trap`](crate::arch::Arch::pc_after_trap), the returned event
    /// carries the mapped pc, and a hit is recorded on an enabled breakpoint at that
    /// address.
    ///
    /// A breakpoint hit that does not stop (a hit or value condition that fails, a
    /// logpoint) is consumed within this call too; with a timeout, a logpoint message
    /// ends the call early with `Ok(None)` so the caller can take it
    /// ([`take_logpoint_messages`](Self::take_logpoint_messages)). An error that is only recorded
    /// ([`set_error_catch`](Self::set_error_catch)) is consumed the same way.
    ///
    /// A breakpoint stop can arrive late: an interrupt stops a thread just as it reaches a
    /// breakpoint, and the stop comes only after that breakpoint is gone (a step's own, which
    /// ended with the step, or one deleted or disabled meanwhile). Such a stop is consumed
    /// within this call, and the run it cut short goes on. It is still returned when another
    /// enabled breakpoint or a trap of the program's own is at the address.
    ///
    /// The same goes for the completion of an instruction step that an interrupt or another
    /// stop ended: it does not end a later command. One that is queued with that stop is
    /// returned by a call made before the next command, if the caller asked for the step
    /// ([`step_instruction`](Self::step_instruction)).
    ///
    /// Internal breakpoint step completions are consumed within this call. The timeout
    /// covers the whole sequence; a timeout leaves it running for the next `wait`.
    /// Other stops restore the trap and abandon the sequence; terminal events discard
    /// it without touching memory. If an interrupt races an internal completion, that
    /// completion becomes [`StopEvent::Interrupted`] and execution is not continued.
    /// If starting a later step or the final continue fails, the session is stopped,
    /// threads are refreshed, and `last_stop` is `None`. If restoring a trap fails,
    /// that breakpoint is left disabled and the same error-state rule applies.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotRunning`] as
    /// described above, or the backend's error. A failed backend wait leaves the state
    /// unchanged; failures after an internal stop follow the stopped-state rule above.
    /// A failed trap re-arm disables the address entry and every logical owner; their
    /// other sites may remain armed.
    #[tracing::instrument(level = "debug", name = "wait", skip_all, fields(?timeout))]
    pub fn wait(&mut self, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        self.require_process()?;
        let started = Instant::now();
        // An internal resume refused for a stop that does not come at once (the target
        // died, its terminal event still on its way) waits no longer than the caller does;
        // the session then stays running for the next `wait` (#155).
        self.wait_deadline = timeout.and_then(|limit| started.checked_add(limit));
        let result = self.wait_until(started, timeout);
        self.wait_deadline = None;
        result
    }

    fn wait_until(&mut self, started: Instant, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        let mut first = true;
        // Changes a caller has not taken yet end no wait but the one that made them.
        let known_changes = self.breakpoint_changes.len();
        loop {
            let remaining = if first {
                timeout
            } else {
                timeout.map(|limit| limit.saturating_sub(started.elapsed()))
            };
            first = false;
            if self.state == SessionState::Running
                && let Some(error) = self.deferred_error.take()
            {
                return Err(error);
            }
            let event = match self.state {
                SessionState::Running => match self.deferred.take() {
                    Some(event) => {
                        tracing::debug!(?event, "taking a retained stop");
                        Some(event)
                    }
                    None => self.backend_wait(remaining)?,
                },
                _ => match timeout {
                    Some(_) => self.backend_wait(remaining)?,
                    None => Some(self.backend_wait(Some(Duration::ZERO))?.ok_or(DebuggerError::NotRunning)?),
                },
            };
            let Some(event) = event else {
                return Ok(None);
            };
            tracing::trace!(?event, "backend stop");
            let finished = self.finish_step(event);
            match self.or_replaced(finished) {
                Ok(Some(event)) => {
                    self.late_steps.command_ended();
                    let event = self.handle_stop(event);
                    tracing::debug!(?event, "reporting stop");
                    return Ok(Some(event));
                }
                Ok(None) => {
                    tracing::trace!("internal stop consumed, running on");
                    self.interrupt_requested = false;
                    // A logpoint printed or a pending breakpoint resolved while the
                    // program ran on: let a caller with a timeout publish it now instead
                    // of at the end of its wait.
                    if timeout.is_some()
                        && (!self.logpoint_messages.is_empty()
                            || self.breakpoint_changes.len() > known_changes
                            || started.elapsed() >= timeout.unwrap_or_default())
                    {
                        return Ok(None);
                    }
                }
                Err(error) => {
                    self.late_steps.command_ended();
                    self.interrupt_requested = false;
                    self.state = SessionState::Stopped;
                    self.sync_threads(None);
                    self.last_stop = None;
                    self.reset_selected_frame();
                    return Err(error);
                }
            }
        }
    }

    /// Apply a stop event to the session and return it as the caller sees it.
    fn handle_stop(&mut self, event: StopEvent) -> StopEvent
    {
        self.flush_logpoint_reports();
        self.interrupt_requested = false;
        self.reset_selected_frame();
        self.invalidate_stack_cache();
        if event.is_terminal() {
            self.clear_process();
            self.state = SessionState::Exited;
            self.last_stop = Some(event.clone());
            return event;
        }

        let event = match event {
            StopEvent::Breakpoint { thread, pc } => {
                let pc = self.arch().map_or(pc, |arch| arch.pc_after_trap(pc));
                StopEvent::Breakpoint { thread, pc }
            }
            other => other,
        };
        self.state = SessionState::Stopped;
        self.last_signal_taken = false;
        self.sync_threads(event.thread());
        if matches!(event, StopEvent::Exec { .. }) {
            self.begin_replaced_program();
        }
        // Also a hit the session made up (a source step that ended at a breakpoint).
        if let StopEvent::Breakpoint { thread, pc } = event {
            self.arrivals.hit(thread, pc);
        }
        let event = match event {
            StopEvent::Breakpoint { thread, pc } if self.panic_trap_enabled_at(pc) => {
                let message = self.read_panic_message(thread);
                StopEvent::Panic { thread, pc, message }
            }
            StopEvent::Breakpoint { thread, pc } => match self.error_stop(thread, pc) {
                Some((stop, frame)) => {
                    self.selected_frame = frame;
                    stop
                }
                None => {
                    self.breakpoints.record_hit(pc);
                    self.record_logical_hit(pc);
                    StopEvent::Breakpoint { thread, pc }
                }
            },
            StopEvent::Interrupted { thread: None } => {
                let thread = self.select_interrupt_thread();
                if let Some(chosen) = thread {
                    self.selected = Some(chosen);
                    self.reset_selected_frame();
                }
                StopEvent::Interrupted { thread }
            }
            other => other,
        };
        self.last_stop = Some(event.clone());
        self.sync_panic_hooks();
        self.sync_error_sites();
        self.sync_image_load_hook();
        event
    }

    /// Pick a thread to report for an [`StopEvent::Interrupted`] that named none.
    ///
    /// Prefers the first thread (in thread-list order, so the main thread first) whose
    /// innermost frame is user code, then the first thread with any user frame in its
    /// stack, then the first thread with any symbolized frame, and finally the existing
    /// selection or the first thread. Skips unwinding when there is at most one thread or
    /// no loaded images.
    fn select_interrupt_thread(&mut self) -> Option<ThreadId>
    {
        if self.threads.is_empty() {
            return None;
        }
        if self.threads.len() == 1 {
            return Some(self.threads[0]);
        }
        if self.load_images().is_err() || self.loaded_images.is_empty() {
            return self.selected.or_else(|| self.threads.first().copied());
        }

        const MAX_INTERRUPT_FRAMES: usize = 64;
        let threads = self.threads.clone();
        let mut first_user_in_stack = None;
        let mut first_symbolized = None;

        for thread in threads {
            let Ok(frames) = self.stack_trace_for(thread, MAX_INTERRUPT_FRAMES) else {
                continue;
            };
            if frames.first().is_some_and(|frame| frame.origin() == FrameOrigin::User) {
                return Some(thread);
            }
            if first_user_in_stack.is_none() && frames.iter().any(|frame| frame.origin() == FrameOrigin::User) {
                first_user_in_stack = Some(thread);
            }
            if first_symbolized.is_none() && frames.iter().any(|frame| frame.location.is_some() || frame.symbol.is_some()) {
                first_symbolized = Some(thread);
            }
        }

        first_user_in_stack
            .or(first_symbolized)
            .or(self.selected)
            .or_else(|| self.threads.first().copied())
    }
}
