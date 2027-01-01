//! The [`Controller`] handle and the threads-safe [`Interrupter`] and [`Requester`]: they
//! send [`Request`]s to the worker thread and wait for each [`Response`]. The crate docs
//! describe the policy; the worker is in `worker.rs`.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Request channel ----`: `Message`, `disconnected`, `unexpected`, `nodes`, `notices`, `call`.
//! - `---- Controller ----`: `Controller`, `Deref<Target = Requester>`, `Drop`.
//! - `---- Interrupter and Requester ----`: `interrupt`, `Interrupter`, `Requester`.

use std::fmt;
use std::ops::Deref;
use std::sync::Arc;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{JoinHandle, ThreadId as OsThreadId};
use std::time::{Duration, Instant};

use ferros_core::backend::{DetachMode, LoadedImage, StdioCapture, StopEvent, WatchAccess};
use ferros_core::error::{DebuggerError, Result};
use ferros_core::session::{
    BreakpointLocation, HitCondition, LogicalBreakpoint, LogicalBreakpointId, ResolvedLocation, Session, SourcePosition,
    Watchpoint, WatchpointId,
};
use ferros_core::types::{
    Address, FrameRegisters, MemoryRegion, ProcessId, Registers, StackFrame, StackTrace, StepFilter, ThreadId,
};
use ferros_core::values::{FormatOptions, LogMessage, Path, Query, QueryOutput, ValueCondition, ValueHandle, ValueNode};
use ferros_core::{
    AsyncFrame, AsyncFrameVariables, AsyncTasks, DisassembledInstruction, ErrorCatchMode, ErrorCatchStatus, ErrorChain,
    FunctionSymbol, SourceFile, Symbolication,
};

use crate::{
    BreakpointEdits, BreakpointSpec, ControllerEvent, ControllerOptions, DeltaObservation, Evaluation, NamedThread,
    NodeEvaluation, Notice, Pin, PinId, PinnedValue, ReadRequest, Released, RenderedValue, Request, Response, ResumeMode,
    RunOutcome, Stamped, Status, StopDetails, Target, ThreadInfo, events, worker,
};
#[cfg(any(test, feature = "test-util"))]
use crate::{NoticePlace, OutputStream, SessionTask};

// ---- Request channel ----
/// A message to the worker.
pub(crate) enum Message
{
    Request(Box<Request>, Sender<Result<Response>>),
    /// Release the process and end the worker. The sender, if any, is dropped once the
    /// session is gone ([`Requester::shutdown`] waits for that).
    Shutdown(Option<Sender<()>>),
}

/// The error of a handle whose worker has ended.
fn disconnected() -> DebuggerError
{
    DebuggerError::ControllerStopped
}

/// The error of a typed handle method given the wrong kind of answer.
fn unexpected(response: &Response) -> DebuggerError
{
    DebuggerError::Io(std::io::Error::other(format!("unexpected controller response: {response:?}")))
}

/// The nodes of a [`Response::ValueNodes`].
fn nodes(response: Response) -> Result<Vec<ValueNode>>
{
    match response {
        Response::ValueNodes(nodes) => Ok(nodes),
        other => Err(unexpected(&other)),
    }
}

/// The notices of a [`Response::Notices`].
fn notices(response: Response) -> Result<Vec<Notice>>
{
    match response {
        Response::Notices(notices) => Ok(notices),
        other => Err(unexpected(&other)),
    }
}

/// Send `request` on `requests` and wait for its answer. Fails on the worker thread
/// itself (`worker`), which could never answer.
fn call(requests: &Sender<Message>, worker: OsThreadId, request: Request) -> Result<Response>
{
    if std::thread::current().id() == worker {
        return Err(DebuggerError::InvalidArgument(
            "a controller request from inside a session task would deadlock".to_owned(),
        ));
    }
    let (reply, answer) = mpsc::channel();
    requests
        .send(Message::Request(Box::new(request), reply))
        .map_err(|_| disconnected())?;
    answer.recv().map_err(|_| disconnected())?
}

// ---- Controller ----
/// The handle of a controller thread. See the [crate documentation](crate).
///
/// Dereferences to [`Requester`], which carries all typed request methods and can be
/// cloned via [`requester`](Self::requester) to send requests from other threads while
/// this handle reads events.
///
/// Methods block until the worker answers. While the program runs that is usually within
/// one [`ControllerOptions::wait_slice`]; a request queued behind a slow one (a resume
/// that first steps over breakpoints) waits for it.
pub struct Controller
{
    requester: Requester,
    events: events::EventReceiver,
    worker: Option<JoinHandle<()>>,
}

impl Deref for Controller
{
    type Target = Requester;

    fn deref(&self) -> &Self::Target
    {
        &self.requester
    }
}

impl fmt::Debug for Controller
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.debug_struct("Controller").finish_non_exhaustive()
    }
}

impl Controller
{
    /// Move `session`, which has no process yet, to a new controller thread.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::Io`] when the operating system cannot start the controller thread.
    pub fn spawn(session: Session, options: ControllerOptions) -> Result<Self>
    {
        Self::spawn_with(
            session,
            options,
            None,
            #[cfg(any(test, feature = "test-util"))]
            None,
        )
    }

    /// [`spawn`](Self::spawn), and capture the stdout and stderr of every launched
    /// program: `capture` makes their endpoints at each launch, and what the program
    /// writes is published as [`ControllerEvent::Output`] instead of reaching the
    /// debugger's own streams. An attached program's output is not captured.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::Io`] when the operating system cannot start the controller thread.
    pub fn spawn_capturing(session: Session, options: ControllerOptions, capture: Box<dyn StdioCapture>) -> Result<Self>
    {
        Self::spawn_with(
            session,
            options,
            Some(capture),
            #[cfg(any(test, feature = "test-util"))]
            None,
        )
    }

    /// Like [`spawn_capturing`](Self::spawn_capturing), but forces spawning the reader
    /// thread for `fail_stream` to fail with an I/O error. Only with the `test-util`
    /// feature.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::Io`] when the operating system cannot start the controller thread.
    #[cfg(any(test, feature = "test-util"))]
    pub fn spawn_capturing_failing_reader(
        session: Session,
        options: ControllerOptions,
        capture: Box<dyn StdioCapture>,
        fail_stream: OutputStream,
    ) -> Result<Self>
    {
        Self::spawn_with(session, options, Some(capture), Some(fail_stream))
    }

    fn spawn_with(
        session: Session,
        mut options: ControllerOptions,
        capture: Option<Box<dyn StdioCapture>>,
        #[cfg(any(test, feature = "test-util"))] fail_reader_spawn: Option<OutputStream>,
    ) -> Result<Self>
    {
        let (requests, inbox) = mpsc::channel();
        let (publish, events) = events::channel(options.max_queued_output_bytes, options.event_wake.take());
        let worker = std::thread::Builder::new()
            .name("ferros-controller".to_owned())
            .spawn(move || {
                worker::Worker::new(
                    session,
                    options,
                    inbox,
                    publish,
                    capture,
                    #[cfg(any(test, feature = "test-util"))]
                    fail_reader_spawn,
                )
                .run();
            })
            .map_err(DebuggerError::Io)?;
        let worker_id = worker.thread().id();
        Ok(Self {
            requester: Requester { requests, worker_id },
            events,
            worker: Some(worker),
        })
    }

    /// A handle that sends requests from another thread (a request reader) while this
    /// one reads events.
    #[must_use]
    pub fn requester(&self) -> Requester
    {
        self.requester.clone()
    }

    /// The next published event, waiting up to `timeout` (forever with `None`).
    /// Returns `Ok(None)` when the timeout passed first.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended and every event was
    /// read.
    pub fn next_event(&self, timeout: Option<Duration>) -> Result<Option<ControllerEvent>>
    {
        match timeout {
            None => self.events.recv().map(Some).ok_or_else(disconnected),
            Some(timeout) => match self.events.recv_timeout(timeout) {
                Ok(event) => Ok(Some(event)),
                Err(RecvTimeoutError::Timeout) => Ok(None),
                Err(RecvTimeoutError::Disconnected) => Err(disconnected()),
            },
        }
    }

    /// Every event published and not read yet, oldest first.
    #[must_use]
    pub fn drain_events(&self) -> Vec<ControllerEvent>
    {
        self.events.drain()
    }

    /// Total bytes of [`ControllerEvent::Output`] text dropped so far because the
    /// event queue reached [`ControllerOptions::max_queued_output_bytes`].
    #[must_use]
    pub fn dropped_output_bytes(&self) -> u64
    {
        self.events.dropped_output_bytes()
    }

    /// Install, replace, or clear (`None`) the callback invoked whenever an event is
    /// enqueued or the controller's event stream closes (see
    /// [`ControllerOptions::event_wake`]).
    ///
    /// Does not invoke `wake` synchronously for events already in the queue; callers
    /// should call [`drain_events`](Self::drain_events) after installing a callback.
    /// [`start`](Requester::start) and [`relaunch`](Requester::relaunch) publish nothing, so
    /// `wake` is not called for the stop at entry.
    pub fn set_event_wake(&self, wake: Option<Arc<dyn Fn() + Send + Sync>>)
    {
        self.events.set_wake(wake);
    }

    /// Wait for the next [`ControllerEvent::Stopped`], [`ControllerEvent::Exited`] or
    /// [`ControllerEvent::TimedOut`], skipping intermediate events (`Continued`, `Output`, `OutputDropped`, `Log`,
    /// `BreakpointChanged`). Returns `Ok(None)` when `timeout` elapses first; the program
    /// then runs on.
    ///
    /// # Errors
    ///
    /// The error carried by [`ControllerEvent::WaitFailed`],
    /// [`ControllerEvent::WaitStopped`] or [`ControllerEvent::TimedOutRunning`], or
    /// [`DebuggerError::ControllerStopped`] when the worker has ended and every event was
    /// read.
    pub fn wait_for_stop(&self, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        let deadline = timeout.and_then(|dur| Instant::now().checked_add(dur));
        loop {
            let remaining = match (timeout, deadline) {
                (None, _) | (Some(_), None) => None,
                (Some(_), Some(deadline)) => Some(deadline.saturating_duration_since(Instant::now())),
            };
            match self.next_event(remaining)? {
                Some(
                    ControllerEvent::Stopped(event) | ControllerEvent::Exited(event) | ControllerEvent::TimedOut(event),
                ) => return Ok(Some(event)),
                Some(
                    ControllerEvent::WaitFailed(error)
                    | ControllerEvent::WaitStopped(error)
                    | ControllerEvent::TimedOutRunning(error),
                ) => return Err(error),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    /// Resume the program with `mode` and wait for the stop or exit of that run.
    ///
    /// Any unread events from earlier runs are discarded before resuming so a prior stop
    /// is not returned. Intermediate events during the run (`Continued`, `Output`, `Log`,
    /// `BreakpointChanged`) are skipped; use [`Requester::resume`] and
    /// [`next_event`](Self::next_event) if you need to observe them.
    ///
    /// Use it while no other thread resumes the program: when a [`Requester`]'s resume is
    /// served just before this one, this can return the stop of that run.
    ///
    /// # Errors
    ///
    /// The session's resume or step error, a [`ControllerEvent::WaitFailed`] or
    /// [`ControllerEvent::WaitStopped`] error, or
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn resume_and_wait(&self, mode: ResumeMode, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        let _ = self.drain_events();
        self.resume(mode)?;
        self.skip_earlier_runs()?;
        self.wait_for_stop(timeout)
    }

    /// Resume the program with `mode` and wait until it stops, ends, or has run for
    /// `timeout`; in the last case, interrupt it ([`Request::ResumeWithDeadline`], which has
    /// the details). Unlike [`resume_and_wait`](Self::resume_and_wait), which leaves the
    /// program running when its timeout passes, this leaves it stopped, and says whose stop it
    /// is.
    ///
    /// The interrupt comes at the deadline, or as soon as the worker is done with what it is
    /// at: a breakpoint hit or a library load it is handling, a request another thread sent,
    /// or, at the start of the run, stepping a thread over a breakpoint on an instruction
    /// that blocks (at most [`STEP_OVER_TIMEOUT`](ferros_core::session::STEP_OVER_TIMEOUT)).
    /// The call then also waits for the program to stop, at most
    /// [`ControllerOptions::deadline_stop_timeout`].
    ///
    /// The run ends with its first stop, and its deadline with it. That includes the stop at
    /// an `exec` ([`StopEvent::Exec`]), which a caller may not think of as one: to hold the
    /// old and the new program to one limit, resume again with the time that is left.
    ///
    /// Use it while no other thread resumes the program: when a [`Requester`]'s resume is
    /// served just before this one, this can return the outcome of that run.
    ///
    /// The run's other events (output, logpoints) are skipped. To see them, send
    /// [`resume_with_deadline`](Requester::resume_with_deadline) and read
    /// [`next_event`](Self::next_event); the worker keeps the time there too.
    ///
    /// ```
    /// use std::time::Duration;
    ///
    /// use ferros_controller::mock::{MockBackend, MockObjectFormat};
    /// use ferros_controller::{
    ///     Controller, ControllerOptions, LaunchSpec, ResumeMode, RunOutcome, Session, Target,
    /// };
    ///
    /// // Nothing is scripted: this program runs until it is interrupted.
    /// let session = Session::new(Box::new(MockBackend::new()), MockObjectFormat::shared());
    /// let controller = Controller::spawn(session, ControllerOptions::default())?;
    /// controller.start(Target::Launch(LaunchSpec::new("/bin/hangs")))?;
    /// match controller.run_until_stop_or_deadline(ResumeMode::Continue, Duration::from_millis(20))? {
    ///     RunOutcome::TimedOut(_) => assert!(!controller.status()?.running),
    ///     other => panic!("the program hangs, but the run ended with {other:?}"),
    /// }
    /// # Ok::<(), ferros_controller::DebuggerError>(())
    /// ```
    ///
    /// # Errors
    ///
    /// As for [`resume_and_wait`](Self::resume_and_wait). Passing the deadline is not an
    /// error.
    pub fn run_until_stop_or_deadline(&self, mode: ResumeMode, timeout: Duration) -> Result<RunOutcome>
    {
        let _ = self.drain_events();
        self.resume_with_deadline(mode, timeout)?;
        self.skip_earlier_runs()?;
        loop {
            // Without a limit of its own: every run ends with one of these events, or with the
            // worker.
            match self.events.recv().ok_or_else(disconnected)? {
                ControllerEvent::Stopped(event) => return Ok(RunOutcome::Stopped(event)),
                ControllerEvent::Exited(event) => return Ok(RunOutcome::Exited(event)),
                ControllerEvent::TimedOut(event) => return Ok(RunOutcome::TimedOut(event)),
                ControllerEvent::TimedOutRunning(error) => return Ok(RunOutcome::TimedOutRunning(error)),
                ControllerEvent::WaitFailed(error) | ControllerEvent::WaitStopped(error) => return Err(error),
                _ => {}
            }
        }
    }

    /// After a successful resume, discard the events up to its
    /// [`ControllerEvent::Continued`]: an earlier run may have stopped between the caller's
    /// [`drain_events`](Self::drain_events) and the resume. The worker publishes that event
    /// before it answers, so it is queued by now; this never waits for one.
    fn skip_earlier_runs(&self) -> Result<()>
    {
        while let Some(event) = self.next_event(Some(Duration::ZERO))? {
            if matches!(event, ControllerEvent::Continued { .. }) {
                break;
            }
        }
        Ok(())
    }

    /// Continue execution ([`ResumeMode::Continue`]) and wait for the next stop or exit.
    ///
    /// # Errors
    ///
    /// As for [`resume_and_wait`](Self::resume_and_wait).
    pub fn continue_and_wait(&self, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        self.resume_and_wait(ResumeMode::Continue, timeout)
    }

    /// Step over one source line ([`ResumeMode::StepOver`]) and wait for the stop or exit.
    ///
    /// # Errors
    ///
    /// As for [`resume_and_wait`](Self::resume_and_wait).
    pub fn step_over_and_wait(&self, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        self.resume_and_wait(ResumeMode::StepOver, timeout)
    }

    /// Step into one source line ([`ResumeMode::StepInto`]) and wait for the stop or exit.
    ///
    /// # Errors
    ///
    /// As for [`resume_and_wait`](Self::resume_and_wait).
    pub fn step_into_and_wait(&self, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        self.resume_and_wait(ResumeMode::StepInto, timeout)
    }

    /// Step out of the current frame ([`ResumeMode::StepOut`]) and wait for the stop or exit.
    ///
    /// # Errors
    ///
    /// As for [`resume_and_wait`](Self::resume_and_wait).
    pub fn step_out_and_wait(&self, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        self.resume_and_wait(ResumeMode::StepOut, timeout)
    }

    /// Step `thread` by one instruction ([`ResumeMode::StepInstruction`]) and wait for
    /// the stop or exit.
    ///
    /// # Errors
    ///
    /// As for [`resume_and_wait`](Self::resume_and_wait).
    pub fn step_instruction_and_wait(&self, thread: ThreadId, timeout: Option<Duration>) -> Result<Option<StopEvent>>
    {
        self.resume_and_wait(ResumeMode::StepInstruction(thread), timeout)
    }
}

impl Drop for Controller
{
    /// Release the process (kill a launched one, detach a stopped attached one; the
    /// session's drop interrupts and detaches a running attached one) and join the worker.
    fn drop(&mut self)
    {
        let _ = self.requester.requests.send(Message::Shutdown(None));
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::warn!("the controller thread panicked");
        }
    }
}

// ---- Interrupter and Requester ----
/// Send an interrupt on `requests`.
fn interrupt(requests: &Sender<Message>, worker: OsThreadId) -> Result<()>
{
    match call(requests, worker, Request::Interrupt)? {
        Response::Done => Ok(()),
        other => Err(unexpected(&other)),
    }
}

/// Interrupts the program from any thread (a Ctrl-C handler, a UI). Cloneable.
#[derive(Clone)]
pub struct Interrupter
{
    requests: Sender<Message>,
    worker_id: OsThreadId,
}

impl fmt::Debug for Interrupter
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.debug_struct("Interrupter").finish_non_exhaustive()
    }
}

impl Interrupter
{
    /// Ask the running program to stop, as [`Requester::interrupt`]. The stop is
    /// published to the [`Controller`]'s events.
    ///
    /// # Errors
    ///
    /// The session's interrupt error, or [`DebuggerError::ControllerStopped`] when the
    /// controller has shut down.
    pub fn interrupt(&self) -> Result<()>
    {
        interrupt(&self.requests, self.worker_id)
    }
}

/// Sends any [`Request`] from any thread; events still go to the [`Controller`].
/// Cloneable. Requests from every handle are served in the order they arrive. A
/// breakpoint edit held for an in-progress step ([`StepEditPolicy::Hold`]) is the
/// exception: it is applied when that step stops, and requests that are not edits are
/// still served while it runs.
///
/// [`Controller`] dereferences to `Requester`, so every typed request method here is
/// callable directly on a [`Controller`] as well as on a cloned `Requester` on another
/// thread.
///
/// [`StepEditPolicy::Hold`]: crate::StepEditPolicy::Hold
#[derive(Clone)]
pub struct Requester
{
    requests: Sender<Message>,
    worker_id: OsThreadId,
}

impl fmt::Debug for Requester
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.debug_struct("Requester").finish_non_exhaustive()
    }
}

impl Requester
{
    /// Send `request` and wait for its answer.
    ///
    /// # Errors
    ///
    /// The session's error for the request, or [`DebuggerError::ControllerStopped`] when
    /// the worker has ended.
    pub fn request(&self, request: Request) -> Result<Response>
    {
        call(&self.requests, self.worker_id, request)
    }

    /// A handle that can interrupt the program from another thread.
    #[must_use]
    pub fn interrupter(&self) -> Interrupter
    {
        Interrupter {
            requests: self.requests.clone(),
            worker_id: self.worker_id,
        }
    }

    /// Launch or attach to `target` ([`Request::Start`]). Returns the pid.
    ///
    /// On return the process is stopped: a launch at entry, never having run
    /// ([`Status::at_entry`]), an attach wherever it was. Breakpoints set now resolve
    /// against it, and the first
    /// [`resume`](Self::resume) runs it. No event is published for this initial stop:
    /// there is no [`ControllerEvent::Stopped`] to wait for, so an event loop must not
    /// wait for one before its first resume. The first events are that resume's
    /// [`ControllerEvent::Continued`] and then its stop or exit.
    ///
    /// # Errors
    ///
    /// The session's launch or attach error.
    pub fn start(&self, target: Target) -> Result<ProcessId>
    {
        match self.request(Request::Start(target))? {
            Response::Started(pid) => Ok(pid),
            other => Err(unexpected(&other)),
        }
    }

    /// Launch the program again ([`Request::Relaunch`]). Returns the new pid.
    ///
    /// Like [`start`](Self::start), the new process is stopped at entry on return and no
    /// event is published for that stop.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::InvalidArgument`] when the target was attached,
    /// [`DebuggerError::NotAttached`] when nothing was ever started, or the session's
    /// launch error.
    pub fn relaunch(&self) -> Result<ProcessId>
    {
        match self.request(Request::Relaunch)? {
            Response::Started(pid) => Ok(pid),
            other => Err(unexpected(&other)),
        }
    }

    /// Let the program run ([`Request::Resume`]); its stop is published as an event.
    ///
    /// # Errors
    ///
    /// The session's resume or step error; nothing is published then.
    pub fn resume(&self, mode: ResumeMode) -> Result<()>
    {
        match self.request(Request::Resume(mode))? {
            Response::Resumed => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// Let the program run for at most `timeout` ([`Request::ResumeWithDeadline`]): one that
    /// has not stopped by then is interrupted, and that stop is published as
    /// [`ControllerEvent::TimedOut`]. [`Controller::run_until_stop_or_deadline`] also waits for
    /// the run to end.
    ///
    /// # Errors
    ///
    /// As for [`resume`](Self::resume). A failed request leaves the deadline of a run in
    /// progress as it was.
    pub fn resume_with_deadline(&self, mode: ResumeMode, timeout: Duration) -> Result<()>
    {
        match self.request(Request::ResumeWithDeadline { mode, timeout })? {
            Response::Resumed => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// Continue the program to `location` once ([`Request::RunTo`]): the breakpoint set
    /// there is deleted when this run stops, wherever it stopped. Its stop is published as
    /// an event.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::InvalidArgument`] when no loaded image has `location` (also because
    /// the main executable has no debug information, which it then says), the lookup error
    /// for it, or the session's resume error; the program stays stopped and nothing is
    /// published then.
    pub fn run_to(&self, location: BreakpointLocation) -> Result<()>
    {
        match self.request(Request::RunTo(location))? {
            Response::Resumed => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// Ask a running program to stop ([`Request::Interrupt`]).
    ///
    /// # Errors
    ///
    /// The session's interrupt error.
    pub fn interrupt(&self) -> Result<()>
    {
        interrupt(&self.requests, self.worker_id)
    }

    /// Terminate the program ([`Request::Kill`]).
    ///
    /// # Errors
    ///
    /// The session's kill error.
    pub fn kill(&self) -> Result<StopEvent>
    {
        match self.request(Request::Kill)? {
            Response::Killed(event) => Ok(event),
            other => Err(unexpected(&other)),
        }
    }

    /// Detach from the stopped program, which keeps running
    /// ([`Request::Detach`] with [`DetachMode::Resume`]).
    ///
    /// # Errors
    ///
    /// The session's detach error.
    pub fn detach(&self) -> Result<()>
    {
        self.detach_with(DetachMode::Resume)
    }

    /// Detach from the stopped program, leaving it running or stopped as `mode` says
    /// ([`Request::Detach`]).
    ///
    /// # Errors
    ///
    /// The session's detach error.
    pub fn detach_with(&self, mode: DetachMode) -> Result<()>
    {
        match self.request(Request::Detach(mode))? {
            Response::Done => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    /// Kill a launched process or detach a stopped attached one ([`Request::Release`]).
    ///
    /// # Errors
    ///
    /// The session's kill or detach error.
    pub fn release(&self) -> Result<Option<Released>>
    {
        match self.request(Request::Release)? {
            Response::Released(released) => Ok(released),
            other => Err(unexpected(&other)),
        }
    }

    /// Release the process and end the controller from any thread, as dropping the
    /// [`Controller`] does: a launched process is killed, an attached one is detached,
    /// interrupted first when it runs. Nothing can resume the program in between, and every
    /// later request fails with [`DebuggerError::ControllerStopped`].
    ///
    /// Requests already sent are served first. Returns whether the session was gone within
    /// `timeout`; when it was not, the shutdown stays queued and still happens. True at once
    /// when the controller had already ended.
    #[must_use]
    pub fn shutdown(&self, timeout: Duration) -> bool
    {
        let (done, gone) = mpsc::channel();
        if self.requests.send(Message::Shutdown(Some(done))).is_err() {
            return true;
        }
        // Nothing is ever sent: the worker drops `done` after the session.
        !matches!(gone.recv_timeout(timeout), Err(RecvTimeoutError::Timeout))
    }

    /// A snapshot of the session and the controller ([`Request::Status`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn status(&self) -> Result<Status>
    {
        match self.request(Request::Status)? {
            Response::Status(status) => Ok(status),
            other => Err(unexpected(&other)),
        }
    }

    /// Write `bytes` to the launched program's stdin ([`Request::WriteInput`]) and return
    /// how many the terminal took now. It never blocks: while the program is not reading
    /// and the terminal's input queue is full, the count is less than `bytes.len()`, or
    /// zero; send the rest later. The terminal echoes and edits input as a terminal does,
    /// so the echo arrives as [`ControllerEvent::Output`](crate::ControllerEvent::Output).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::InvalidArgument`] when no launched program's stdin is a terminal
    /// the controller holds (no capture, a capture without input, an attached process, or
    /// the program ended or was detached), or the OS error writing.
    pub fn write_input(&self, bytes: &[u8]) -> Result<usize>
    {
        match self.request(Request::WriteInput(bytes.to_vec()))? {
            Response::InputWritten(written) => Ok(written),
            other => Err(unexpected(&other)),
        }
    }

    /// Add a breakpoint at `location` ([`Request::SetBreakpoint`]) and return it.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn set_breakpoint(&self, location: BreakpointLocation) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpoint(location))? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Add a breakpoint at `location` with an optional `hit_condition`
    /// ([`Request::SetBreakpointWithCondition`]) and return it.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn set_breakpoint_with_condition(
        &self,
        location: BreakpointLocation,
        hit_condition: Option<HitCondition>,
    ) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpointWithCondition { location, hit_condition })? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Set or clear a breakpoint's hit condition ([`Request::SetBreakpointHitCondition`])
    /// and return the updated breakpoint.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn set_breakpoint_hit_condition(
        &self,
        id: LogicalBreakpointId,
        condition: Option<HitCondition>,
    ) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpointHitCondition { id, condition })? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Add a breakpoint with any of its conditions in one edit
    /// ([`Request::SetBreakpointWithConditions`]) and return it.
    ///
    /// # Errors
    ///
    /// The session's error for the request; a breakpoint that could not be conditioned is
    /// not left behind.
    pub fn set_conditional_breakpoint(
        &self,
        location: BreakpointLocation,
        hit_condition: Option<HitCondition>,
        condition: Option<ValueCondition>,
        log_message: Option<LogMessage>,
    ) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpointWithConditions {
            location,
            hit_condition,
            condition,
            log_message,
        })? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Add the breakpoint `spec` describes, software or hardware, with its conditions, in
    /// one edit ([`Request::SetBreakpointFromSpec`]) and return it.
    ///
    /// # Errors
    ///
    /// The session's error for the request, for example
    /// [`DebuggerError::ResourceExhausted`] when a hardware breakpoint's sites do not fit
    /// in the hardware breakpoint slots; a breakpoint that could not be conditioned is not
    /// left behind.
    pub fn set_breakpoint_from_spec(&self, spec: BreakpointSpec) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpointFromSpec(spec))? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Set or clear a breakpoint's value condition ([`Request::SetBreakpointCondition`])
    /// and return the updated breakpoint.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn set_breakpoint_condition(
        &self,
        id: LogicalBreakpointId,
        condition: Option<ValueCondition>,
    ) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpointCondition { id, condition })? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Make a breakpoint a logpoint, or with `None` a breakpoint that stops again
    /// ([`Request::SetBreakpointLogMessage`]), and return the updated breakpoint.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn set_breakpoint_log_message(
        &self,
        id: LogicalBreakpointId,
        message: Option<LogMessage>,
    ) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpointLogMessage { id, message })? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Enable or clear `collect` aggregation on a logpoint
    /// ([`Request::SetBreakpointLogCollect`]), and return the updated breakpoint.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn set_breakpoint_log_collect(
        &self,
        id: LogicalBreakpointId,
        collect: Option<ferros_core::LogCollect>,
    ) -> Result<LogicalBreakpoint>
    {
        match self.request(Request::SetBreakpointLogCollect { id, collect })? {
            Response::Breakpoint(breakpoint) => Ok(breakpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Remove a breakpoint ([`Request::DeleteBreakpoint`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn delete_breakpoint(&self, id: LogicalBreakpointId) -> Result<()>
    {
        self.done(Request::DeleteBreakpoint(id))
    }

    /// Re-arm a breakpoint ([`Request::EnableBreakpoint`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn enable_breakpoint(&self, id: LogicalBreakpointId) -> Result<()>
    {
        self.done(Request::EnableBreakpoint(id))
    }

    /// Stop trapping at a breakpoint ([`Request::DisableBreakpoint`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn disable_breakpoint(&self, id: LogicalBreakpointId) -> Result<()>
    {
        self.done(Request::DisableBreakpoint(id))
    }

    /// Delete `delete` and add `add` as one edit ([`Request::EditBreakpoints`]): while
    /// the program runs, under a single interrupt and resume.
    ///
    /// # Errors
    ///
    /// The session's error when the edit could not be applied at all (the interrupt
    /// failed or never stopped the program). Each part's own failure is in the result.
    pub fn edit_breakpoints(&self, delete: Vec<LogicalBreakpointId>, add: Vec<BreakpointLocation>)
    -> Result<BreakpointEdits>
    {
        match self.request(Request::EditBreakpoints { delete, add })? {
            Response::BreakpointEdits(edits) => Ok(edits),
            other => Err(unexpected(&other)),
        }
    }

    /// Delete `delete` and add `add` (with optional conditions or log messages) as one
    /// edit ([`Request::EditConditionalBreakpoints`]): while the program runs, under a
    /// single interrupt and resume.
    ///
    /// # Errors
    ///
    /// The session's error when the edit could not be applied at all (the interrupt
    /// failed or never stopped the program). Each part's own failure is in the result.
    pub fn edit_conditional_breakpoints(
        &self,
        delete: Vec<LogicalBreakpointId>,
        add: Vec<BreakpointSpec>,
    ) -> Result<BreakpointEdits>
    {
        match self.request(Request::EditConditionalBreakpoints { delete, add })? {
            Response::BreakpointEdits(edits) => Ok(edits),
            other => Err(unexpected(&other)),
        }
    }

    /// Every breakpoint ([`Request::Breakpoints`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn breakpoints(&self) -> Result<Vec<LogicalBreakpoint>>
    {
        match self.request(Request::Breakpoints)? {
            Response::Breakpoints(breakpoints) => Ok(breakpoints),
            other => Err(unexpected(&other)),
        }
    }

    /// Where a breakpoint at `location` would land, without setting one
    /// ([`Request::ResolveLocation`]): the sites [`set_breakpoint`](Self::set_breakpoint)
    /// would set (a `file:line` without code reports the line it slides to), or the reason
    /// it would be pending. No breakpoint changes.
    ///
    /// # Errors
    ///
    /// The session's error for the request, as [`Session::preview_location`] gives it.
    pub fn resolve_location(&self, location: BreakpointLocation) -> Result<ResolvedLocation>
    {
        match self.request(Request::ResolveLocation(location))? {
            Response::ResolvedLocation(resolved) => Ok(resolved),
            other => Err(unexpected(&other)),
        }
    }

    /// Enable or disable stopping when the debuggee panics
    /// ([`Request::SetBreakOnPanic`]). While the program runs, applied under an internal
    /// interrupt and resume like a breakpoint edit.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn set_break_on_panic(&self, enabled: bool) -> Result<()>
    {
        self.done(Request::SetBreakOnPanic(enabled))
    }

    /// Whether stopping when the debuggee panics is enabled ([`Request::BreakOnPanic`]).
    ///
    /// # Errors
    ///
    /// The controller thread has stopped.
    pub fn break_on_panic(&self) -> Result<bool>
    {
        match self.request(Request::BreakOnPanic)? {
            Response::BreakOnPanic(enabled) => Ok(enabled),
            other => Err(unexpected(&other)),
        }
    }

    /// Stop where the program passes an error up with `?`
    /// ([`StopEvent::ErrorPropagated`], [`StopDetails::error`]), record it for
    /// [`error_chains`](Self::error_chains), or do neither ([`Request::SetErrorCatch`]). Works
    /// in any state and is kept across launches. While the program runs, applied under an
    /// internal interrupt and resume like a breakpoint edit, and like one held or refused
    /// during a step ([`ControllerOptions::step_edits`]).
    ///
    /// Not every error is seen: [`Session::set_error_catch`] says which,
    /// [`error_catch_status`](Self::error_catch_status) how much of the program is covered.
    ///
    /// # Errors
    ///
    /// The session's error for the request. If a trap cannot be set, the mode is
    /// [`ErrorCatchMode::Off`].
    pub fn set_error_catch(&self, mode: ErrorCatchMode) -> Result<()>
    {
        self.done(Request::SetErrorCatch(mode))
    }

    /// What is done with errors passed up with `?`, how much of the program that covers, and
    /// whether a recording is complete ([`Request::ErrorCatchStatus`]). Works in any state; once
    /// the program has ended, `recorded`, `truncated` and `untrapped` are those of its run, and
    /// at a [`StopEvent::Exec`] those of the program that is gone (in [`ErrorCatchMode::Stop`],
    /// `untrapped` is already the new program's).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn error_catch_status(&self) -> Result<ErrorCatchStatus>
    {
        match self.request(Request::ErrorCatchStatus)? {
            Response::ErrorCatchStatus(status) => Ok(status),
            other => Err(unexpected(&other)),
        }
    }

    /// How many error chains were recorded in this run, or in the last one if it has ended,
    /// and chains `start..start + count` of them, in the order they were first passed up
    /// ([`Request::ErrorChains`]). [`MAX_ERROR_HITS`](ferros_core::MAX_ERROR_HITS) as the count
    /// gives all. Works in any state; while the program runs, a chain can still grow.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn error_chains(&self, start: usize, count: usize) -> Result<(usize, Vec<ErrorChain>)>
    {
        match self.request(Request::ErrorChains { start, count })? {
            Response::ErrorChains { total, chains } => Ok((total, chains)),
            other => Err(unexpected(&other)),
        }
    }

    /// Whether the program's own code was compiled with optimization, so that the compiler may
    /// have removed a `?`; `None` when that cannot be told ([`Request::OwnCodeOptimized`],
    /// [`Session::is_own_code_optimized`]). Ask while the program is stopped, such as at its
    /// entry: there is no answer once it has ended.
    ///
    /// # Errors
    ///
    /// The session's error for the request, such as [`DebuggerError::NotStopped`] or
    /// [`DebuggerError::NotAttached`].
    pub fn is_own_code_optimized(&self) -> Result<Option<bool>>
    {
        match self.request(Request::OwnCodeOptimized)? {
            Response::OwnCodeOptimized(optimized) => Ok(optimized),
            other => Err(unexpected(&other)),
        }
    }

    /// Watch the value `path` selects in the selected frame (or a static) for `access`
    /// with a hardware watchpoint ([`Request::SetWatchpoint`]), and return it. The next
    /// such access is reported as a [`StopEvent::Watchpoint`] stop, whose
    /// [`StopDetails::watchpoint`] has the value before and after it.
    ///
    /// # Errors
    ///
    /// The session's error for the request: for example
    /// [`DebuggerError::ResourceExhausted`] when every hardware slot is in use, or
    /// [`DebuggerError::NotStopped`] while the program runs.
    pub fn set_watchpoint(&self, path: Path, access: WatchAccess) -> Result<Watchpoint>
    {
        match self.request(Request::SetWatchpoint { path, access })? {
            Response::Watchpoint(watchpoint) => Ok(watchpoint),
            other => Err(unexpected(&other)),
        }
    }

    /// Delete a watchpoint ([`Request::DeleteWatchpoint`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn delete_watchpoint(&self, id: WatchpointId) -> Result<()>
    {
        self.done(Request::DeleteWatchpoint(id))
    }

    /// Every watchpoint ([`Request::Watchpoints`]).
    ///
    /// # Errors
    ///
    /// The controller thread has stopped.
    pub fn watchpoints(&self) -> Result<Vec<Watchpoint>>
    {
        match self.request(Request::Watchpoints)? {
            Response::Watchpoints(watchpoints) => Ok(watchpoints),
            other => Err(unexpected(&other)),
        }
    }

    /// The threads and the selected one ([`Request::Threads`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn threads(&self) -> Result<(Vec<ThreadId>, Option<ThreadId>)>
    {
        self.named_threads()
            .map(|(threads, selected)| (threads.into_iter().map(|(thread, _)| thread).collect(), selected))
    }

    /// The threads with their names, and the selected one ([`Request::Threads`]). A name
    /// is `None` for an unnamed thread or a backend that cannot read names.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn named_threads(&self) -> Result<(Vec<NamedThread>, Option<ThreadId>)>
    {
        self.thread_infos()
            .map(|(threads, selected)| (threads.into_iter().map(|info| (info.thread, info.name)).collect(), selected))
    }

    /// The threads with their names and stop reasons, and the selected one
    /// ([`Request::Threads`]). With several threads stopped together (two workers at one
    /// breakpoint), each of them carries its own stop reason, including the stops still
    /// queued for later `wait`s; a thread that is only suspended carries none.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn thread_infos(&self) -> Result<(Vec<ThreadInfo>, Option<ThreadId>)>
    {
        match self.request(Request::Threads)? {
            Response::Threads {
                threads,
                names,
                stop_reasons,
                selected,
            } => {
                let names = names.into_iter().chain(std::iter::repeat(None));
                let reasons = stop_reasons.into_iter().chain(std::iter::repeat(None));
                let infos = threads
                    .into_iter()
                    .zip(names)
                    .zip(reasons)
                    .map(|((thread, name), stop_reason)| ThreadInfo {
                        thread,
                        name,
                        stop_reason,
                    })
                    .collect();
                Ok((infos, selected))
            }
            other => Err(unexpected(&other)),
        }
    }

    /// Select a thread ([`Request::SelectThread`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn select_thread(&self, thread: ThreadId) -> Result<()>
    {
        self.done(Request::SelectThread(thread))
    }

    /// At most `limit` frames of the selected thread and the selected frame's index
    /// ([`Request::Backtrace`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn backtrace(&self, limit: usize) -> Result<(Vec<StackFrame>, usize)>
    {
        match self.request(Request::Backtrace { limit })? {
            Response::Backtrace { frames, selected } => Ok((frames, selected)),
            other => Err(unexpected(&other)),
        }
    }

    /// Select frame `index` and return it ([`Request::SelectFrame`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn select_frame(&self, index: usize) -> Result<StackFrame>
    {
        self.frame(Request::SelectFrame(index))
    }

    /// The selected frame ([`Request::SelectedFrame`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn selected_frame(&self) -> Result<StackFrame>
    {
        self.frame(Request::SelectedFrame)
    }

    /// The selected thread's registers ([`Request::Registers`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn registers(&self) -> Result<Registers>
    {
        match self.request(Request::Registers)? {
            Response::Registers(registers) => Ok(registers),
            other => Err(unexpected(&other)),
        }
    }

    /// `len` bytes at `address` ([`Request::ReadMemory`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn read_memory(&self, address: Address, len: usize) -> Result<Vec<u8>>
    {
        match self.request(Request::ReadMemory { address, len })? {
            Response::Memory(bytes) => Ok(bytes),
            other => Err(unexpected(&other)),
        }
    }

    /// `count` instructions decoded at `address` ([`Request::Disassemble`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn disassemble(&self, address: Address, count: usize) -> Result<Vec<DisassembledInstruction>>
    {
        match self.request(Request::Disassemble { address, count })? {
            Response::Instructions(instructions) => Ok(instructions),
            other => Err(unexpected(&other)),
        }
    }

    /// Write `data` at `address` ([`Request::WriteMemory`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn write_memory(&self, address: Address, data: Vec<u8>) -> Result<()>
    {
        self.done(Request::WriteMemory { address, data })
    }

    /// Write `registers` to the selected thread ([`Request::WriteRegisters`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn write_registers(&self, registers: Registers) -> Result<()>
    {
        self.done(Request::WriteRegisters(registers))
    }

    /// Write `registers` to `thread` ([`Request::WriteThreadRegisters`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn write_thread_registers(&self, thread: ThreadId, registers: Registers) -> Result<()>
    {
        self.done(Request::WriteThreadRegisters { thread, registers })
    }

    /// The target's mapped memory regions ([`Request::MemoryRegions`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn memory_regions(&self) -> Result<Vec<MemoryRegion>>
    {
        match self.request(Request::MemoryRegions)? {
            Response::MemoryRegions(regions) => Ok(regions),
            other => Err(unexpected(&other)),
        }
    }

    /// Keep every other thread suspended for the whole of a source step, or not
    /// ([`Request::SetSchedulerLocking`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn set_scheduler_locking(&self, on: bool) -> Result<()>
    {
        self.done(Request::SetSchedulerLocking(on))
    }

    /// Whether source steps keep every other thread suspended
    /// ([`Request::SchedulerLocking`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn scheduler_locking(&self) -> Result<bool>
    {
        match self.request(Request::SchedulerLocking)? {
            Response::SchedulerLocking(on) => Ok(on),
            other => Err(unexpected(&other)),
        }
    }

    /// Choose which callees `step` runs over: none, the standard library (the default),
    /// or the standard library and dependencies ([`Request::SetStepFilter`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn set_step_filter(&self, filter: StepFilter) -> Result<()>
    {
        self.done(Request::SetStepFilter(filter))
    }

    /// Which callees `step` runs over ([`Request::StepFilter`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn step_filter(&self) -> Result<StepFilter>
    {
        match self.request(Request::StepFilter)? {
            Response::StepFilter(filter) => Ok(filter),
            other => Err(unexpected(&other)),
        }
    }

    /// Pass `signal` (the platform's number) on to the program without a stop, or stop for
    /// it ([`Request::SetSignalPass`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn set_signal_pass(&self, signal: i32, pass: bool) -> Result<()>
    {
        self.done(Request::SetSignalPass { signal, pass })
    }

    /// The signals passed on without a stop, in ascending order
    /// ([`Request::PassedSignals`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn passed_signals(&self) -> Result<Vec<i32>>
    {
        match self.request(Request::PassedSignals)? {
            Response::PassedSignals(signals) => Ok(signals),
            other => Err(unexpected(&other)),
        }
    }

    /// The symbols at `address` ([`Request::Symbolicate`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn symbolicate(&self, address: Address) -> Result<Option<Symbolication>>
    {
        match self.request(Request::Symbolicate(address))? {
            Response::Symbolication(symbolication) => Ok(symbolication),
            other => Err(unexpected(&other)),
        }
    }

    /// The function and source line of `address` ([`Request::SourcePosition`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn source_position(&self, address: Address) -> Result<SourcePosition>
    {
        match self.request(Request::SourcePosition(address))? {
            Response::SourcePosition(position) => Ok(position),
            other => Err(unexpected(&other)),
        }
    }

    /// The loaded images ([`Request::Images`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn images(&self) -> Result<Vec<LoadedImage>>
    {
        match self.request(Request::Images)? {
            Response::Images(images) => Ok(images),
            other => Err(unexpected(&other)),
        }
    }

    /// The load addresses of the loaded images with source debug information
    /// ([`Request::ImagesWithDebugInfo`]): the main executable when it has, then each
    /// library a source breakpoint searches.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn images_with_debug_info(&self) -> Result<Vec<Address>>
    {
        match self.request(Request::ImagesWithDebugInfo)? {
            Response::ImagesWithDebugInfo(addresses) => Ok(addresses),
            other => Err(unexpected(&other)),
        }
    }

    /// How many source files with line information have a path containing `filter`
    /// (ignoring ASCII case), and files `start..start + count` of them in path order
    /// ([`Request::SourceFiles`]). Works at the launch stop, before the program runs.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn source_files(&self, filter: Option<String>, start: usize, count: usize) -> Result<(usize, Vec<SourceFile>)>
    {
        match self.request(Request::SourceFiles { filter, start, count })? {
            Response::SourceFiles { total, files } => Ok((total, files)),
            other => Err(unexpected(&other)),
        }
    }

    /// How many functions with line information have a name containing `filter`
    /// (ignoring ASCII case), and functions `start..start + count` of them in name order
    /// ([`Request::Functions`]). Works at the launch stop, before the program runs.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn functions(&self, filter: Option<String>, start: usize, count: usize) -> Result<(usize, Vec<FunctionSymbol>)>
    {
        match self.request(Request::Functions { filter, start, count })? {
            Response::Functions { total, functions } => Ok((total, functions)),
            other => Err(unexpected(&other)),
        }
    }

    /// The selected frame's arguments and locals, rendered ([`Request::Locals`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn locals(&self) -> Result<Vec<RenderedValue>>
    {
        self.values(Request::Locals)
    }

    /// The operands on `source_line`, the text of the line the selected frame is stopped
    /// on, each evaluated in that frame and named by its path ([`Request::SourceOperands`]).
    ///
    /// # Errors
    ///
    /// The session's error reading the frame's variables.
    pub fn source_operands(&self, source_line: impl Into<String>) -> Result<Vec<RenderedValue>>
    {
        self.values(Request::SourceOperands(source_line.into()))
    }

    /// The main executable's statics whose name contains `filter`, rendered
    /// ([`Request::Globals`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn globals(&self, filter: Option<String>) -> Result<Vec<RenderedValue>>
    {
        self.values(Request::Globals(filter))
    }

    /// Evaluate `path` in the selected frame ([`Request::Evaluate`]).
    ///
    /// # Errors
    ///
    /// The session's error reading the frame's variables or the statics.
    pub fn evaluate(&self, path: Path) -> Result<Evaluation>
    {
        match self.request(Request::Evaluate(path))? {
            Response::Evaluation(evaluation) => Ok(evaluation),
            other => Err(unexpected(&other)),
        }
    }

    /// Evaluate `path` in the selected frame, rendering with `format` instead of
    /// [`ControllerOptions::format`] ([`Request::WithFormat`] of [`Request::Evaluate`]).
    ///
    /// # Errors
    ///
    /// The session's error reading the frame's variables or the statics.
    pub fn evaluate_with(&self, path: Path, format: FormatOptions) -> Result<Evaluation>
    {
        match self.request(Request::WithFormat {
            format,
            request: Box::new(Request::Evaluate(path)),
        })? {
            Response::Evaluation(evaluation) => Ok(evaluation),
            other => Err(unexpected(&other)),
        }
    }

    /// What the session knows about `event` ([`Request::StopDetails`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn stop_details(&self, event: StopEvent) -> Result<StopDetails>
    {
        match self.request(Request::StopDetails(event))? {
            Response::StopDetails(details) => Ok(details),
            other => Err(unexpected(&other)),
        }
    }

    /// The warnings about the process ([`Request::ProcessNotices`]), for the message that says
    /// it started: read them after [`start`](Self::start) or [`relaunch`](Self::relaunch).
    /// Empty when there is nothing to say.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn process_notices(&self) -> Result<Vec<Notice>>
    {
        notices(self.request(Request::ProcessNotices)?)
    }

    /// The warnings about the variables of frame `index` of `thread`
    /// ([`ReadRequest::FrameNotices`]), for the message that lists them. Empty when there is
    /// nothing to say. Show what it returns: a warning about the session is in one answer
    /// only. An error about one name uses [`lookup_notices`](Self::lookup_notices).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn frame_notices(&self, thread: ThreadId, index: usize) -> Result<Vec<Notice>>
    {
        self.frame_notices_stamped(thread, index).map(Stamped::into_value)
    }

    /// The warnings that explain why a name is no variable of frame `index` of `thread`
    /// ([`ReadRequest::LookupNotices`]), for the error that says so.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn lookup_notices(&self, thread: ThreadId, index: usize) -> Result<Vec<Notice>>
    {
        self.stamped(ReadRequest::LookupNotices { thread, index }, notices)
            .map(Stamped::into_value)
    }

    /// [`frame_notices`](Self::frame_notices), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn frame_notices_stamped(&self, thread: ThreadId, index: usize) -> Result<Stamped<Vec<Notice>>>
    {
        self.stamped(ReadRequest::FrameNotices { thread, index }, notices)
    }

    /// Attach `notice` to `place`, as a check would, until the controller ends.
    ///
    /// Only with the `test-util` feature: a front end only reads notices.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    #[cfg(any(test, feature = "test-util"))]
    pub fn add_notice(&self, place: NoticePlace, notice: Notice) -> Result<()>
    {
        self.done(Request::AddNotice(place, notice))
    }

    /// At most `limit` frames of `thread` with their registers ([`Request::StackTrace`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn stack_trace_for(&self, thread: ThreadId, limit: usize) -> Result<StackTrace>
    {
        self.stack_trace_stamped(thread, limit).map(Stamped::into_value)
    }

    /// [`stack_trace_for`](Self::stack_trace_for), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn stack_trace_stamped(&self, thread: ThreadId, limit: usize) -> Result<Stamped<StackTrace>>
    {
        self.stamped(ReadRequest::StackTrace { thread, limit }, |response| match response {
            Response::StackTrace(trace) => Ok(trace),
            other => Err(unexpected(&other)),
        })
    }

    /// `thread`'s registers ([`Request::ThreadRegisters`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn thread_registers(&self, thread: ThreadId) -> Result<Registers>
    {
        self.thread_registers_stamped(thread).map(Stamped::into_value)
    }

    /// [`thread_registers`](Self::thread_registers), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn thread_registers_stamped(&self, thread: ThreadId) -> Result<Stamped<Registers>>
    {
        self.stamped(ReadRequest::ThreadRegisters(thread), |response| match response {
            Response::Registers(registers) => Ok(registers),
            other => Err(unexpected(&other)),
        })
    }

    /// The registers known for frame `index` of `thread` ([`Request::FrameRegisters`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn frame_registers(&self, thread: ThreadId, index: usize) -> Result<Option<FrameRegisters>>
    {
        self.frame_registers_stamped(thread, index).map(Stamped::into_value)
    }

    /// [`frame_registers`](Self::frame_registers), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn frame_registers_stamped(&self, thread: ThreadId, index: usize) -> Result<Stamped<Option<FrameRegisters>>>
    {
        self.stamped(ReadRequest::FrameRegisters { thread, index }, |response| match response {
            Response::FrameRegisters(registers) => Ok(registers),
            other => Err(unexpected(&other)),
        })
    }

    /// Value-tree nodes for frame `index` of `thread` ([`Request::FrameNodes`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn frame_nodes(&self, thread: ThreadId, index: usize) -> Result<Vec<ValueNode>>
    {
        self.frame_nodes_stamped(thread, index).map(Stamped::into_value)
    }

    /// [`frame_nodes`](Self::frame_nodes), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn frame_nodes_stamped(&self, thread: ThreadId, index: usize) -> Result<Stamped<Vec<ValueNode>>>
    {
        self.stamped(ReadRequest::FrameNodes { thread, index }, nodes)
    }

    /// How many statics the main executable has, and nodes for statics
    /// `start..start + count` ([`Request::StaticNodes`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn static_nodes(&self, start: usize, count: usize) -> Result<(usize, Vec<ValueNode>)>
    {
        self.static_nodes_stamped(start, count).map(Stamped::into_value)
    }

    /// [`static_nodes`](Self::static_nodes), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn static_nodes_stamped(&self, start: usize, count: usize) -> Result<Stamped<(usize, Vec<ValueNode>)>>
    {
        self.stamped(ReadRequest::StaticNodes { start, count }, |response| match response {
            Response::StaticNodes { total, nodes } => Ok((total, nodes)),
            other => Err(unexpected(&other)),
        })
    }

    /// Children `start..start + count` of a node ([`Request::ExpandValue`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request, such as a handle from an earlier stop.
    pub fn expand_value(&self, handle: ValueHandle, start: u64, count: usize) -> Result<Vec<ValueNode>>
    {
        self.expand_value_stamped(handle, start, count).map(Stamped::into_value)
    }

    /// [`expand_value`](Self::expand_value), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request, such as a handle from an earlier stop.
    pub fn expand_value_stamped(&self, handle: ValueHandle, start: u64, count: usize) -> Result<Stamped<Vec<ValueNode>>>
    {
        self.stamped(ReadRequest::ExpandValue { handle, start, count }, nodes)
    }

    /// Evaluate `path` to a node in frame `index` of `thread` ([`Request::EvaluateNode`]).
    ///
    /// # Errors
    ///
    /// The session's error reading the frame's variables or the statics.
    pub fn evaluate_node(&self, thread: ThreadId, index: usize, path: Path) -> Result<NodeEvaluation>
    {
        self.evaluate_node_stamped(thread, index, path).map(Stamped::into_value)
    }

    /// [`evaluate_node`](Self::evaluate_node), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error reading the frame's variables or the statics.
    pub fn evaluate_node_stamped(&self, thread: ThreadId, index: usize, path: Path) -> Result<Stamped<NodeEvaluation>>
    {
        self.stamped(ReadRequest::EvaluateNode { thread, index, path }, |response| match response {
            Response::NodeEvaluation(evaluation) => Ok(evaluation),
            other => Err(unexpected(&other)),
        })
    }

    /// Run `query` over a local of the selected frame or a static ([`ReadRequest::Query`]),
    /// starting at source position `start`.
    ///
    /// # Errors
    ///
    /// The query's parse or evaluation error, or the session's error reading the frame.
    pub fn query(&self, query: Query, start: u64) -> Result<QueryOutput>
    {
        self.query_stamped(query, start).map(Stamped::into_value)
    }

    /// [`query`](Self::query), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The query's parse or evaluation error, or the session's error reading the frame.
    pub fn query_stamped(&self, query: Query, start: u64) -> Result<Stamped<QueryOutput>>
    {
        self.stamped(
            ReadRequest::Query {
                query: Box::new(query),
                start,
            },
            |response| match response {
                Response::Query(output) => Ok(*output),
                other => Err(unexpected(&other)),
            },
        )
    }

    /// The live tasks of the program's async runtime ([`Request::AsyncTasks`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn async_tasks(&self) -> Result<AsyncTasks>
    {
        self.async_tasks_stamped().map(Stamped::into_value)
    }

    /// [`async_tasks`](Self::async_tasks), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn async_tasks_stamped(&self) -> Result<Stamped<AsyncTasks>>
    {
        self.stamped(ReadRequest::AsyncTasks, |response| match response {
            Response::AsyncTasks(tasks) => Ok(tasks),
            other => Err(unexpected(&other)),
        })
    }

    /// The logical async call chain of the task with id `task`, innermost first
    /// ([`Request::AsyncBacktrace`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request, such as no task with that id in the stop.
    pub fn async_backtrace(&self, task: u64) -> Result<Vec<AsyncFrame>>
    {
        self.async_backtrace_stamped(task).map(Stamped::into_value)
    }

    /// [`async_backtrace`](Self::async_backtrace), with the stop it was served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request, such as no task with that id in the stop.
    pub fn async_backtrace_stamped(&self, task: u64) -> Result<Stamped<Vec<AsyncFrame>>>
    {
        self.stamped(ReadRequest::AsyncBacktrace(task), |response| match response {
            Response::AsyncFrames(frames) => Ok(frames),
            other => Err(unexpected(&other)),
        })
    }

    /// The live locals, upvars and awaited future of `frame`, from the current stop
    /// ([`Request::AsyncFrameVariables`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request, such as a frame from an earlier stop.
    pub fn async_frame_variables(&self, frame: AsyncFrame) -> Result<AsyncFrameVariables>
    {
        self.async_frame_variables_stamped(frame).map(Stamped::into_value)
    }

    /// [`async_frame_variables`](Self::async_frame_variables), with the stop it was
    /// served in.
    ///
    /// # Errors
    ///
    /// The session's error for the request, such as a frame from an earlier stop.
    pub fn async_frame_variables_stamped(&self, frame: AsyncFrame) -> Result<Stamped<AsyncFrameVariables>>
    {
        self.stamped(ReadRequest::AsyncFrameVariables(frame), |response| match response {
            Response::AsyncFrameVariables(variables) => Ok(variables),
            other => Err(unexpected(&other)),
        })
    }

    /// Observe the selected frame's locals as a delta against its cached baseline (or
    /// full locals with a [`DeltaFallback`](crate::DeltaFallback) reason) plus all active
    /// pinned expressions ([`Request::ObserveDelta`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn observe_delta(&self, base: Option<u64>, full: bool, source_file: Option<String>) -> Result<DeltaObservation>
    {
        match self.request(Request::ObserveDelta { base, full, source_file })? {
            Response::Delta(observation) => Ok(*observation),
            other => Err(unexpected(&other)),
        }
    }

    /// Add a pinned expression (`pin <path>`) reported at every stop ([`Request::AddPin`]).
    /// Idempotent by canonical path.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn add_pin(&self, path: Path) -> Result<Pin>
    {
        match self.request(Request::AddPin(path))? {
            Response::Pin(pin) => Ok(pin),
            other => Err(unexpected(&other)),
        }
    }

    /// Remove a pinned expression by id ([`Request::RemovePin`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::InvalidArgument`] when no pin has that id.
    pub fn remove_pin(&self, id: PinId) -> Result<Pin>
    {
        match self.request(Request::RemovePin(id))? {
            Response::Pin(pin) => Ok(pin),
            other => Err(unexpected(&other)),
        }
    }

    /// Remove a pinned expression by path ([`Request::RemovePinByPath`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::InvalidArgument`] when no pin matches that path.
    pub fn remove_pin_by_path(&self, path: impl Into<String>) -> Result<Pin>
    {
        match self.request(Request::RemovePinByPath(path.into()))? {
            Response::Pin(pin) => Ok(pin),
            other => Err(unexpected(&other)),
        }
    }

    /// List every active pinned expression, in id order ([`Request::Pins`]).
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended.
    pub fn pins(&self) -> Result<Vec<Pin>>
    {
        match self.request(Request::Pins)? {
            Response::Pins(pins) => Ok(pins),
            other => Err(unexpected(&other)),
        }
    }

    /// Evaluate every active pinned expression in the selected frame ([`Request::EvaluatePins`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn evaluate_pins(&self) -> Result<Vec<PinnedValue>>
    {
        match self.request(Request::EvaluatePins)? {
            Response::PinnedValues(values) => Ok(values),
            other => Err(unexpected(&other)),
        }
    }

    /// Serve the read `read` as a [`Request::Stamped`] and `take` its answer.
    fn stamped<T>(&self, read: ReadRequest, take: impl FnOnce(Response) -> Result<T>) -> Result<Stamped<T>>
    {
        match self.request(Request::Stamped(read))? {
            Response::Stamped(Stamped { value, stop_generation }) => Ok(Stamped {
                value: take(*value)?,
                stop_generation,
            }),
            other => Err(unexpected(&other)),
        }
    }

    fn done(&self, request: Request) -> Result<()>
    {
        match self.request(request)? {
            Response::Done => Ok(()),
            other => Err(unexpected(&other)),
        }
    }

    fn frame(&self, request: Request) -> Result<StackFrame>
    {
        match self.request(request)? {
            Response::Frame(frame) => Ok(frame),
            other => Err(unexpected(&other)),
        }
    }

    fn values(&self, request: Request) -> Result<Vec<RenderedValue>>
    {
        match self.request(request)? {
            Response::Values(values) => Ok(values),
            other => Err(unexpected(&other)),
        }
    }

    /// Run `task` with the session on the controller thread and return its result.
    ///
    /// Only with the `test-util` feature: front ends use the typed requests.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::ControllerStopped`] when the worker has ended or `task` panicked
    /// (the controller then shuts down); [`DebuggerError::InvalidArgument`] when called
    /// from inside a task.
    #[cfg(any(test, feature = "test-util"))]
    pub fn with_session<R>(&self, task: impl FnOnce(&mut Session) -> R + Send + 'static) -> Result<R>
    where
        R: Send + 'static,
    {
        let (result, received) = mpsc::channel();
        let task = SessionTask::new(move |session| {
            let _ = result.send(task(session));
        });
        match self.request(Request::WithSession(task))? {
            Response::Done => received.recv().map_err(|_| disconnected()),
            other => Err(unexpected(&other)),
        }
    }

    /// Queue `request` and return the receiver its answer arrives on.
    ///
    /// Tests use this to put several requests in the worker's inbox before it drains
    /// them. [`request`](Self::request) waits for the answer, so the worker would serve
    /// the first before the second was sent.
    ///
    /// # Errors
    ///
    /// The receiver yields the session's error, [`DebuggerError::ControllerStopped`] when
    /// the controller has shut down, or [`DebuggerError::InvalidArgument`] when the call
    /// was made on the worker thread.
    #[cfg(any(test, feature = "test-util"))]
    #[must_use]
    pub fn submit(&self, request: Request) -> mpsc::Receiver<Result<Response>>
    {
        let (reply, answer) = mpsc::channel();
        if std::thread::current().id() == self.worker_id {
            let _ = reply.send(Err(DebuggerError::InvalidArgument(
                "a controller request from inside a session task would deadlock".to_owned(),
            )));
            return answer;
        }
        if let Err(std::sync::mpsc::SendError(Message::Request(_, reply))) =
            self.requests.send(Message::Request(Box::new(request), reply))
        {
            let _ = reply.send(Err(disconnected()));
        }
        answer
    }
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::LaunchSpec;
    use crate::mock::{MockBackend, MockObjectFormat, MockStop, arm64_registers};

    const THREAD: ThreadId = ThreadId::new(1);
    /// Long enough for anything here; a hang fails instead of blocking.
    const LONG: Duration = Duration::from_secs(20);

    /// The program runs when `call` is made, and stops with a signal once the
    /// unread events were discarded and before the resume is served. Returns what `call`
    /// makes of it; the run it starts ends with exit code 9.
    fn called_as_an_earlier_run_stops<T>(call: impl FnOnce(&Controller) -> T) -> T
    {
        let mock = MockBackend::new().with_thread(THREAD, arm64_registers());
        let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
        let controller = Arc::new(Controller::spawn(session, ControllerOptions::default()).expect("spawn"));
        controller
            .start(Target::Launch(LaunchSpec::new("/bin/prog")))
            .expect("launch");
        // Leaves this run's `Continued` unread, for the hook to see it discarded.
        controller.resume(ResumeMode::Continue).expect("resume");

        let handle = Arc::downgrade(&controller);
        let script = mock.clone();
        let (waits, waiting) = mpsc::channel();
        mock.before_next_wait(move || {
            waits.send(()).expect("say that the worker waits");
            let started = Instant::now();
            while handle.upgrade().is_some_and(|controller| !controller.events.is_empty()) {
                assert!(started.elapsed() < LONG, "the events were not discarded");
                std::thread::sleep(Duration::from_millis(1));
            }
            // This wait returns the signal. The resume is served after it.
            script.script(MockStop::new(StopEvent::Signal {
                thread: THREAD,
                signal: 5,
            }));
            script.script(MockStop::new(StopEvent::Exited { code: 9 }));
        });
        // Between two waits the worker would serve the resume at once, and refuse it.
        waiting.recv_timeout(LONG).expect("the worker waits");
        call(&controller)
    }

    #[test]
    fn resume_and_wait_does_not_return_the_stop_of_an_earlier_run()
    {
        let stop = called_as_an_earlier_run_stops(|controller| {
            controller.resume_and_wait(ResumeMode::Continue, Some(LONG)).expect("a stop")
        });
        assert_eq!(stop, Some(StopEvent::Exited { code: 9 }));
    }

    #[test]
    fn a_run_with_a_deadline_does_not_return_the_stop_of_an_earlier_run()
    {
        let outcome = called_as_an_earlier_run_stops(|controller| {
            controller
                .run_until_stop_or_deadline(ResumeMode::Continue, LONG)
                .expect("the run ends")
        });
        assert!(
            matches!(outcome, RunOutcome::Exited(StopEvent::Exited { code: 9 })),
            "{outcome:?}"
        );
    }
}
