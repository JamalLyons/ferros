//! The controller thread: owns the [`Session`], serves requests, publishes stops.
//!
//! Breakpoint hit-condition evaluation and silent auto-resume live in [`Session`], not
//! here: [`Session::wait`] owns hit counts, trap step-over, source-line plans, and
//! concurrent-stop draining, so swallowed hits never reach the worker and never publish
//! `Continued`/`Stopped` pairs. Modifying a breakpoint's hit condition, value condition
//! or log message is treated as a breakpoint edit (interrupted quietly while running;
//! during a step, held until it stops or refused, per [`ControllerOptions::step_edits`]).
//! Logpoint messages the session rendered are published as [`ControllerEvent::Log`]
//! after each wait, and before any stop.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Worker state ----`: `QUEUED_PER_SLICE`, `MAX_WAIT_FAILURES`, `MIN_WAIT_RETRY_DELAY`,
//!   `MAX_WAIT_RETRY_DELAY`, `Worker`, `Flow`.
//! - `---- Serving ----`: `impl Worker` (the loop, stops, the run's deadline, requests, run control, `run_to`).
//! - `---- Request helpers ----`: `wait_retry_delay`, `is_step`, `as_read`, `renders_values`, `is_edit_message`.

use std::collections::VecDeque;
#[cfg(any(test, feature = "test-util"))]
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use ferros_core::backend::{CapturedStream, DetachMode, OutputHandoff, StdioCapture, StopEvent};
use ferros_core::error::{DebuggerError, Result};
use ferros_core::session::{
    BreakpointHit, BreakpointLocation, LogicalBreakpointId, ProcessOwnership, ResolvedLocation, Session, SessionState,
};
use ferros_core::values::FormatOptions;

use super::deadline::Deadline;
use super::events::EventSender;
use super::notices::{self, Compiler, MissingSources, Notices};
use super::observe::Observer;
use super::stdio::{OutputStream, Readers};
use super::{
    ControllerEvent, ControllerOptions, Message, ReadRequest, Released, Request, Response, ResumeMode, Status,
    StepEditPolicy, Target, inspect,
};

// ---- Worker state ----
/// Most requests already queued that the worker serves after one wait slice before it
/// waits again, so a stream of requests cannot hold back the program's stop.
const QUEUED_PER_SLICE: usize = 16;

/// Consecutive failed [`Session::wait`] calls that leave the session running before the
/// worker reports [`ControllerEvent::WaitFailed`] and slows down to [`MAX_WAIT_RETRY_DELAY`].
pub(super) const MAX_WAIT_FAILURES: u32 = 5;

/// Minimum delay before retrying a failed wait, so a zero `wait_slice` cannot spin.
const MIN_WAIT_RETRY_DELAY: Duration = Duration::from_millis(5);

/// Cap on the backoff between failed waits, and the poll interval once
/// [`ControllerEvent::WaitFailed`] has been reported.
const MAX_WAIT_RETRY_DELAY: Duration = Duration::from_secs(1);

/// State of the controller thread.
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the worker's run state")]
pub(super) struct Worker
{
    session: Session,
    options: ControllerOptions,
    inbox: Receiver<Message>,
    publish: EventSender,
    target: Option<Target>,
    at_entry: bool,
    /// A resume succeeded and its stop has not been published.
    running: bool,
    /// How the outstanding resume let the program run. `None` while it is not running.
    /// A breakpoint edit during a step is held until that step's stop, instead of
    /// interrupting it into a continue.
    resume_mode: Option<ResumeMode>,
    /// Messages taken out of the inbox ahead of time, served before the next receive.
    /// Edits held for a step sit here until that stop is published.
    deferred: VecDeque<Message>,
    /// [`Request::Interrupt`] was served while the program was running and its stop has
    /// not been published. A breakpoint edit must not resume over that stop.
    user_interrupt: bool,
    /// An interrupt was issued while running and its stop has not been observed. No
    /// second interrupt is issued until then.
    interrupt_outstanding: bool,
    /// The time limit of the outstanding run, when it has one. Dropped with the run.
    deadline: Option<Deadline>,
    /// A breakpoint edit's internal stop, kept unpublished for a request queued ahead of
    /// a queued [`Request::Interrupt`] (see [`super::breakpoints::Outcome::Hold`]). The
    /// interrupt publishes it if the process is still stopped when it is served.
    held_stop: Option<StopEvent>,
    /// The breakpoint [`Request::RunTo`] set for the outstanding run; deleted at its stop.
    run_to: Option<LogicalBreakpointId>,
    /// The hit on the deleted [`Request::RunTo`] breakpoint the last stop was, so
    /// [`Request::StopDetails`] still names it. Cleared at the next resume or start.
    run_to_hit: Option<BreakpointHit>,
    /// End of the last wait slice that found nothing.
    idle_until: Instant,
    /// Consecutive failed [`Session::wait`] calls that left the session running.
    wait_failures: u32,
    /// [`ControllerEvent::WaitFailed`] has already been published for the current run's
    /// streak of wait failures, so later retries do not repeat it.
    wait_failed_reported: bool,
    /// A [`Request::WithSession`] task panicked; the worker shuts down.
    poisoned: bool,
    /// Dropped once the session is gone, for the [`Requester::shutdown`](super::Requester::shutdown)
    /// that ended the worker.
    shutdown_waiter: Option<Sender<()>>,
    /// Makes the stdout and stderr endpoints of each launch, when output is captured.
    capture: Option<Box<dyn StdioCapture>>,
    /// The reader threads of the last captured launch, until drained.
    readers: Option<Readers>,
    /// Readers of an ended program whose streams outlived the drain timeout (a descendant
    /// holds them). They keep publishing until the next start drops them.
    lingering: Option<Readers>,
    /// Captured streams whose reader threads failed to spawn; kept alive so the
    /// program's pipe read ends stay open instead of failing writes with `EPIPE`.
    held_streams: Vec<CapturedStream>,
    /// Keeps the last captured launch's streams read after the debugger exits, should
    /// that launch be detached; dropped once the program ended or another one started.
    handoff: Option<Box<dyn OutputHandoff>>,
    /// The last launch's stdin, when the platform connected it to a terminal; dropped once
    /// that program ended, was detached, or another start began.
    input: Option<Box<dyn std::io::Write + Send>>,
    /// Cross-stop frame snapshot cache, delta diffing, and pinned expressions (ADR 0004).
    observer: Observer,
    /// The warnings that go with the messages this worker answers.
    notices: Notices,
    /// The warning about the program's compiler, once per process.
    compiler: Compiler,
    /// The source files not found, each said once per process.
    missing_sources: MissingSources,
    /// Test-only seam: force spawning the reader thread for this stream to fail.
    #[cfg(any(test, feature = "test-util"))]
    fail_reader_spawn: Option<OutputStream>,
}

/// Whether the worker keeps serving after a message.
enum Flow
{
    Continue,
    Shutdown,
}

// ---- Serving ----
impl Worker
{
    pub(super) fn new(
        session: Session,
        options: ControllerOptions,
        inbox: Receiver<Message>,
        publish: EventSender,
        capture: Option<Box<dyn StdioCapture>>,
        #[cfg(any(test, feature = "test-util"))] fail_reader_spawn: Option<OutputStream>,
    ) -> Self
    {
        let mut session = session;
        session.set_step_filter(options.step_filter);
        if let Some(finder) = &options.source_maps {
            session.set_source_maps(Arc::clone(finder));
        }
        Self {
            session,
            options,
            inbox,
            publish,
            target: None,
            at_entry: false,
            running: false,
            resume_mode: None,
            deferred: VecDeque::new(),
            user_interrupt: false,
            interrupt_outstanding: false,
            deadline: None,
            held_stop: None,
            run_to: None,
            run_to_hit: None,
            idle_until: Instant::now(),
            wait_failures: 0,
            wait_failed_reported: false,
            poisoned: false,
            shutdown_waiter: None,
            capture,
            readers: None,
            lingering: None,
            held_streams: Vec::new(),
            handoff: None,
            input: None,
            observer: Observer::new(),
            notices: Notices::default(),
            compiler: Compiler::default(),
            missing_sources: MissingSources::default(),
            #[cfg(any(test, feature = "test-util"))]
            fail_reader_spawn,
        }
    }

    /// Serve requests until shutdown, then release the process.
    pub(super) fn run(mut self)
    {
        'serve: loop {
            if !self.running {
                let message = self
                    .deferred
                    .pop_front()
                    .unwrap_or_else(|| self.inbox.recv().unwrap_or(Message::Shutdown(None)));
                if let Flow::Shutdown = self.handle(message) {
                    break;
                }
                continue;
            }
            let idle = self.until_deadline(self.idle_until.saturating_duration_since(Instant::now()));
            if idle.is_zero() {
                // The slice is due. Wait before taking more requests, so requests that
                // keep arriving cannot hold back the stop; then serve what queued up.
                self.wait_slice();
                self.meet_deadline();
                for _ in 0..QUEUED_PER_SLICE {
                    // Nor may they hold back the deadline.
                    if self.until_deadline(Duration::MAX).is_zero() {
                        break;
                    }
                    let Some(message) = self.pop_ready().or_else(|| self.inbox.try_recv().ok()) else {
                        break;
                    };
                    if let Flow::Shutdown = self.handle(message) {
                        break 'serve;
                    }
                }
                continue;
            }
            // A backend whose wait returned early is not asked again before the slice is
            // over; requests are still served at once. Messages held back by a breakpoint
            // edit come first.
            let message = if let Some(message) = self.pop_ready() {
                message
            } else {
                match self.inbox.recv_timeout(idle) {
                    Ok(message) => message,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => Message::Shutdown(None),
                }
            };
            if let Flow::Shutdown = self.handle(message) {
                break;
            }
        }
        if let Err(error) = self.release() {
            tracing::warn!("releasing the process at controller shutdown failed: {error}");
        }
        // Dropping the session handles what release left (a running attached process); only
        // then is the process released, which is what the waiter waits for.
        let waiter = self.shutdown_waiter.take();
        drop(self);
        drop(waiter);
    }

    /// Serve one message.
    fn handle(&mut self, message: Message) -> Flow
    {
        match message {
            Message::Request(request, reply) => {
                // A step keeps running. Under `Hold` the edit is applied when its stop
                // arrives, before that stop is published, and answering waits until
                // then; under `Reject` it is refused at once and changes nothing.
                if self.hold_step_edit(&request) {
                    match self.options.step_edits {
                        StepEditPolicy::Hold => {
                            self.deferred.push_back(Message::Request(request, reply));
                            self.idle_until = Instant::now();
                        }
                        StepEditPolicy::Reject => {
                            let _ = reply.send(Err(DebuggerError::EditDuringStep));
                        }
                    }
                    return Flow::Continue;
                }
                let answer = self.serve(*request);
                if self.poisoned
                    && let Err(error) = self.release()
                {
                    tracing::warn!("releasing the process after a panicking task failed: {error}");
                }
                // The requester may have gone; the work is done either way.
                let _ = reply.send(answer);
                if self.poisoned { Flow::Shutdown } else { Flow::Continue }
            }
            Message::Shutdown(waiter) => {
                self.shutdown_waiter = waiter;
                Flow::Shutdown
            }
        }
    }

    /// Whether the worker is in an uninterrupted step and holding breakpoint edits until
    /// that step stops.
    ///
    /// A user interrupt already outstanding stops holding edits: that stop is the one to
    /// publish, and edits are applied in order while it is observed.
    fn holding_step_edits(&self) -> bool
    {
        self.running && !self.user_interrupt && self.resume_mode.is_some_and(is_step)
    }

    /// Whether `request` is a breakpoint edit sent during an in-progress step, which
    /// [`ControllerOptions::step_edits`] holds or rejects.
    fn hold_step_edit(&self, request: &Request) -> bool
    {
        self.holding_step_edits() && super::breakpoints::is_edit(request)
    }

    /// The next deferred message the running loop may serve.
    ///
    /// Edits held for a step stay queued, in order, until the step stops or a user
    /// interrupt is requested. A request that is not an edit is still served, so the
    /// step's wait is not blocked on the held edit's reply.
    fn pop_ready(&mut self) -> Option<Message>
    {
        if self.holding_step_edits() {
            let index = self.deferred.iter().position(|message| !is_edit_message(message))?;
            return self.deferred.remove(index);
        }
        self.deferred.pop_front()
    }

    /// Apply breakpoint edits held for a step. The session is already stopped.
    fn apply_held_edits(&mut self)
    {
        while self.deferred.front().is_some_and(is_edit_message) {
            let Some(Message::Request(request, reply)) = self.deferred.pop_front() else {
                break;
            };
            let answer = super::breakpoints::apply(&mut self.session, *request);
            let _ = reply.send(answer);
        }
    }

    /// Forget the outstanding resume and any interrupt whose stop was just observed,
    /// or abandoned because the run ended another way.
    fn clear_run(&mut self)
    {
        self.finish_run_to();
        self.run_to_hit = None;
        self.resume_mode = None;
        self.user_interrupt = false;
        self.interrupt_outstanding = false;
        self.deadline = None;
        self.held_stop = None;
        self.wait_failures = 0;
        self.wait_failed_reported = false;
    }

    /// Wait for the running program for one slice and publish its stop, if any.
    fn wait_slice(&mut self)
    {
        let started = Instant::now();
        let slice = self.until_deadline(self.options.wait_slice);
        let waited = self.session.wait(Some(slice));
        let logged = self.publish_logs();
        let reported = self.publish_log_reports();
        let changed = self.publish_breakpoint_changes();
        match waited {
            // A wait a logpoint or resolved breakpoint ended early is due again at once.
            Ok(None) if logged || reported || changed => {
                self.wait_failures = 0;
                self.wait_failed_reported = false;
                self.idle_until = Instant::now();
            }
            // A slice too long to add (`Duration::MAX`) leaves the next wait due at once;
            // that wait blocks for the whole slice anyway.
            Ok(None) => {
                self.wait_failures = 0;
                self.wait_failed_reported = false;
                self.idle_until = started.checked_add(slice).unwrap_or(started);
            }
            Ok(Some(event)) => {
                self.wait_failures = 0;
                self.wait_failed_reported = false;
                self.running = false;
                // The session is stopped. Plant held edits before the front end sees
                // the stop, then answer those requests.
                self.apply_held_edits();
                self.publish_stop(event);
            }
            Err(error) => self.handle_wait_error(error, started),
        }
    }

    /// `longest`, or the time until the run's deadline needs the worker when that is less.
    fn until_deadline(&self, longest: Duration) -> Duration
    {
        self.deadline
            .as_ref()
            .and_then(Deadline::left)
            .map_or(longest, |left| left.min(longest))
    }

    /// Act on the run's deadline if it passed and the wait before this found no stop:
    /// interrupt the program, once, and say so if it then does not stop.
    fn meet_deadline(&mut self)
    {
        let Some(deadline) = self.deadline.as_mut().filter(|_| self.running) else {
            return;
        };
        let grace = self.options.deadline_stop_timeout;
        if deadline.must_interrupt() {
            let sent = if self.interrupt_outstanding {
                Ok(())
            } else {
                self.session.interrupt()
            };
            // An interrupt fails when the program has just ended, or cannot be stopped. The
            // next waits tell which.
            if let Err(error) = &sent {
                tracing::debug!("the interrupt at the deadline failed: {error}");
            }
            self.interrupt_outstanding |= sent.is_ok();
            deadline.interrupted(sent.err(), grace);
            self.idle_until = Instant::now();
        } else if let Some(error) = deadline.give_up(grace) {
            let _ = self.publish.send(ControllerEvent::TimedOutRunning(error));
        }
    }

    /// Whether `event`, which ended the run, is the stop of its deadline's interrupt and no
    /// caller asked for one. The run's deadline is over either way.
    fn take_timeout(&mut self, event: &StopEvent) -> bool
    {
        let stopping = self.deadline.take().is_some_and(|deadline| deadline.is_stopping());
        if !stopping || self.user_interrupt || !matches!(event, StopEvent::Interrupted { .. }) {
            return false;
        }
        // An interrupt sent while that stop was on its way is answered by it.
        self.deferred.extend(self.inbox.try_iter());
        !super::breakpoints::interrupt_is_queued(&self.deferred)
    }

    /// Handle an error from [`Session::wait`], keeping `self.running` aligned with
    /// [`Session::state`].
    ///
    /// When the session is no longer [`SessionState::Running`] (for example, a failure
    /// after an internal stop left it [`SessionState::Stopped`]), the worker stops
    /// waiting and publishes [`ControllerEvent::WaitStopped`].
    ///
    /// When the session is still [`SessionState::Running`], the worker keeps waiting
    /// with bounded backoff. After [`MAX_WAIT_FAILURES`] consecutive failures, it
    /// publishes [`ControllerEvent::WaitFailed`] once and slows down to
    /// [`MAX_WAIT_RETRY_DELAY`] so it neither spins nor floods events while `kill` and
    /// shutdown remain responsive.
    fn handle_wait_error(&mut self, error: DebuggerError, started: Instant)
    {
        if self.session.state() != SessionState::Running {
            self.running = false;
            self.clear_run();
            if self.session.state() == SessionState::Stopped {
                self.apply_held_edits();
            }
            let _ = self.publish.send(ControllerEvent::WaitStopped(error));
            return;
        }
        self.wait_failures = self.wait_failures.saturating_add(1);
        if self.wait_failures >= MAX_WAIT_FAILURES {
            self.idle_until = started.checked_add(MAX_WAIT_RETRY_DELAY).unwrap_or(started);
            if !self.wait_failed_reported {
                self.wait_failed_reported = true;
                tracing::warn!(
                    "waiting for the running program failed {} times in a row: {error}",
                    self.wait_failures
                );
                let _ = self.publish.send(ControllerEvent::WaitFailed(error));
            }
        } else {
            let delay = wait_retry_delay(self.options.wait_slice, self.wait_failures);
            self.idle_until = started.checked_add(delay).unwrap_or(started);
            tracing::warn!(
                "waiting for the running program failed ({}/{}), retrying in {delay:?}: {error}",
                self.wait_failures,
                MAX_WAIT_FAILURES,
            );
        }
    }

    /// Publish the logpoint messages the session rendered while the program ran, and
    /// say whether there were any.
    fn publish_logs(&mut self) -> bool
    {
        let messages = self.session.take_logpoint_messages();
        let any = !messages.is_empty();
        for message in messages {
            let _ = self.publish.send(ControllerEvent::Log(message));
        }
        any
    }

    /// Publish aggregated `collect` logpoint reports flushed at the last stop or exit,
    /// and say whether there were any.
    fn publish_log_reports(&mut self) -> bool
    {
        let reports = self.session.take_logpoint_reports();
        let any = !reports.is_empty();
        for report in reports {
            let _ = self.publish.send(ControllerEvent::LogReport(report));
        }
        any
    }

    /// Publish pending logical breakpoints that resolved while the program ran, and say
    /// whether there were any.
    fn publish_breakpoint_changes(&mut self) -> bool
    {
        let changes = self.session.take_breakpoint_changes();
        let any = !changes.is_empty();
        for breakpoint in changes {
            let _ = self.publish.send(ControllerEvent::BreakpointChanged(Box::new(breakpoint)));
        }
        any
    }

    fn publish_stop(&mut self, event: StopEvent)
    {
        let _ = self.publish_logs();
        let _ = self.publish_log_reports();
        let _ = self.publish_breakpoint_changes();
        let timed_out = self.take_timeout(&event);
        self.held_stop = None;
        self.user_interrupt = false;
        self.interrupt_outstanding = false;
        self.resume_mode = None;
        self.finish_run_to();
        let event = if event.is_terminal() {
            self.observer.on_process_end();
            self.drain_output();
            ControllerEvent::Exited(event)
        } else {
            if matches!(event, StopEvent::Exec { .. }) {
                // No stop of the old program is a base to compare this one with.
                self.observer.on_process_end();
            }
            inspect::select_stop_frame(&mut self.session, &event);
            self.settle_output();
            if timed_out {
                ControllerEvent::TimedOut(event)
            } else {
                ControllerEvent::Stopped(event)
            }
        };
        let _ = self.publish.send(event);
    }

    fn serve(&mut self, request: Request) -> Result<Response>
    {
        let format = self.options.format;
        self.serve_with(request, format)
    }

    /// [`Request::Threads`]: a name that cannot be read leaves that thread unnamed, and
    /// stop reasons that cannot be read leave every thread without one, not the list
    /// unread.
    fn threads(&mut self) -> Result<Response>
    {
        let threads = self.session.threads()?;
        let names = threads
            .iter()
            .map(|&thread| self.session.thread_name(thread).ok().flatten())
            .collect();
        let reasons = self.session.thread_stop_reasons().unwrap_or_default();
        let stop_reasons = threads
            .iter()
            .map(|&thread| reasons.iter().find(|reason| reason.thread == thread).cloned())
            .collect();
        Ok(Response::Threads {
            threads,
            names,
            stop_reasons,
            selected: self.session.selected_thread(),
        })
    }

    /// [`Request::StopDetails`]: a stop at the deleted [`Request::RunTo`] breakpoint still
    /// names it, and one that did not end the program carries its notices.
    fn stop_details(&mut self, event: &StopEvent) -> inspect::StopDetails
    {
        let (mut details, code) = inspect::stop_details(&mut self.session, event);
        if details.breakpoint.is_none()
            && let StopEvent::Breakpoint { pc, .. } = event
            && let Some(hit) = self.run_to_hit.as_ref().filter(|hit| hit.site.address == *pc)
        {
            details.position = hit.site.position.clone();
            details.breakpoint = Some(hit.clone());
        }
        if !event.is_terminal() {
            details.notices.clone_from(&self.notices.stop);
            if let Some(code) = code {
                let stale = notices::source_stale(&self.session, &details.position, code);
                let missing = self.missing_sources.at_stop(&self.session, &details.position, code);
                details.notices.extend(stale.into_iter().chain(missing));
            }
            details.notices.extend(self.compiler.at_stop(&mut self.session));
        }
        details
    }

    /// [`Request::SourceFiles`].
    fn source_files(&mut self, filter: Option<&str>, start: usize, count: usize) -> Result<Response>
    {
        let (total, files) = self.session.source_files(filter, start, count)?;
        Ok(Response::SourceFiles { total, files })
    }

    /// [`Request::Functions`].
    fn functions(&mut self, filter: Option<&str>, start: usize, count: usize) -> Result<Response>
    {
        let (total, functions) = self.session.functions(filter, start, count)?;
        Ok(Response::Functions { total, functions })
    }

    /// Serve one request, rendering any values with `format`.
    #[expect(clippy::too_many_lines, reason = "central request dispatch table")]
    fn serve_with(&mut self, request: Request, format: FormatOptions) -> Result<Response>
    {
        match request {
            Request::Start(target) => self.start(target),
            Request::Relaunch => match self.target.clone() {
                Some(target @ Target::Launch(_)) => self.start(target),
                Some(Target::Attach(_)) => Err(DebuggerError::InvalidArgument(
                    "an attached process cannot be restarted".to_owned(),
                )),
                None => Err(DebuggerError::NotAttached),
            },
            Request::Resume(mode) => self.resume(mode).map(|()| Response::Resumed),
            Request::ResumeWithDeadline { mode, timeout } => {
                self.resume_with_deadline(mode, timeout).map(|()| Response::Resumed)
            }
            Request::RunTo(location) => self.run_to(location).map(|()| Response::Resumed),
            Request::Interrupt => {
                if self.running {
                    // The stop already coming from an outstanding interrupt is this
                    // request's stop too. `Backend::interrupt` is idempotent until the
                    // next stop; this guard is defensive against a backend that breaks it.
                    if !self.interrupt_outstanding {
                        self.session.interrupt()?;
                        self.interrupt_outstanding = true;
                    }
                    self.user_interrupt = true;
                    self.idle_until = Instant::now();
                } else {
                    self.session.interrupt()?;
                    // The request a breakpoint edit kept this stop for left the process
                    // stopped. This interrupt's stop is that one; publish it once.
                    if let Some(event) = self.held_stop.take() {
                        self.publish_stop(event);
                    }
                }
                Ok(Response::Done)
            }
            Request::Kill => self.kill().map(Response::Killed),
            Request::Detach(mode) => self.detach(mode),
            Request::Release => self.release().map(Response::Released),
            Request::Status => Ok(Response::Status(self.status())),
            Request::WriteInput(bytes) => self.write_input(&bytes),
            request @ (Request::SetBreakpoint(_)
            | Request::SetBreakpointWithCondition { .. }
            | Request::SetBreakpointHitCondition { .. }
            | Request::SetBreakpointWithConditions { .. }
            | Request::SetBreakpointFromSpec(_)
            | Request::SetBreakpointCondition { .. }
            | Request::SetBreakpointLogMessage { .. }
            | Request::SetBreakpointLogCollect { .. }
            | Request::DeleteBreakpoint(_)
            | Request::EnableBreakpoint(_)
            | Request::DisableBreakpoint(_)
            | Request::SetBreakOnPanic(_)
            | Request::SetErrorCatch(_)
            | Request::EditBreakpoints { .. }
            | Request::EditConditionalBreakpoints { .. }) => self.edit_breakpoint(request),
            Request::Breakpoints => Ok(Response::Breakpoints(self.session.breakpoints().to_vec())),
            Request::ResolveLocation(location) => self.session.preview_location(&location).map(Response::ResolvedLocation),
            Request::BreakOnPanic => Ok(Response::BreakOnPanic(self.session.break_on_panic())),
            Request::ErrorCatchStatus => Ok(Response::ErrorCatchStatus(self.session.error_catch_status())),
            Request::ErrorChains { start, count } => Ok(inspect::error_chains(&self.session, start, count)),
            Request::OwnCodeOptimized => self.session.is_own_code_optimized().map(Response::OwnCodeOptimized),
            req @ (Request::SetWatchpoint { .. } | Request::DeleteWatchpoint(_) | Request::Watchpoints) => self.watch(req),
            Request::Threads => self.threads(),
            Request::SelectThread(thread) => self.session.select_thread(thread).map(|()| Response::Done),
            Request::Backtrace { limit } => {
                let selected = self.session.selected_frame();
                let frames = self.session.stack_trace(limit)?;
                Ok(Response::Backtrace { frames, selected })
            }
            Request::SelectFrame(index) => self.session.select_frame(index).map(Response::Frame),
            Request::SelectedFrame => self.session.selected_stack_frame().map(Response::Frame),
            Request::Registers => self.session.read_registers().map(Response::Registers),
            Request::ReadMemory { address, len } => self.session.read_memory(address, len).map(Response::Memory),
            Request::Disassemble { address, count } => self.session.disassemble(address, count).map(Response::Instructions),
            request @ (Request::WriteMemory { .. }
            | Request::WriteRegisters(_)
            | Request::WriteThreadRegisters { .. }
            | Request::MemoryRegions
            | Request::SetSchedulerLocking(_)
            | Request::SchedulerLocking
            | Request::SetStepFilter(_)
            | Request::StepFilter
            | Request::SetSignalPass { .. }
            | Request::PassedSignals
            | Request::Symbolicate(_)
            | Request::SourcePosition(_)) => self.serve_target(request),
            Request::Images => self.session.images().map(Response::Images),
            Request::ImagesWithDebugInfo => self.session.images_with_debug_info().map(Response::ImagesWithDebugInfo),
            Request::SourceFiles { filter, start, count } => self.source_files(filter.as_deref(), start, count),
            Request::Functions { filter, start, count } => self.functions(filter.as_deref(), start, count),
            Request::Locals => inspect::locals(&mut self.session, format).map(Response::Values),
            Request::Globals(filter) => inspect::globals(&mut self.session, filter.as_deref(), format).map(Response::Values),
            Request::Evaluate(path) => inspect::evaluate(&mut self.session, &path, format).map(Response::Evaluation),
            Request::SourceOperands(text) => inspect::operands(&mut self.session, &text, format).map(Response::Values),
            Request::ObserveDelta { base, full, source_file } => self
                .observer
                .observe_delta(&mut self.session, format, base, full, source_file)
                .map(|obs| Response::Delta(Box::new(obs))),
            Request::AddPin(path) => Ok(Response::Pin(self.observer.add_pin(path))),
            Request::RemovePin(id) => self.observer.remove_pin_by_id(id).map(Response::Pin),
            Request::RemovePinByPath(path) => self.observer.remove_pin_by_path(&path).map(Response::Pin),
            Request::Pins => Ok(Response::Pins(self.observer.pins())),
            Request::EvaluatePins => Ok(Response::PinnedValues(self.observer.evaluate_pins(&mut self.session, format))),
            Request::StopDetails(event) => Ok(Response::StopDetails(self.stop_details(&event))),
            Request::ProcessNotices => {
                let mut notices = self.notices.process.clone();
                notices.extend(self.compiler.at_start(&mut self.session));
                Ok(Response::Notices(notices))
            }
            read @ (Request::StackTrace { .. }
            | Request::ThreadRegisters(_)
            | Request::FrameRegisters { .. }
            | Request::FrameNodes { .. }
            | Request::StaticNodes { .. }
            | Request::ExpandValue { .. }
            | Request::EvaluateNode { .. }
            | Request::AsyncTasks
            | Request::AsyncBacktrace(_)
            | Request::AsyncFrameVariables(_)) => self.serve_read(format, as_read(read)),
            Request::Stamped(read) => {
                // A read never waits, so the generation after it is the one it saw.
                let response = self.serve_read(format, read)?;
                Ok(Response::Stamped(super::Stamped {
                    value: Box::new(response),
                    stop_generation: self.session.stop_generation(),
                }))
            }
            Request::WithFormat { format, request } => self.serve_formatted(*request, format),
            #[cfg(any(test, feature = "test-util"))]
            Request::WithSession(task) => self.run_task(task),
            #[cfg(any(test, feature = "test-util"))]
            Request::AddNotice(place, notice) => {
                self.notices.add(place, notice);
                Ok(Response::Done)
            }
        }
    }

    /// The watchpoint requests: set, delete, list.
    fn watch(&mut self, request: Request) -> Result<Response>
    {
        match request {
            Request::SetWatchpoint { path, access } => {
                inspect::set_watchpoint(&mut self.session, &path, access).map(Response::Watchpoint)
            }
            Request::DeleteWatchpoint(id) => self.session.delete_watchpoint(id).map(|()| Response::Done),
            _ => Ok(Response::Watchpoints(self.session.watchpoints())),
        }
    }

    /// Serve `request`, which must render values ([`Request::WithFormat`]), with `format`.
    fn serve_formatted(&mut self, request: Request, format: FormatOptions) -> Result<Response>
    {
        if !renders_values(&request) {
            return Err(DebuggerError::InvalidArgument(format!(
                "a format applies only to a request that renders values, not {request:?}"
            )));
        }
        self.serve_with(request, format)
    }

    /// Serve a write to the target's memory or registers, a memory-region, symbol or
    /// source-position lookup, or a request for a session setting.
    fn serve_target(&mut self, request: Request) -> Result<Response>
    {
        match request {
            Request::WriteMemory { address, data } => self.session.write_memory(address, &data).map(|()| {
                self.observer.mark_mutated();
                Response::Done
            }),
            Request::WriteRegisters(registers) => self.session.write_registers(&registers).map(|()| {
                self.observer.mark_mutated();
                Response::Done
            }),
            Request::WriteThreadRegisters { thread, registers } => {
                self.session.write_registers_for(thread, &registers).map(|()| {
                    self.observer.mark_mutated();
                    Response::Done
                })
            }
            Request::MemoryRegions => self.session.memory_regions().map(Response::MemoryRegions),
            Request::SetSchedulerLocking(on) => {
                self.session.set_scheduler_locking(on);
                Ok(Response::Done)
            }
            Request::SchedulerLocking => Ok(Response::SchedulerLocking(self.session.scheduler_locking())),
            Request::SetStepFilter(filter) => {
                self.session.set_step_filter(filter);
                Ok(Response::Done)
            }
            Request::SetSignalPass { signal, pass } => {
                self.session.set_signal_pass(signal, pass);
                Ok(Response::Done)
            }
            Request::PassedSignals => Ok(Response::PassedSignals(self.session.passed_signals().to_vec())),
            Request::StepFilter => Ok(Response::StepFilter(self.session.step_filter())),
            Request::Symbolicate(address) => self.session.symbolicate(address).map(Response::Symbolication),
            Request::SourcePosition(address) => self.session.source_position(address).map(Response::SourcePosition),
            other => unreachable!("not a target request: {other:?}"),
        }
    }

    /// Serve an inspection read ([`ReadRequest`]).
    fn serve_read(&mut self, format: FormatOptions, read: ReadRequest) -> Result<Response>
    {
        match read {
            ReadRequest::StackTrace { thread, limit } => self
                .session
                .stack_trace_with_registers_for(thread, limit)
                .map(Response::StackTrace),
            ReadRequest::ThreadRegisters(thread) => self.session.read_registers_for(thread).map(Response::Registers),
            ReadRequest::FrameRegisters { thread, index } => {
                self.session.frame_registers_for(thread, index).map(Response::FrameRegisters)
            }
            ReadRequest::FrameNodes { thread, index } => {
                inspect::frame_nodes(&mut self.session, thread, index, format).map(Response::ValueNodes)
            }
            ReadRequest::FrameNotices { thread, index } => {
                let mut notices = self.notices.frame.clone();
                notices.extend(notices::no_variable_info(&mut self.session, thread, index));
                notices.extend(self.compiler.with_variables(&mut self.session));
                Ok(Response::Notices(notices))
            }
            ReadRequest::LookupNotices { thread, index } => {
                let mut notices = self.notices.frame.clone();
                notices.extend(notices::no_variable_info(&mut self.session, thread, index));
                Ok(Response::Notices(notices))
            }
            ReadRequest::StaticNodes { start, count } => inspect::static_nodes(&mut self.session, start, count, format)
                .map(|(total, nodes)| Response::StaticNodes { total, nodes }),
            ReadRequest::ExpandValue { handle, start, count } => {
                self.session.expand_value(handle, start, count).map(Response::ValueNodes)
            }
            ReadRequest::EvaluateNode { thread, index, path } => {
                inspect::evaluate_node(&mut self.session, thread, index, &path, format).map(Response::NodeEvaluation)
            }
            ReadRequest::Query { query, start } => {
                inspect::query(&mut self.session, &query, start, format).map(|output| Response::Query(Box::new(output)))
            }
            ReadRequest::AsyncTasks => self.session.async_tasks().map(Response::AsyncTasks),
            ReadRequest::AsyncBacktrace(task) => self.session.async_backtrace(task).map(Response::AsyncFrames),
            ReadRequest::AsyncFrameVariables(frame) => self
                .session
                .async_frame_variables(&frame, format)
                .map(Response::AsyncFrameVariables),
        }
    }

    /// Run a [`Request::WithSession`] task. A panic is caught and answered with an error;
    /// the session may be half-changed, so the worker then releases the process and ends.
    #[cfg(any(test, feature = "test-util"))]
    fn run_task(&mut self, task: super::SessionTask) -> Result<Response>
    {
        let before = self.session.state();
        if catch_unwind(AssertUnwindSafe(|| (task.0)(&mut self.session))).is_err() {
            self.poisoned = true;
            return Err(DebuggerError::Io(std::io::Error::other(
                "a controller task panicked; the controller has shut down",
            )));
        }
        // A task must not resume or wait, but if it changed whether the program runs,
        // follow the session so its stop is still published (or not waited for).
        let after = self.session.state();
        if after != before {
            self.running = after == SessionState::Running;
            if !self.running {
                self.resume_mode = None;
                self.user_interrupt = false;
                self.interrupt_outstanding = false;
                self.deadline = None;
                self.wait_failures = 0;
                self.wait_failed_reported = false;
            }
        }
        Ok(Response::Done)
    }

    /// Wait for the captured streams of the last launch to reach end of file, so their
    /// output is published before what follows (the `Exited` event). Streams still open
    /// at the timeout go on publishing until the next start.
    fn drain_output(&mut self)
    {
        self.held_streams.clear();
        self.handoff = None;
        self.input = None;
        if let Some(readers) = self.readers.take() {
            self.lingering = readers.drain(self.options.output_drain_timeout);
        }
    }

    /// Wait until what the suspended program wrote to its captured streams is published,
    /// so it comes before the `Stopped` event. Streams without a probe are not waited for.
    fn settle_output(&self)
    {
        if let Some(readers) = &self.readers {
            readers.settle(self.options.output_drain_timeout);
        }
    }

    /// Stop publishing the captured output of a detached program without waiting for it:
    /// it keeps its streams open. The readers go on reading (and discarding) until end
    /// of file, and the platform's [`OutputHandoff`] keeps the streams read once this
    /// process exits, so the program's writes do not fail.
    fn abandon_output(&mut self)
    {
        if let Some(handoff) = self.handoff.take()
            && let Err(error) = handoff.hand_off()
        {
            tracing::warn!("cannot keep the detached program's output read: {error}; its writes fail once ferros exits");
        }
        self.readers = None;
        self.lingering = None;
        self.input = None;
    }

    /// Launch `spec`, with its stdout and stderr captured when the controller captures
    /// output. The readers start once the launch succeeded.
    fn launch(&mut self, spec: &ferros_core::backend::LaunchSpec) -> Result<ferros_core::types::ProcessId>
    {
        let Some(capture) = &mut self.capture else {
            return self.session.launch(spec);
        };
        let endpoints = capture.open()?;
        let mut captured = spec.clone();
        captured.stdout = endpoints.stdout.spec.clone();
        captured.stderr = endpoints.stderr.spec.clone();
        let input = endpoints.stdin.map(|input| {
            captured.stdin = input.spec;
            if let Some(group) = input.process_group {
                captured.process_group = Some(group);
            }
            input.writer
        });
        let pid = self.session.launch(&captured)?;
        // The program holds its own ends now.
        drop(endpoints.launch_guard);
        // Output of an earlier process still being read goes first. What its streams
        // carry after that is not this launch's: those readers are abandoned.
        self.drain_output();
        self.lingering = None;
        self.handoff = endpoints.handoff;
        self.input = input;
        let streams = [
            (OutputStream::Stdout, endpoints.stdout),
            (OutputStream::Stderr, endpoints.stderr),
        ];
        #[cfg(any(test, feature = "test-util"))]
        let spawned = match self.fail_reader_spawn {
            Some(stream) => Readers::spawn_failing(streams, &self.publish, stream),
            None => Readers::spawn(streams, &self.publish),
        };
        #[cfg(not(any(test, feature = "test-util")))]
        let spawned = Readers::spawn(streams, &self.publish);
        match spawned {
            Ok(readers) => self.readers = Some(readers),
            // The program runs without its output read; keep the unspawned streams
            // open so it blocks once a pipe fills instead of failing with SIGPIPE.
            Err(failure) => {
                tracing::warn!("cannot start the output reader threads: {}", failure.error);
                self.held_streams = failure.unspawned;
            }
        }
        Ok(pid)
    }

    fn start(&mut self, target: Target) -> Result<Response>
    {
        let pid = match &target {
            Target::Launch(spec) => self.launch(spec)?,
            Target::Attach(pid) => {
                self.session.attach(*pid)?;
                // Streams an earlier launch left open are not this process's.
                self.readers = None;
                self.lingering = None;
                self.held_streams.clear();
                self.handoff = None;
                self.input = None;
                *pid
            }
        };
        // Only a launch stops before the program ran; an attach stops it mid-run.
        self.at_entry = matches!(target, Target::Launch(_));
        self.target = Some(target);
        self.running = false;
        self.clear_run();
        self.observer.on_start();
        self.compiler = Compiler::default();
        self.missing_sources = MissingSources::default();
        Ok(Response::Started(pid))
    }

    /// Apply a breakpoint edit. While the program runs, interrupt around it and resume
    /// without publishing that stop or a [`ControllerEvent::Continued`].
    fn edit_breakpoint(&mut self, request: Request) -> Result<Response>
    {
        let outcome = super::breakpoints::edit(
            super::breakpoints::Edit {
                session: &mut self.session,
                inbox: &self.inbox,
                deferred: &mut self.deferred,
                running: self.running,
                user_interrupt: &mut self.user_interrupt,
                interrupt_outstanding: &mut self.interrupt_outstanding,
                deadline: self.deadline.as_ref(),
                wait_slice: self.options.wait_slice,
                wait_failures: &mut self.wait_failures,
                wait_failed_reported: &mut self.wait_failed_reported,
            },
            request,
        );
        match outcome {
            super::breakpoints::Outcome::Ready(result) => result,
            super::breakpoints::Outcome::Resume { event, result } => match self.resume_quietly() {
                Ok(()) => result,
                Err(error) => {
                    self.running = false;
                    self.publish_stop(event);
                    result.and(Err(error))
                }
            },
            super::breakpoints::Outcome::Hold { event, result } => {
                // Stopped, unpublished: the request queued ahead of the interrupt is
                // served against this stop.
                self.running = false;
                self.resume_mode = None;
                self.held_stop = Some(event);
                result
            }
            super::breakpoints::Outcome::Stop { event, result } => {
                self.running = false;
                self.publish_stop(event);
                result
            }
            super::breakpoints::Outcome::WaitFailed(error) => {
                let _ = self.publish_logs();
                let _ = self.publish_log_reports();
                let _ = self.publish_breakpoint_changes();
                let reply = error.duplicate();
                self.handle_wait_error(error, Instant::now());
                Err(reply)
            }
        }
    }

    /// Resume after an internal interrupt. No [`ControllerEvent::Continued`]: the front
    /// end was not told about the stop.
    ///
    /// [`Session::resume_with_signal`](ferros_core::session::Session::resume_with_signal) carries
    /// a signal only from a signal stop. The internal stop is
    /// [`StopEvent::Interrupted`], so this injects nothing. A signal still held for a
    /// thread that stayed suspended is passed on; [`Session::resume`](ferros_core::session::Session::resume)
    /// would discard it. A signal the user already continued past was consumed then.
    fn resume_quietly(&mut self) -> Result<()>
    {
        self.session.resume_with_signal()?;
        self.at_entry = false;
        self.running = true;
        self.resume_mode = Some(ResumeMode::Continue);
        Ok(())
    }

    fn resume(&mut self, mode: ResumeMode) -> Result<()>
    {
        let session = &mut self.session;
        // A source step runs the selected thread alone; it fails without one.
        let thread = match mode {
            ResumeMode::Continue => None,
            ResumeMode::StepInstruction(thread)
            | ResumeMode::StepOverThread(thread)
            | ResumeMode::StepIntoThread(thread)
            | ResumeMode::StepOutThread(thread) => Some(thread),
            ResumeMode::StepOver | ResumeMode::StepInto | ResumeMode::StepOut => session.selected_thread(),
        };
        match mode {
            ResumeMode::Continue => {
                let suppressed = matches!(
                    session.last_stop(),
                    Some(StopEvent::Signal { signal, .. }) if self.options.suppress_on_continue.contains(signal)
                );
                if suppressed {
                    session.resume()
                } else {
                    session.resume_with_signal()
                }
            }
            ResumeMode::StepInstruction(thread) => session.step_instruction(thread),
            ResumeMode::StepOver => session.step_over(),
            ResumeMode::StepInto => session.step_into(),
            ResumeMode::StepOut => session.step_out(),
            ResumeMode::StepOverThread(thread) => session.step_over_for(thread),
            ResumeMode::StepIntoThread(thread) => session.step_into_for(thread),
            ResumeMode::StepOutThread(thread) => session.step_out_for(thread),
        }?;
        self.at_entry = false;
        self.running = true;
        self.held_stop = None;
        self.deadline = None;
        self.run_to_hit = None;
        self.resume_mode = Some(mode);
        let _ = self.publish.send(ControllerEvent::Continued { thread });
        Ok(())
    }

    /// [`Request::ResumeWithDeadline`]. The time starts before the resume, which can itself
    /// take a while: it steps threads over the breakpoints they are at.
    fn resume_with_deadline(&mut self, mode: ResumeMode, timeout: Duration) -> Result<()>
    {
        let started = Instant::now();
        self.resume(mode)?;
        self.deadline = Some(Deadline::new(started, timeout));
        Ok(())
    }

    /// [`Request::RunTo`]: a breakpoint at `location`, then a continue. The breakpoint is
    /// deleted again when the resume fails. A location in no loaded image is an error: it
    /// does not wait for a library, so that part of the reason is left out.
    fn run_to(&mut self, location: BreakpointLocation) -> Result<()>
    {
        if self.running {
            return Err(DebuggerError::NotStopped);
        }
        if let ResolvedLocation::Pending(reason) = self.session.preview_location(&location)? {
            let missing = ["; it may resolve when", "; or, if the code is in a library"]
                .iter()
                .find_map(|ending| reason.split_once(ending))
                .map_or(reason.as_str(), |(missing, _)| missing);
            return Err(DebuggerError::InvalidArgument(format!(
                "cannot run to {location}: {}",
                missing.strip_suffix(" in the loaded images").unwrap_or(missing)
            )));
        }
        let id = self.session.set_breakpoint(location)?;
        if let Err(error) = self.resume(ResumeMode::Continue) {
            if let Err(cleanup) = self.session.delete_breakpoint(id) {
                tracing::warn!("could not remove the run-to breakpoint {}: {cleanup}", id.raw());
            }
            return Err(error);
        }
        self.run_to = Some(id);
        Ok(())
    }

    /// Delete the outstanding [`Request::RunTo`] breakpoint, keeping the hit on it when
    /// the stop is one.
    fn finish_run_to(&mut self)
    {
        let Some(id) = self.run_to.take() else {
            return;
        };
        self.run_to_hit = self.session.breakpoint_hit().filter(|hit| hit.id == id);
        if let Err(error) = self.session.delete_breakpoint(id) {
            tracing::warn!("could not remove the run-to breakpoint {}: {error}", id.raw());
        }
    }

    fn detach(&mut self, mode: DetachMode) -> Result<Response>
    {
        self.session.detach_with(mode)?;
        self.running = false;
        self.clear_run();
        self.observer.on_process_end();
        self.abandon_output();
        Ok(Response::Done)
    }

    fn kill(&mut self) -> Result<StopEvent>
    {
        let event = self.session.kill()?;
        let _ = self.publish_logs();
        self.running = false;
        self.clear_run();
        self.observer.on_process_end();
        self.drain_output();
        let _ = self.publish.send(ControllerEvent::Exited(event.clone()));
        Ok(event)
    }

    /// Kill a launched process, detach a stopped attached one.
    fn release(&mut self) -> Result<Option<Released>>
    {
        let Some(pid) = self.session.pid() else {
            return Ok(None);
        };
        match (self.session.ownership(), self.session.state()) {
            (Some(ProcessOwnership::Launched), _) => {
                self.kill()?;
                Ok(Some(Released::Killed(pid)))
            }
            (Some(ProcessOwnership::Attached), SessionState::Stopped) => {
                self.session.detach()?;
                self.running = false;
                self.clear_run();
                self.observer.on_process_end();
                self.abandon_output();
                Ok(Some(Released::Detached(pid)))
            }
            // A running attached process is interrupted and released when the session
            // is dropped.
            _ => Ok(None),
        }
    }

    /// [`Request::WriteInput`]: write to the launched program's terminal, without blocking.
    fn write_input(&mut self, bytes: &[u8]) -> Result<Response>
    {
        let Some(writer) = &mut self.input else {
            return Err(DebuggerError::InvalidArgument(
                "the program's stdin is not a terminal ferros holds; launch it with its input captured".to_owned(),
            ));
        };
        let written = super::stdio::write_input(writer.as_mut(), bytes)?;
        Ok(Response::InputWritten(written))
    }

    fn status(&self) -> Status
    {
        Status {
            state: self.session.state(),
            pid: self.session.pid(),
            ownership: self.session.ownership(),
            target: self.target.clone(),
            at_entry: self.at_entry,
            running: self.running,
            last_stop: self.session.last_stop().cloned(),
            selected_thread: self.session.selected_thread(),
            selected_frame: self.session.selected_frame(),
            stop_generation: self.session.stop_generation(),
        }
    }
}

// ---- Request helpers ----
/// Backoff before the next wait after `failures` consecutive wait failures (`failures >= 1`).
pub(super) fn wait_retry_delay(wait_slice: Duration, failures: u32) -> Duration
{
    let base = wait_slice.clamp(MIN_WAIT_RETRY_DELAY, MAX_WAIT_RETRY_DELAY);
    let shift = failures.saturating_sub(1).min(10);
    base.saturating_mul(1u32 << shift).min(MAX_WAIT_RETRY_DELAY)
}

/// A source step or one instruction, as opposed to letting every thread run.
fn is_step(mode: ResumeMode) -> bool
{
    matches!(
        mode,
        ResumeMode::StepInstruction(_)
            | ResumeMode::StepOver
            | ResumeMode::StepInto
            | ResumeMode::StepOut
            | ResumeMode::StepOverThread(_)
            | ResumeMode::StepIntoThread(_)
            | ResumeMode::StepOutThread(_)
    )
}

/// Whether `request` renders values, so [`Request::WithFormat`] may wrap it.
/// The [`ReadRequest`] a plain inspection read stands for, served unstamped.
fn as_read(request: Request) -> ReadRequest
{
    match request {
        Request::StackTrace { thread, limit } => ReadRequest::StackTrace { thread, limit },
        Request::ThreadRegisters(thread) => ReadRequest::ThreadRegisters(thread),
        Request::FrameRegisters { thread, index } => ReadRequest::FrameRegisters { thread, index },
        Request::FrameNodes { thread, index } => ReadRequest::FrameNodes { thread, index },
        Request::StaticNodes { start, count } => ReadRequest::StaticNodes { start, count },
        Request::ExpandValue { handle, start, count } => ReadRequest::ExpandValue { handle, start, count },
        Request::EvaluateNode { thread, index, path } => ReadRequest::EvaluateNode { thread, index, path },
        Request::AsyncTasks => ReadRequest::AsyncTasks,
        Request::AsyncBacktrace(task) => ReadRequest::AsyncBacktrace(task),
        Request::AsyncFrameVariables(frame) => ReadRequest::AsyncFrameVariables(frame),
        other => unreachable!("not an inspection read: {other:?}"),
    }
}

fn renders_values(request: &Request) -> bool
{
    matches!(
        request,
        Request::Locals
            | Request::Globals(_)
            | Request::Evaluate(_)
            | Request::SourceOperands(_)
            | Request::ObserveDelta { .. }
            | Request::EvaluatePins
            | Request::FrameNodes { .. }
            | Request::StaticNodes { .. }
            | Request::EvaluateNode { .. }
            | Request::AsyncFrameVariables(_)
            | Request::Stamped(
                ReadRequest::FrameNodes { .. }
                    | ReadRequest::StaticNodes { .. }
                    | ReadRequest::EvaluateNode { .. }
                    | ReadRequest::Query { .. }
                    | ReadRequest::AsyncFrameVariables(_),
            )
    )
}

fn is_edit_message(message: &Message) -> bool
{
    matches!(message, Message::Request(request, _) if super::breakpoints::is_edit(request))
}
