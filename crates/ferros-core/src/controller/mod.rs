//! # Controller: one thread that owns the [`Session`]
//!
//! A front end (the command loop, and later a TUI, JSON or DAP server) does not hold a
//! [`Session`]. It holds a [`Controller`], a handle to a worker thread that owns the
//! session and is the only thread that ever calls it, as the
//! [backend threading rules](crate::backend#threading) require. The handle sends
//! [`Request`]s and gets one [`Response`] for each; the worker publishes what the
//! target does on its own as [`ControllerEvent`]s.
//!
//! ```text
//!  front end                         worker thread ("ferros-controller")
//!  ---------                         -----------------------------------
//!  Controller::resume  --Request-->  Session::resume ... publishes Continued
//!                      <-Response--
//!  Controller::next_event <-------   Session::wait(slice), slice after slice;
//!  Interrupter::interrupt --Req-->     requests are served between slices
//!                                    publishes Stopped or Exited
//! ```
//!
//! Concurrency is plain [`std::thread`] and [`std::sync::mpsc`]; there is no async runtime.
//!
//! ## Policy kept here
//!
//! - **Target**: how the process was obtained ([`Target`]); [`Request::Relaunch`] starts a
//!   launched program again.
//! - **At entry**: whether the process is at its initial stop and has never run
//!   ([`Status::at_entry`]).
//! - **Signals on continue**: [`ResumeMode::Continue`] passes a held signal back to the
//!   program, except the ones in [`ControllerOptions::suppress_on_continue`]. The
//!   numbers are data from the platform; this crate names none.
//! - **Inspection**: front ends read and edit the stopped program only through typed
//!   requests (breakpoints, threads, frames, registers, memory, images, values, stop
//!   details), so the worker can check what each does and a wire protocol can build each
//!   from a message. The payloads are in `controller/inspect.rs`.
//! - **Waiting**: while the program runs, the worker waits in slices of
//!   [`ControllerOptions::wait_slice`] and serves requests between them, so an
//!   [`Interrupter`] on any thread can stop the program.
//! - **Breakpoint edits while running**: adding, removing, enabling or disabling a
//!   breakpoint interrupts a running continue, applies the change and resumes;
//!   [`Request::EditBreakpoints`] applies several under one interrupt. That
//!   internal stop and its resume are not published. A real stop or exit that arrives
//!   instead is published, and the program is not resumed. An interrupt already
//!   outstanding is not issued again. An edit during a source step or an instruction
//!   step does not interrupt: it is applied when that step's stop arrives, before the
//!   stop is published. Queued edits are applied only as a contiguous run at the front
//!   of the queue, so a later edit is not served ahead of an earlier request.
//!
//! ## Events
//!
//! Every successful resume publishes [`ControllerEvent::Continued`]. The worker then
//! publishes one of [`ControllerEvent::Stopped`], [`ControllerEvent::Exited`] or
//! [`ControllerEvent::WaitFailed`] for that run, unless a [`Request::Kill`] ends it first.
//! A [`Request::Kill`] always publishes its own [`ControllerEvent::Exited`]. Events stay queued until the handle reads them; a front end
//! that only cares about the next run can [`drain_events`](Controller::drain_events)
//! before it resumes. Queued [`ControllerEvent::Output`] memory is bounded by
//! [`ControllerOptions::max_queued_output_bytes`] (default [`DEFAULT_MAX_QUEUED_OUTPUT_BYTES`],
//! approximate total memory counting [`OUTPUT_EVENT_OVERHEAD`] per queued `Output` event
//! plus its text bytes): consecutive chunks on the same stream are coalesced, and when new
//! output would exceed the bound, the oldest queued output is dropped and replaced in-place
//! by a [`ControllerEvent::OutputDropped`] marker (merged with any adjacent marker), while
//! [`Controller::dropped_output_bytes`] tracks total dropped text bytes. Lifecycle events
//! ([`ControllerEvent::Continued`], [`ControllerEvent::Stopped`],
//! [`ControllerEvent::Exited`], [`ControllerEvent::WaitFailed`]) and drop markers are never
//! dropped and keep their relative order.
//!
//! ## Captured output
//!
//! A controller made with [`Controller::spawn_capturing`] publishes what a launched
//! program writes to stdout and stderr as [`ControllerEvent::Output`], on the same
//! channel. It drains both streams before it publishes that process's
//! [`ControllerEvent::Exited`], and settles the streams the platform can probe before a
//! [`ControllerEvent::Stopped`], so output written before a stop or exit arrives before
//! it unless it was dropped by the queue bound, in which case a
//! [`ControllerEvent::OutputDropped`] marker sits where it was;
//! each wait is bounded by [`ControllerOptions::output_drain_timeout`]. The platform
//! makes the OS endpoints; `controller/stdio.rs` has the details.
//!
//! ## Shutdown
//!
//! Dropping the [`Controller`] releases the process as [`Request::Release`] does (a
//! launched process is killed, a stopped attached one is detached; a running attached
//! one is left to the session's drop, which interrupts and detaches it), then ends and
//! joins the worker. [`Interrupter`]s that outlive the handle report an error.
//!
//! ## Example
//!
//! ```
//! use ferros_core::backend::mock::MockBackend;
//! use ferros_core::controller::{
//!     Controller, ControllerEvent, ControllerOptions, ResumeMode, Target,
//! };
//! use ferros_core::objfile::mock::MockObjectFormat;
//! use ferros_core::{LaunchSpec, Session, StopEvent};
//!
//! let mock = MockBackend::new();
//! mock.script(ferros_core::backend::mock::MockStop::new(
//!     StopEvent::Exited { code: 0 },
//! ));
//! let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
//! let controller = Controller::spawn(session, ControllerOptions::default());
//! controller
//!     .start(Target::Launch(LaunchSpec::new("/bin/prog")))
//!     .unwrap();
//! controller.resume(ResumeMode::Continue).unwrap();
//! assert!(matches!(
//!     controller.next_event(None),
//!     Ok(Some(ControllerEvent::Continued { thread: None }))
//! ));
//! assert!(matches!(
//!     controller.next_event(None),
//!     Ok(Some(ControllerEvent::Exited(StopEvent::Exited { code: 0 })))
//! ));
//! ```
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Submodules ----`: `breakpoints`, `events`, `inspect`, `stdio`, `worker` (the worker's helpers).
//! - `---- Types and constants ----`: `DEFAULT_WAIT_SLICE`, `DEFAULT_MAX_QUEUED_OUTPUT_BYTES`, `Target`, `ControllerOptions`,
//!   `ResumeMode`, `Released`, `Status`, `SessionTask`, `Request`, `Stamped`, `Response`,
//!   `ControllerEvent`.
//! - `---- Request channel ----`: `Message`, `disconnected`, `unexpected`, `nodes`, `call`.
//! - `---- Controller ----`: `Controller` and its `Drop`.
//! - `---- Interrupter and Requester ----`: `interrupt`, `Interrupter`, `Requester` (`request`, `submit`).

// ---- Submodules ----
mod breakpoints;
mod events;
mod inspect;
mod stdio;
mod worker;

use std::fmt;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{JoinHandle, ThreadId as OsThreadId};
use std::time::Duration;

pub use self::events::OUTPUT_EVENT_OVERHEAD;
pub use self::inspect::{Evaluation, NodeEvaluation, RenderedValue, StopDetails, ValueOrigin};
pub use self::stdio::{
    CaptureEndpoints, CapturedStream, OUTPUT_DRAIN_TIMEOUT, Output, OutputStream, StdioCapture, StreamProbe,
};
use crate::backend::{DetachMode, LaunchSpec, LoadedImage, StopEvent};
use crate::error::{DebuggerError, Result};
use crate::session::{BreakpointLocation, LogicalBreakpoint, LogicalBreakpointId, ProcessOwnership, Session, SessionState};
use crate::types::{Address, FrameRegisters, ProcessId, Registers, StackFrame, StackTrace, ThreadId};
use crate::values::{Path, ValueHandle, ValueNode};

// ---- Types and constants ----
/// Default length of each [`Session::wait`] slice while the program runs.
pub const DEFAULT_WAIT_SLICE: Duration = Duration::from_millis(50);

/// Default of [`ControllerOptions::max_queued_output_bytes`]: 1 MiB of approximate
/// queued [`ControllerEvent::Output`] memory (text plus [`OUTPUT_EVENT_OVERHEAD`] per
/// event) kept before oldest output is dropped.
pub const DEFAULT_MAX_QUEUED_OUTPUT_BYTES: usize = 1024 * 1024;

/// How the session got its process, and how [`Request::Relaunch`] starts it again.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target
{
    /// Started from this spec; it can be launched again after it ended.
    Launch(LaunchSpec),
    /// Attached to this pid; it cannot be restarted.
    Attach(ProcessId),
}

/// Settings of a [`Controller`], fixed when it is spawned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControllerOptions
{
    /// Signals that [`ResumeMode::Continue`] does not pass back to the program when the
    /// last stop was one of them (for example the platform's terminal interrupt and
    /// terminal stop signals). Any other held signal is passed on.
    pub suppress_on_continue: Vec<i32>,
    /// Longest single [`Session::wait`] while the program runs; requests (an interrupt)
    /// are served between slices.
    pub wait_slice: Duration,
    /// Longest wait for captured output before an event that must follow it: until the
    /// streams reach end of file before [`ControllerEvent::Exited`], until they are
    /// settled before [`ControllerEvent::Stopped`] (`controller/stdio.rs` has the rules).
    /// Unused without capture. Default [`OUTPUT_DRAIN_TIMEOUT`].
    pub output_drain_timeout: Duration,
    /// Approximate maximum total memory of unread [`ControllerEvent::Output`] events kept
    /// in the event queue, counting [`OUTPUT_EVENT_OVERHEAD`] per queued `Output` event
    /// plus its text bytes. When new output would exceed this bound, the oldest queued
    /// output is dropped and replaced with [`ControllerEvent::OutputDropped`]; non-output
    /// events ([`ControllerEvent::Stopped`], [`ControllerEvent::Exited`],
    /// [`ControllerEvent::Continued`], [`ControllerEvent::WaitFailed`]) and drop markers
    /// are never dropped. Default [`DEFAULT_MAX_QUEUED_OUTPUT_BYTES`].
    pub max_queued_output_bytes: usize,
}

impl Default for ControllerOptions
{
    fn default() -> Self
    {
        Self {
            suppress_on_continue: Vec::new(),
            wait_slice: DEFAULT_WAIT_SLICE,
            output_drain_timeout: stdio::OUTPUT_DRAIN_TIMEOUT,
            max_queued_output_bytes: DEFAULT_MAX_QUEUED_OUTPUT_BYTES,
        }
    }
}

/// How a [`Request::Resume`] lets the program run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ResumeMode
{
    /// Resume every thread. A held signal is passed on unless it is in
    /// [`ControllerOptions::suppress_on_continue`]; a fault holds none.
    Continue,
    /// Execute one instruction of this thread ([`Session::step_instruction`]).
    StepInstruction(ThreadId),
    /// One source line over calls ([`Session::step_over`]).
    StepOver,
    /// One source line into calls ([`Session::step_into`]).
    StepInto,
    /// Run to the caller of the current frame ([`Session::step_out`]).
    StepOut,
    /// One source line of this thread over calls ([`Session::step_over_for`]). The
    /// selected thread is unchanged until the stop selects the thread that stopped.
    StepOverThread(ThreadId),
    /// One source line of this thread into calls ([`Session::step_into_for`]).
    StepIntoThread(ThreadId),
    /// Run this thread to the caller of its innermost frame ([`Session::step_out_for`]).
    StepOutThread(ThreadId),
}

/// What [`Request::Release`] did to the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Released
{
    /// The launched process with this pid was killed.
    Killed(ProcessId),
    /// The attached process with this pid was detached and keeps running.
    Detached(ProcessId),
}

/// The answer to [`Request::EditBreakpoints`]: one result per deletion and per addition,
/// in request order. One failing part does not stop the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointEdits
{
    /// Per deletion: `None` when deleted, else why not.
    pub deleted: Vec<Option<String>>,
    /// Per addition: the new breakpoint, or why it was not set.
    pub added: Vec<std::result::Result<LogicalBreakpoint, String>>,
}

/// A snapshot of the controller and its session, answered by [`Request::Status`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status
{
    /// The session's state.
    pub state: SessionState,
    /// The process, if there is one.
    pub pid: Option<ProcessId>,
    /// Whether the process was launched or attached.
    pub ownership: Option<ProcessOwnership>,
    /// The target of the last successful start, if any.
    pub target: Option<Target>,
    /// The process is at its initial stop and has never run.
    pub at_entry: bool,
    /// A resume succeeded and its stop has not been published yet.
    pub running: bool,
    /// The last stop of the process, if any ([`Session::last_stop`]).
    pub last_stop: Option<StopEvent>,
    /// The selected thread ([`Session::selected_thread`]).
    pub selected_thread: Option<ThreadId>,
    /// Index of the selected frame on the selected thread ([`Session::selected_frame`]).
    pub selected_frame: usize,
    /// The current stop's number ([`Session::stop_generation`]). It changes with every
    /// stop, including internal ones that publish no event, so a front end that keys
    /// its own stop-scoped ids by it never answers with an earlier stop's data.
    pub stop_generation: u64,
}

/// Work run on the controller thread with the session ([`Request::WithSession`]).
///
/// Only with the `test-util` feature: front ends use the typed requests, which the
/// controller can check. A task reads the session or edits it while the program is stopped. It must not resume,
/// wait for, or interrupt the program (use the [`Controller`] requests), and must not move
/// the session out or to another thread. A request sent from inside a task to its own
/// controller fails instead of deadlocking. A task that panics is answered with an error
/// and ends the controller: the process is released as on drop.
#[cfg(any(test, feature = "test-util"))]
pub struct SessionTask(Box<dyn FnOnce(&mut Session) + Send>);

#[cfg(any(test, feature = "test-util"))]
impl SessionTask
{
    /// Wrap `task`.
    pub fn new(task: impl FnOnce(&mut Session) + Send + 'static) -> Self
    {
        Self(Box::new(task))
    }
}

#[cfg(any(test, feature = "test-util"))]
impl fmt::Debug for SessionTask
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str("SessionTask")
    }
}

/// A request to the controller thread. Each is answered with one [`Response`] (or an
/// error) in the order sent.
#[derive(Debug)]
#[non_exhaustive]
pub enum Request
{
    /// Launch or attach. Answered with [`Response::Started`].
    Start(Target),
    /// Launch the [`Target::Launch`] program again after it ended. Answered with
    /// [`Response::Started`].
    Relaunch,
    /// Let the stopped program run. Answered with [`Response::Resumed`] once it runs;
    /// its stop is published as an event.
    Resume(ResumeMode),
    /// Ask a running program to stop; does nothing while it is stopped. Answered with
    /// [`Response::Done`]; the stop is published as an event.
    Interrupt,
    /// Terminate the program. Answered with [`Response::Killed`]; also published as
    /// [`ControllerEvent::Exited`].
    Kill,
    /// Detach from the stopped program, leaving it running or stopped as the mode says
    /// ([`Session::detach_with`]). Answered with [`Response::Done`].
    Detach(DetachMode),
    /// Kill a launched process or detach a stopped attached one. Answered with
    /// [`Response::Released`].
    Release,
    /// Answered with [`Response::Status`].
    Status,
    /// Add a breakpoint ([`Session::set_breakpoint`]). Answered with
    /// [`Response::Breakpoint`].
    SetBreakpoint(BreakpointLocation),
    /// Remove a breakpoint ([`Session::delete_breakpoint`]). Answered with
    /// [`Response::Done`].
    DeleteBreakpoint(LogicalBreakpointId),
    /// Re-arm a breakpoint ([`Session::enable_logical_breakpoint`]). Answered with
    /// [`Response::Done`].
    EnableBreakpoint(LogicalBreakpointId),
    /// Stop trapping at a breakpoint ([`Session::disable_logical_breakpoint`]). Answered
    /// with [`Response::Done`].
    DisableBreakpoint(LogicalBreakpointId),
    /// Delete some breakpoints and add others as one edit: while the program runs, under
    /// one interrupt and one resume, so no moment exists with the old traps gone and the
    /// new ones not yet planted. Answered with [`Response::BreakpointEdits`].
    EditBreakpoints
    {
        /// Breakpoints to delete, in order.
        delete: Vec<LogicalBreakpointId>,
        /// Locations to add, in order.
        add: Vec<BreakpointLocation>,
    },
    /// Every breakpoint ([`Session::logical_breakpoints`]). Answered with
    /// [`Response::Breakpoints`].
    Breakpoints,
    /// The threads and the selected one. Answered with [`Response::Threads`].
    Threads,
    /// Select a thread ([`Session::select_thread`]). Answered with [`Response::Done`].
    SelectThread(ThreadId),
    /// The selected thread's frames, at most `limit`, and the selected frame's index.
    /// Answered with [`Response::Backtrace`].
    Backtrace
    {
        /// Most frames returned.
        limit: usize,
    },
    /// Select a frame ([`Session::select_frame`]). Answered with [`Response::Frame`].
    SelectFrame(usize),
    /// The selected frame ([`Session::selected_stack_frame`]). Answered with
    /// [`Response::Frame`].
    SelectedFrame,
    /// The selected thread's registers ([`Session::read_registers`]). Answered with
    /// [`Response::Registers`].
    Registers,
    /// Read memory ([`Session::read_memory`]). Answered with [`Response::Memory`].
    ReadMemory
    {
        /// First byte.
        address: Address,
        /// Bytes to read.
        len: usize,
    },
    /// The loaded images ([`Session::images`]). Answered with [`Response::Images`].
    Images,
    /// The selected frame's arguments and locals, rendered. Answered with
    /// [`Response::Values`].
    Locals,
    /// The main executable's statics, rendered, whose qualified name contains the filter
    /// ([`Session::statics`]). Answered with [`Response::Values`].
    Globals(Option<String>),
    /// Evaluate a path from a local of the selected frame or, when none has its root's
    /// name, a static. Answered with [`Response::Evaluation`].
    Evaluate(Path),
    /// What the session knows about a stop: the breakpoint hit, the pc and its source
    /// position. Answered with [`Response::StopDetails`].
    StopDetails(StopEvent),
    /// At most `limit` frames of `thread`, with their registers
    /// ([`Session::stack_trace_with_registers_for`]). The selection is unchanged.
    /// Answered with [`Response::StackTrace`].
    StackTrace
    {
        /// The thread to unwind.
        thread: ThreadId,
        /// Most frames returned.
        limit: usize,
    },
    /// `thread`'s registers ([`Session::read_registers_for`]). Answered with
    /// [`Response::Registers`].
    ThreadRegisters(ThreadId),
    /// The registers known for frame `index` of `thread`
    /// ([`Session::frame_registers_for`]). Answered with [`Response::FrameRegisters`].
    FrameRegisters
    {
        /// The thread.
        thread: ThreadId,
        /// The frame, as [`Session::stack_trace_for`] numbers it.
        index: usize,
    },
    /// Value-tree nodes for the arguments and locals of frame `index` of `thread`
    /// ([`Session::frame_variables_for`], [`Session::variable_node`]). Answered with
    /// [`Response::ValueNodes`].
    FrameNodes
    {
        /// The thread.
        thread: ThreadId,
        /// The frame, as [`Session::stack_trace_for`] numbers it.
        index: usize,
    },
    /// Value-tree nodes for statics `start..start + count` of the main executable, and
    /// how many it has ([`Session::statics_page`]). Only that slice is read. Answered
    /// with [`Response::StaticNodes`].
    StaticNodes
    {
        /// First static, in [`Session::statics`] order.
        start: usize,
        /// Most statics; `0` answers only the total.
        count: usize,
    },
    /// Children `start..start + count` of a value-tree node ([`Session::expand_value`]).
    /// Answered with [`Response::ValueNodes`].
    ExpandValue
    {
        /// The node's children handle, from the current stop.
        handle: ValueHandle,
        /// First child.
        start: u64,
        /// Most children.
        count: usize,
    },
    /// Evaluate a path to a value-tree node from a local of frame `index` of `thread`
    /// or, when none has its root's name, a static ([`Session::path_node`]). Answered
    /// with [`Response::NodeEvaluation`].
    EvaluateNode
    {
        /// The thread.
        thread: ThreadId,
        /// The frame, as [`Session::stack_trace_for`] numbers it.
        index: usize,
        /// The path.
        path: Path,
    },
    /// Serve an inspection read ([`Request::StackTrace`], [`Request::ThreadRegisters`],
    /// [`Request::FrameRegisters`], [`Request::FrameNodes`], [`Request::StaticNodes`],
    /// [`Request::ExpandValue`] or [`Request::EvaluateNode`]) and stamp its answer with
    /// the stop it was served in. Answered with [`Response::Stamped`]; any other request
    /// is refused with [`DebuggerError::InvalidArgument`].
    Stamped(Box<Request>),
    /// Run a task with the session ([`SessionTask`] lists what a task must not do).
    /// Answered with [`Response::Done`] after it ran. Only with the `test-util` feature.
    #[cfg(any(test, feature = "test-util"))]
    WithSession(SessionTask),
}

/// A read's answer and the stop it was served in.
///
/// `stop_generation` is [`Session::stop_generation`] sampled in the same worker turn as
/// the read, so it names the stop the answer describes even when the program stopped
/// between an earlier [`Controller::status`] and the read. A front end that keys its
/// stop-scoped ids by generation files the ids it makes from `value` under this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stamped<T>
{
    /// The answer.
    pub value: T,
    /// The stop the answer belongs to.
    pub stop_generation: u64,
}

impl<T> Stamped<T>
{
    /// The answer, without its stop.
    pub fn into_value(self) -> T
    {
        self.value
    }
}

/// The answer to a [`Request`].
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum Response
{
    /// The process was launched or attached.
    Started(ProcessId),
    /// The program runs; its stop will be published.
    Resumed,
    /// The program was killed; the event that records it.
    Killed(StopEvent),
    /// What a release did, or `None` when it did nothing: no process, or an attached
    /// process that is running (the session's drop interrupts and detaches it).
    Released(Option<Released>),
    /// The snapshot asked for.
    Status(Status),
    /// The breakpoint just added.
    Breakpoint(LogicalBreakpoint),
    /// Every breakpoint, in id order.
    Breakpoints(Vec<LogicalBreakpoint>),
    /// What each part of a [`Request::EditBreakpoints`] did.
    BreakpointEdits(BreakpointEdits),
    /// The threads of the process.
    Threads
    {
        /// Every thread, in the backend's order.
        threads: Vec<ThreadId>,
        /// The selected thread.
        selected: Option<ThreadId>,
    },
    /// The selected thread's frames.
    Backtrace
    {
        /// Innermost first.
        frames: Vec<StackFrame>,
        /// Index of the selected frame.
        selected: usize,
    },
    /// One frame.
    Frame(StackFrame),
    /// The selected thread's registers.
    Registers(Registers),
    /// Bytes read from memory.
    Memory(Vec<u8>),
    /// The loaded images.
    Images(Vec<LoadedImage>),
    /// Rendered variables.
    Values(Vec<RenderedValue>),
    /// The result of evaluating a path.
    Evaluation(Evaluation),
    /// What the session knows about a stop.
    StopDetails(StopDetails),
    /// A thread's frames and their registers.
    StackTrace(StackTrace),
    /// The registers of one frame, or `None` past the end of the stack.
    FrameRegisters(Option<FrameRegisters>),
    /// Value-tree nodes.
    ValueNodes(Vec<ValueNode>),
    /// How many statics the main executable has, and the nodes of the slice asked for.
    StaticNodes
    {
        /// Every static of the main executable.
        total: usize,
        /// The slice asked for.
        nodes: Vec<ValueNode>,
    },
    /// The node a path evaluated to.
    NodeEvaluation(NodeEvaluation),
    /// The answer to the read of a [`Request::Stamped`], and the stop it was served in.
    Stamped(Stamped<Box<Response>>),
    /// The request was carried out.
    Done,
}

/// Something the target did, published asynchronously by the controller thread.
#[derive(Debug)]
#[non_exhaustive]
pub enum ControllerEvent
{
    /// A resume succeeded: the program runs.
    Continued
    {
        /// The one thread a step resumed, its peers left suspended; `None` when every
        /// thread resumed ([`ResumeMode::Continue`]).
        thread: Option<ThreadId>,
    },
    /// The program stopped (breakpoint, step, signal, fault, interrupt).
    Stopped(StopEvent),
    /// The program ended ([`StopEvent::is_terminal`]), on its own or by a kill.
    Exited(StopEvent),
    /// Waiting for the running program failed; the controller stops waiting until the
    /// next resume.
    WaitFailed(DebuggerError),
    /// The launched program wrote to a captured stream ([`Controller::spawn_capturing`]).
    /// Published in the order read, before the [`Exited`](Self::Exited) of its process
    /// unless dropped by the queue bound (see `controller/stdio.rs`).
    Output(Output),
    /// Queued [`Output`](Self::Output) was dropped at this position in the event stream
    /// because the queue reached [`ControllerOptions::max_queued_output_bytes`].
    OutputDropped
    {
        /// Number of output text bytes dropped at this point.
        bytes: u64,
    },
}

// ---- Request channel ----
/// A message to the worker.
enum Message
{
    Request(Box<Request>, Sender<Result<Response>>),
    Shutdown,
}

/// The error of a handle whose worker has ended.
fn disconnected() -> DebuggerError
{
    DebuggerError::Io(std::io::Error::new(
        std::io::ErrorKind::BrokenPipe,
        "the controller thread has stopped",
    ))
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
/// The handle of a controller thread. See the [module documentation](self).
///
/// Methods block until the worker answers. While the program runs that is usually within
/// one [`ControllerOptions::wait_slice`]; a request queued behind a slow one (a resume
/// that first steps over breakpoints) waits for it.
pub struct Controller
{
    requests: Sender<Message>,
    worker_id: OsThreadId,
    events: events::EventReceiver,
    worker: Option<JoinHandle<()>>,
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
    /// # Panics
    ///
    /// When the operating system cannot start a thread.
    #[must_use]
    pub fn spawn(session: Session, options: ControllerOptions) -> Self
    {
        Self::spawn_with(session, options, None)
    }

    /// [`spawn`](Self::spawn), and capture the stdout and stderr of every launched
    /// program: `capture` makes their endpoints at each launch, and what the program
    /// writes is published as [`ControllerEvent::Output`] instead of reaching the
    /// debugger's own streams. An attached program's output is not captured.
    ///
    /// # Panics
    ///
    /// When the operating system cannot start a thread.
    #[must_use]
    pub fn spawn_capturing(session: Session, options: ControllerOptions, capture: Box<dyn StdioCapture>) -> Self
    {
        Self::spawn_with(session, options, Some(capture))
    }

    fn spawn_with(session: Session, options: ControllerOptions, capture: Option<Box<dyn StdioCapture>>) -> Self
    {
        let (requests, inbox) = mpsc::channel();
        let (publish, events) = events::channel(options.max_queued_output_bytes);
        let worker = std::thread::Builder::new()
            .name("ferros-controller".to_owned())
            .spawn(move || worker::Worker::new(session, options, inbox, publish, capture).run())
            .expect("spawn the controller thread");
        Self {
            requests,
            worker_id: worker.thread().id(),
            events,
            worker: Some(worker),
        }
    }

    /// Send `request` and wait for its answer.
    ///
    /// # Errors
    ///
    /// The session's error for the request, or an I/O error when the worker has ended.
    pub fn request(&self, request: Request) -> Result<Response>
    {
        call(&self.requests, self.worker_id, request)
    }

    /// A handle that sends requests from another thread (a request reader) while this
    /// one reads events.
    #[must_use]
    pub fn requester(&self) -> Requester
    {
        Requester {
            requests: self.requests.clone(),
            worker_id: self.worker_id,
        }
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

    /// A snapshot of the session and the controller ([`Request::Status`]).
    ///
    /// # Errors
    ///
    /// An I/O error when the worker has ended.
    pub fn status(&self) -> Result<Status>
    {
        match self.request(Request::Status)? {
            Response::Status(status) => Ok(status),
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

    /// Every breakpoint ([`Request::Breakpoints`]).
    ///
    /// # Errors
    ///
    /// An I/O error when the worker has ended.
    pub fn breakpoints(&self) -> Result<Vec<LogicalBreakpoint>>
    {
        match self.request(Request::Breakpoints)? {
            Response::Breakpoints(breakpoints) => Ok(breakpoints),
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
        match self.request(Request::Threads)? {
            Response::Threads { threads, selected } => Ok((threads, selected)),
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

    /// The selected frame's arguments and locals, rendered ([`Request::Locals`]).
    ///
    /// # Errors
    ///
    /// The session's error for the request.
    pub fn locals(&self) -> Result<Vec<RenderedValue>>
    {
        self.values(Request::Locals)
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

    /// What the session knows about `event` ([`Request::StopDetails`]).
    ///
    /// # Errors
    ///
    /// An I/O error when the worker has ended.
    pub fn stop_details(&self, event: StopEvent) -> Result<StopDetails>
    {
        match self.request(Request::StopDetails(event))? {
            Response::StopDetails(details) => Ok(details),
            other => Err(unexpected(&other)),
        }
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
        self.stamped(Request::StackTrace { thread, limit }, |response| match response {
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
        self.stamped(Request::ThreadRegisters(thread), |response| match response {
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
        self.stamped(Request::FrameRegisters { thread, index }, |response| match response {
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
        self.stamped(Request::FrameNodes { thread, index }, nodes)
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
        self.stamped(Request::StaticNodes { start, count }, |response| match response {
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
        self.stamped(Request::ExpandValue { handle, start, count }, nodes)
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
        self.stamped(Request::EvaluateNode { thread, index, path }, |response| match response {
            Response::NodeEvaluation(evaluation) => Ok(evaluation),
            other => Err(unexpected(&other)),
        })
    }

    /// Serve the read `request` as a [`Request::Stamped`] and `take` its answer.
    fn stamped<T>(&self, request: Request, take: impl FnOnce(Response) -> Result<T>) -> Result<Stamped<T>>
    {
        match self.request(Request::Stamped(Box::new(request)))? {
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
    /// An I/O error when the worker has ended or `task` panicked (the controller then
    /// shuts down); [`DebuggerError::InvalidArgument`] when called from inside a task.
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

    /// The next published event, waiting up to `timeout` (forever with `None`).
    /// Returns `Ok(None)` when the timeout passed first.
    ///
    /// # Errors
    ///
    /// An I/O error when the worker has ended and every event was read.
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
}

impl Drop for Controller
{
    /// Release the process (kill a launched one, detach a stopped attached one; the
    /// session's drop interrupts and detaches a running attached one) and join the worker.
    fn drop(&mut self)
    {
        let _ = self.requests.send(Message::Shutdown);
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
    /// Ask the running program to stop, as [`Controller::interrupt`]. The stop is
    /// published to the [`Controller`]'s events.
    ///
    /// # Errors
    ///
    /// The session's interrupt error, or an I/O error when the controller has shut down.
    pub fn interrupt(&self) -> Result<()>
    {
        interrupt(&self.requests, self.worker_id)
    }
}

/// Sends any [`Request`] from another thread; events still go to the [`Controller`].
/// Cloneable. Requests from every handle are served in the order they arrive. A
/// breakpoint edit held for an in-progress step is the exception: it is applied when
/// that step stops, and requests that are not edits are still served while it runs.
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
    /// Send `request` and wait for its answer, as [`Controller::request`].
    ///
    /// # Errors
    ///
    /// The session's error for the request, or an I/O error when the controller has shut
    /// down.
    pub fn request(&self, request: Request) -> Result<Response>
    {
        call(&self.requests, self.worker_id, request)
    }

    /// Queue `request` and return the receiver its answer arrives on.
    ///
    /// Tests use this to put several requests in the worker's inbox before it drains
    /// them. [`request`](Self::request) waits for the answer, so the worker would serve
    /// the first before the second was sent.
    ///
    /// # Errors
    ///
    /// The receiver yields the session's error, or an I/O error when the controller has
    /// shut down or the call was made on the worker thread.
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
