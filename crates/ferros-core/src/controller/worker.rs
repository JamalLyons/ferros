//! The controller thread: owns the [`Session`], serves requests, publishes stops.

#[cfg(any(test, feature = "test-util"))]
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Instant;

use super::{ControllerEvent, ControllerOptions, Message, Released, Request, Response, ResumeMode, Status, Target, inspect};
use crate::backend::StopEvent;
use crate::error::{DebuggerError, Result};
use crate::session::{ProcessOwnership, Session, SessionState};

/// Most requests already queued that the worker serves after one wait slice before it
/// waits again, so a stream of requests cannot hold back the program's stop.
const QUEUED_PER_SLICE: usize = 16;

/// State of the controller thread.
pub(super) struct Worker
{
    session: Session,
    options: ControllerOptions,
    inbox: Receiver<Message>,
    publish: Sender<ControllerEvent>,
    target: Option<Target>,
    at_entry: bool,
    /// A resume succeeded and its stop has not been published.
    running: bool,
    /// End of the last wait slice that found nothing.
    idle_until: Instant,
    /// A [`Request::WithSession`] task panicked; the worker shuts down.
    poisoned: bool,
}

/// Whether the worker keeps serving after a message.
enum Flow
{
    Continue,
    Shutdown,
}

impl Worker
{
    pub(super) fn new(
        session: Session,
        options: ControllerOptions,
        inbox: Receiver<Message>,
        publish: Sender<ControllerEvent>,
    ) -> Self
    {
        Self {
            session,
            options,
            inbox,
            publish,
            target: None,
            at_entry: false,
            running: false,
            idle_until: Instant::now(),
            poisoned: false,
        }
    }

    /// Serve requests until shutdown, then release the process.
    pub(super) fn run(mut self)
    {
        'serve: loop {
            if !self.running {
                let message = self.inbox.recv().unwrap_or(Message::Shutdown);
                if let Flow::Shutdown = self.handle(message) {
                    break;
                }
                continue;
            }
            let idle = self.idle_until.saturating_duration_since(Instant::now());
            if idle.is_zero() {
                // The slice is due. Wait before taking more requests, so requests that
                // keep arriving cannot hold back the stop; then serve what queued up.
                self.wait_slice();
                for _ in 0..QUEUED_PER_SLICE {
                    let Ok(message) = self.inbox.try_recv() else {
                        break;
                    };
                    if let Flow::Shutdown = self.handle(message) {
                        break 'serve;
                    }
                }
                continue;
            }
            // A backend whose wait returned early is not asked again before the slice is
            // over; requests are still served at once.
            let message = match self.inbox.recv_timeout(idle) {
                Ok(message) => message,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => Message::Shutdown,
            };
            if let Flow::Shutdown = self.handle(message) {
                break;
            }
        }
        if let Err(error) = self.release() {
            tracing::warn!("releasing the process at controller shutdown failed: {error}");
        }
        // Dropping the session handles what release left (a running attached process).
    }

    /// Serve one message.
    fn handle(&mut self, message: Message) -> Flow
    {
        match message {
            Message::Request(request, reply) => {
                let answer = self.serve(*request);
                // The requester may have gone; the work is done either way.
                let _ = reply.send(answer);
                if self.poisoned { Flow::Shutdown } else { Flow::Continue }
            }
            Message::Shutdown => Flow::Shutdown,
        }
    }

    /// Wait for the running program for one slice and publish its stop, if any.
    fn wait_slice(&mut self)
    {
        let started = Instant::now();
        match self.session.wait(Some(self.options.wait_slice)) {
            Ok(None) => self.idle_until = started + self.options.wait_slice,
            Ok(Some(event)) => {
                self.running = false;
                self.publish_stop(event);
            }
            Err(error) => {
                self.running = false;
                let _ = self.publish.send(ControllerEvent::WaitFailed(error));
            }
        }
    }

    fn publish_stop(&self, event: StopEvent)
    {
        let event = if event.is_terminal() {
            ControllerEvent::Exited(event)
        } else {
            ControllerEvent::Stopped(event)
        };
        let _ = self.publish.send(event);
    }

    fn serve(&mut self, request: Request) -> Result<Response>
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
            Request::Interrupt => self.session.interrupt().map(|()| Response::Done),
            Request::Kill => self.kill().map(Response::Killed),
            Request::Detach => {
                self.session.detach()?;
                self.running = false;
                Ok(Response::Done)
            }
            Request::Release => self.release().map(Response::Released),
            Request::Status => Ok(Response::Status(self.status())),
            Request::SetBreakpoint(location) => {
                inspect::set_breakpoint(&mut self.session, location).map(Response::Breakpoint)
            }
            Request::DeleteBreakpoint(id) => self.session.delete_breakpoint(id).map(|()| Response::Done),
            Request::EnableBreakpoint(id) => self.session.enable_logical_breakpoint(id).map(|()| Response::Done),
            Request::DisableBreakpoint(id) => self.session.disable_logical_breakpoint(id).map(|()| Response::Done),
            Request::Breakpoints => Ok(Response::Breakpoints(self.session.logical_breakpoints().to_vec())),
            Request::Threads => Ok(Response::Threads {
                threads: self.session.threads()?,
                selected: self.session.selected_thread(),
            }),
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
            Request::Images => self.session.images().map(Response::Images),
            Request::Locals => inspect::locals(&mut self.session).map(Response::Values),
            Request::Globals(filter) => inspect::globals(&mut self.session, filter.as_deref()).map(Response::Values),
            Request::Evaluate(path) => inspect::evaluate(&mut self.session, &path).map(Response::Evaluation),
            Request::StopDetails(event) => Ok(Response::StopDetails(inspect::stop_details(&mut self.session, &event))),
            #[cfg(any(test, feature = "test-util"))]
            Request::WithSession(task) => self.run_task(task),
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
        }
        Ok(Response::Done)
    }

    fn start(&mut self, target: Target) -> Result<Response>
    {
        let pid = match &target {
            Target::Launch(spec) => self.session.launch(spec)?,
            Target::Attach(pid) => {
                self.session.attach(*pid)?;
                *pid
            }
        };
        self.target = Some(target);
        self.at_entry = true;
        self.running = false;
        Ok(Response::Started(pid))
    }

    fn resume(&mut self, mode: ResumeMode) -> Result<()>
    {
        let session = &mut self.session;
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
        }?;
        self.at_entry = false;
        self.running = true;
        let _ = self.publish.send(ControllerEvent::Continued);
        Ok(())
    }

    fn kill(&mut self) -> Result<StopEvent>
    {
        let event = self.session.kill()?;
        self.running = false;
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
                Ok(Some(Released::Detached(pid)))
            }
            // A running attached process is interrupted and released when the session
            // is dropped.
            _ => Ok(None),
        }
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
        }
    }
}
