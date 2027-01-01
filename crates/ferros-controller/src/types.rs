//! The controller's public data: options, targets, requests, responses and events.
//!
//! What a front end sends ([`Request`]) and gets back ([`Response`], [`ControllerEvent`]),
//! and the settings fixed at spawn ([`ControllerOptions`]). The handle that sends them is in
//! `handle.rs`; the crate docs describe the policy. Everything here is re-exported at the
//! crate root.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Constants ----`: `DEFAULT_WAIT_SLICE`, `DEFAULT_DEADLINE_STOP_TIMEOUT`,
//!   `DEFAULT_MAX_QUEUED_OUTPUT_BYTES`.
//! - `---- Spawn and status ----`: `Target`, `ControllerOptions`, `StepEditPolicy`, `ResumeMode`, `Released`,
//!   `BreakpointSpec`, `BreakpointEdits`, `Status`, `SessionTask`.
//! - `---- Requests, responses and events ----`: `Request`, `ReadRequest`, `Stamped`, `NamedThread`, `ThreadInfo`,
//!   `Response`, `ControllerEvent`, `RunOutcome`.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use ferros_core::backend::{DetachMode, LaunchSpec, LoadedImage, StopEvent, WatchAccess};
use ferros_core::error::DebuggerError;
#[cfg(any(doc, test, feature = "test-util"))]
use ferros_core::session::Session;
use ferros_core::session::{
    BreakpointLocation, HitCondition, LogCollect, LogicalBreakpoint, LogicalBreakpointId, LogpointMessage, LogpointReport,
    ProcessOwnership, ResolvedLocation, SessionState, SourcePosition, ThreadStopReason, Watchpoint, WatchpointId,
};
use ferros_core::types::{
    Address, FrameRegisters, MemoryRegion, ProcessId, Registers, StackFrame, StackTrace, StepFilter, ThreadId,
};
use ferros_core::values::{FormatOptions, LogMessage, Path, Query, QueryOutput, ValueCondition, ValueHandle, ValueNode};
use ferros_core::{
    AsyncFrame, AsyncFrameVariables, AsyncTasks, DisassembledInstruction, ErrorCatchMode, ErrorCatchStatus, ErrorChain,
    FunctionSymbol, SourceFile, SourceMap, SourceMapFinder, Symbolication,
};

#[cfg(any(test, feature = "test-util"))]
use crate::NoticePlace;
#[cfg(doc)]
use crate::{Controller, OUTPUT_DRAIN_TIMEOUT, OUTPUT_EVENT_OVERHEAD, Requester};
use crate::{
    DeltaObservation, Evaluation, NodeEvaluation, Notice, Output, Pin, PinId, PinnedValue, RenderedValue, StopDetails, stdio,
};

// ---- Constants ----
/// Default length of each [`Session::wait`] slice while the program runs.
pub const DEFAULT_WAIT_SLICE: Duration = Duration::from_millis(50);

/// Default of [`ControllerOptions::deadline_stop_timeout`].
pub const DEFAULT_DEADLINE_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Default of [`ControllerOptions::max_queued_output_bytes`]: 1 MiB of approximate
/// queued [`ControllerEvent::Output`] memory (text plus [`OUTPUT_EVENT_OVERHEAD`] per
/// event) kept before oldest output is dropped.
pub const DEFAULT_MAX_QUEUED_OUTPUT_BYTES: usize = 1024 * 1024;

// ---- Spawn and status ----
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
#[derive(Clone)]
#[non_exhaustive]
pub struct ControllerOptions
{
    /// Signals that [`ResumeMode::Continue`] does not pass back to the program when the
    /// last stop was one of them (for example the platform's terminal interrupt and
    /// terminal stop signals). Any other held signal is passed on.
    pub suppress_on_continue: Vec<i32>,
    /// Longest single [`Session::wait`] while the program runs; requests (an interrupt)
    /// are served between slices.
    pub wait_slice: Duration,
    /// How long the program has to stop once the deadline of its run
    /// ([`Request::ResumeWithDeadline`]) passed and it was interrupted, before it is
    /// reported as still running ([`ControllerEvent::TimedOutRunning`]). It normally stops
    /// at once. Default [`DEFAULT_DEADLINE_STOP_TIMEOUT`].
    pub deadline_stop_timeout: Duration,
    /// Longest wait for captured output before an event that must follow it: until the
    /// streams reach end of file before [`ControllerEvent::Exited`], until they are
    /// settled before [`ControllerEvent::Stopped`] (`stdio.rs` has the rules).
    /// Unused without capture. Default [`OUTPUT_DRAIN_TIMEOUT`].
    pub output_drain_timeout: Duration,
    /// Approximate maximum total memory of unread [`ControllerEvent::Output`] events kept
    /// in the event queue, counting [`OUTPUT_EVENT_OVERHEAD`] per queued `Output` event
    /// plus its text bytes. When new output would exceed this bound, the oldest queued
    /// output is dropped and replaced with [`ControllerEvent::OutputDropped`]; non-output
    /// events ([`ControllerEvent::Stopped`], [`ControllerEvent::Exited`],
    /// [`ControllerEvent::Continued`], [`ControllerEvent::WaitFailed`],
    /// [`ControllerEvent::WaitStopped`]) and drop markers
    /// are never dropped. Default [`DEFAULT_MAX_QUEUED_OUTPUT_BYTES`].
    pub max_queued_output_bytes: usize,
    /// Optional callback invoked after an event is enqueued or when the controller's
    /// event stream closes, so an external event loop (such as an `mpsc` channel,
    /// `mio::Waker`, or UI loop) can wake without polling. Called outside the event
    /// queue's lock, so it may safely signal another thread or call
    /// [`Controller::drain_events`], but should stay fast and non-blocking because it
    /// runs on the worker or stdio reader thread. Can also be replaced or cleared after
    /// spawn with [`Controller::set_event_wake`]. It is not called for the stop at entry
    /// after [`Controller::start`](Requester::start), which publishes no event: the process is already
    /// stopped when `start` returns, so a loop resumes it first instead of waiting.
    pub event_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// What the worker does with a breakpoint edit sent while a step it started still
    /// runs. Default [`StepEditPolicy::Hold`].
    pub step_edits: StepEditPolicy,
    /// Depth and width limits for every request that renders values ([`Request::Locals`],
    /// [`Request::Globals`], [`Request::Evaluate`], and the value-tree requests that make
    /// nodes). [`Request::WithFormat`] overrides it for one request. Default
    /// [`FormatOptions::default`].
    pub format: FormatOptions,
    /// Which callees `step` runs over, set on the session when the controller spawns
    /// ([`Session::set_step_filter`]); [`Request::SetStepFilter`] changes it later.
    /// Default [`StepFilter::Std`].
    pub step_filter: StepFilter,
    /// Finds, for each image the program loads, the way from the source paths its build
    /// recorded to the files on this machine, set on the session when the controller spawns
    /// ([`Session::set_source_maps`]). With one, a stop whose source is still not found has a
    /// [`NoticeCode::SourceNotFound`](crate::NoticeCode::SourceNotFound). Default none: every
    /// path is as the build recorded it.
    pub source_maps: Option<Arc<SourceMapFinder>>,
}

/// What a [`Controller`] does with a breakpoint edit (set, delete, enable, disable, a
/// condition or log message, break-on-panic) sent while a step runs: a source step or
/// [`ResumeMode::StepInstruction`] whose stop has not been published and that no
/// [`Request::Interrupt`] has cut short. Under [`ResumeMode::Continue`] an edit is always
/// applied at once (the program is interrupted quietly and resumed).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum StepEditPolicy
{
    /// Keep the step running and apply the edit when it stops, before that stop is
    /// published. The edit's answer waits until then, so a caller that waits for it
    /// serves nothing else meanwhile; a step over a call that blocks may never stop.
    /// Requests that are not edits are still served while the edit is held.
    #[default]
    Hold,
    /// Refuse the edit at once with [`DebuggerError::EditDuringStep`], leaving the step
    /// and the breakpoints as they were. For a front end that serves one request at a
    /// time and must keep answering an interrupt or a disconnect while the step runs.
    Reject,
}

impl fmt::Debug for ControllerOptions
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.debug_struct("ControllerOptions")
            .field("suppress_on_continue", &self.suppress_on_continue)
            .field("wait_slice", &self.wait_slice)
            .field("deadline_stop_timeout", &self.deadline_stop_timeout)
            .field("output_drain_timeout", &self.output_drain_timeout)
            .field("max_queued_output_bytes", &self.max_queued_output_bytes)
            .field("event_wake", &self.event_wake.as_ref().map(|_| ".."))
            .field("step_edits", &self.step_edits)
            .field("format", &self.format)
            .field("step_filter", &self.step_filter)
            .field("source_maps", &self.source_maps.as_ref().map(|_| ".."))
            .finish()
    }
}

impl Default for ControllerOptions
{
    fn default() -> Self
    {
        Self {
            suppress_on_continue: Vec::new(),
            wait_slice: DEFAULT_WAIT_SLICE,
            deadline_stop_timeout: DEFAULT_DEADLINE_STOP_TIMEOUT,
            output_drain_timeout: stdio::OUTPUT_DRAIN_TIMEOUT,
            max_queued_output_bytes: DEFAULT_MAX_QUEUED_OUTPUT_BYTES,
            event_wake: None,
            step_edits: StepEditPolicy::Hold,
            format: FormatOptions::default(),
            step_filter: StepFilter::Std,
            source_maps: None,
        }
    }
}

impl ControllerOptions
{
    /// Options with every field at its default ([`Default::default`]).
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// Set [`suppress_on_continue`](Self::suppress_on_continue).
    #[must_use]
    pub fn suppress_on_continue(mut self, signals: impl Into<Vec<i32>>) -> Self
    {
        self.suppress_on_continue = signals.into();
        self
    }

    /// Set [`wait_slice`](Self::wait_slice).
    #[must_use]
    pub fn wait_slice(mut self, wait_slice: Duration) -> Self
    {
        self.wait_slice = wait_slice;
        self
    }

    /// Set [`deadline_stop_timeout`](Self::deadline_stop_timeout).
    #[must_use]
    pub fn deadline_stop_timeout(mut self, timeout: Duration) -> Self
    {
        self.deadline_stop_timeout = timeout;
        self
    }

    /// Set [`output_drain_timeout`](Self::output_drain_timeout).
    #[must_use]
    pub fn output_drain_timeout(mut self, timeout: Duration) -> Self
    {
        self.output_drain_timeout = timeout;
        self
    }

    /// Set [`max_queued_output_bytes`](Self::max_queued_output_bytes).
    #[must_use]
    pub fn max_queued_output_bytes(mut self, bytes: usize) -> Self
    {
        self.max_queued_output_bytes = bytes;
        self
    }

    /// Set [`event_wake`](Self::event_wake) to `wake`.
    #[must_use]
    pub fn event_wake(mut self, wake: impl Fn() + Send + Sync + 'static) -> Self
    {
        self.event_wake = Some(Arc::new(wake));
        self
    }

    /// Set or clear [`event_wake`](Self::event_wake) from an existing callback handle.
    #[must_use]
    pub fn event_wake_opt(mut self, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Self
    {
        self.event_wake = wake;
        self
    }

    /// Set [`step_edits`](Self::step_edits).
    #[must_use]
    pub fn step_edits(mut self, policy: StepEditPolicy) -> Self
    {
        self.step_edits = policy;
        self
    }

    /// Set [`format`](Self::format).
    #[must_use]
    pub fn format(mut self, format: FormatOptions) -> Self
    {
        self.format = format;
        self
    }

    /// Set [`step_filter`](Self::step_filter).
    #[must_use]
    pub fn step_filter(mut self, filter: StepFilter) -> Self
    {
        self.step_filter = filter;
        self
    }

    /// Set [`source_maps`](Self::source_maps) to `finder`.
    #[must_use]
    pub fn source_maps(mut self, finder: impl Fn(&std::path::Path) -> SourceMap + Send + Sync + 'static) -> Self
    {
        self.source_maps = Some(Arc::new(finder));
        self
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
    /// Run to the caller of the selected frame ([`Session::step_out`]).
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

/// One breakpoint to add in [`Request::EditConditionalBreakpoints`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BreakpointSpec
{
    /// Where to set the breakpoint.
    pub location: BreakpointLocation,
    /// When a hit stops the program; `None` stops on every hit.
    pub hit_condition: Option<HitCondition>,
    /// A value comparison a hit must satisfy; `None` for none.
    pub condition: Option<ValueCondition>,
    /// A logpoint's message; `None` for a breakpoint that stops.
    pub log_message: Option<LogMessage>,
    /// When `Some`, aggregate logpoint hits into one [`LogpointReport`] flushed at the
    /// next stop or exit instead of streaming one message per hit.
    pub log_collect: Option<LogCollect>,
    /// Whether its sites are hardware execution breakpoints
    /// ([`Session::set_hardware_breakpoint`]) instead of traps.
    pub hardware: bool,
}

impl BreakpointSpec
{
    /// A software breakpoint at `location` that stops on every hit.
    #[must_use]
    pub fn new(location: BreakpointLocation) -> Self
    {
        Self {
            location,
            hit_condition: None,
            condition: None,
            log_message: None,
            log_collect: None,
            hardware: false,
        }
    }
}

/// The answer to [`Request::EditBreakpoints`] and [`Request::EditConditionalBreakpoints`]:
/// one result per deletion and per addition, in request order. One failing part does not
/// stop the others. Each failure keeps the session's typed error.
#[derive(Debug)]
pub struct BreakpointEdits
{
    /// Per deletion: `None` when deleted, else why not.
    pub deleted: Vec<Option<DebuggerError>>,
    /// Per addition: the new breakpoint, or why it was not set.
    pub added: Vec<std::result::Result<LogicalBreakpoint, DebuggerError>>,
}

impl Clone for BreakpointEdits
{
    /// Errors are copied with [`DebuggerError::duplicate`].
    fn clone(&self) -> Self
    {
        Self {
            deleted: self
                .deleted
                .iter()
                .map(|error| error.as_ref().map(DebuggerError::duplicate))
                .collect(),
            added: self
                .added
                .iter()
                .map(|added| added.as_ref().cloned().map_err(DebuggerError::duplicate))
                .collect(),
        }
    }
}

/// A snapshot of the controller and its session, answered by [`Request::Status`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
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
    /// The process was launched and is at its initial stop, having never run. Always
    /// `false` for an attached process, which was already running when it stopped.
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

impl Status
{
    /// A snapshot with `state` and every other field empty or zero.
    #[must_use]
    pub const fn new(state: SessionState) -> Self
    {
        Self {
            state,
            pid: None,
            ownership: None,
            target: None,
            at_entry: false,
            running: false,
            last_stop: None,
            selected_thread: None,
            selected_frame: 0,
            stop_generation: 0,
        }
    }

    /// Set [`pid`](Self::pid).
    #[must_use]
    pub const fn pid(mut self, pid: Option<ProcessId>) -> Self
    {
        self.pid = pid;
        self
    }

    /// Set [`ownership`](Self::ownership).
    #[must_use]
    pub const fn ownership(mut self, ownership: Option<ProcessOwnership>) -> Self
    {
        self.ownership = ownership;
        self
    }

    /// Set [`target`](Self::target).
    #[must_use]
    pub fn target(mut self, target: Option<Target>) -> Self
    {
        self.target = target;
        self
    }

    /// Set [`at_entry`](Self::at_entry).
    #[must_use]
    pub const fn at_entry(mut self, at_entry: bool) -> Self
    {
        self.at_entry = at_entry;
        self
    }

    /// Set [`running`](Self::running).
    #[must_use]
    pub const fn running(mut self, running: bool) -> Self
    {
        self.running = running;
        self
    }

    /// Set [`last_stop`](Self::last_stop).
    #[must_use]
    pub fn last_stop(mut self, last_stop: Option<StopEvent>) -> Self
    {
        self.last_stop = last_stop;
        self
    }

    /// Set [`selected_thread`](Self::selected_thread).
    #[must_use]
    pub const fn selected_thread(mut self, selected_thread: Option<ThreadId>) -> Self
    {
        self.selected_thread = selected_thread;
        self
    }

    /// Set [`selected_frame`](Self::selected_frame).
    #[must_use]
    pub const fn selected_frame(mut self, selected_frame: usize) -> Self
    {
        self.selected_frame = selected_frame;
        self
    }

    /// Set [`stop_generation`](Self::stop_generation).
    #[must_use]
    pub const fn stop_generation(mut self, stop_generation: u64) -> Self
    {
        self.stop_generation = stop_generation;
        self
    }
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
pub struct SessionTask(pub(crate) Box<dyn FnOnce(&mut Session) + Send>);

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

// ---- Requests, responses and events ----
/// A request to the controller thread. Each is answered with one [`Response`] (or an
/// error) in the order sent.
#[derive(Debug)]
#[non_exhaustive]
pub enum Request
{
    /// Launch or attach. Answered with [`Response::Started`] once the process is stopped
    /// (a launch at entry, [`Status::at_entry`]); that stop publishes no
    /// [`ControllerEvent`].
    Start(Target),
    /// Launch the [`Target::Launch`] program again after it ended. Answered with
    /// [`Response::Started`] once the new process is stopped at entry; like
    /// [`Request::Start`], that stop publishes no [`ControllerEvent`].
    Relaunch,
    /// Let the stopped program run. Answered with [`Response::Resumed`] once it runs;
    /// its stop is published as an event.
    Resume(ResumeMode),
    /// [`Request::Resume`] for at most `timeout`: a program still running then is
    /// interrupted, and that stop is published as [`ControllerEvent::TimedOut`] instead of
    /// [`ControllerEvent::Stopped`]. Answered with [`Response::Resumed`] once it runs.
    ///
    /// The time is measured on a monotonic clock from when the request is served. It covers
    /// everything until the run's event: stepping over the breakpoints threads are at,
    /// breakpoint hits that do not stop (conditions, logpoints, ignore counts), signals
    /// passed on, library loads, recorded errors, and breakpoint edits made meanwhile.
    ///
    /// - A stop or exit that comes first, or wins against the interrupt, is published as
    ///   itself. The deadline then ends with the run and cannot stop a later one.
    /// - An `exec` is such a stop ([`StopEvent::Exec`]): it ends the run and its deadline. The
    ///   new program runs under a limit only when the next resume sets one, such as the time
    ///   that is left.
    /// - The program is interrupted once. When [`Request::Interrupt`] also asked for the
    ///   stop, before the deadline or after, it is published as
    ///   [`ControllerEvent::Stopped`].
    /// - A program that does not stop is published as [`ControllerEvent::TimedOutRunning`].
    /// - `timeout` zero interrupts the program as soon as it runs; it may run for a moment.
    ///   One too long for the clock ([`Duration::MAX`]) is no limit.
    ResumeWithDeadline
    {
        /// How to let the program run.
        mode: ResumeMode,
        /// How long it may run.
        timeout: Duration,
    },
    /// Continue the stopped program to `location` once: set a breakpoint there, let every
    /// thread run, and delete that breakpoint when this run stops or ends, wherever it
    /// stopped. Answered with [`Response::Resumed`] once it runs; its stop is published as
    /// an event, and [`Request::StopDetails`] still names the deleted breakpoint for a stop
    /// at it. Fails, leaving the program stopped and no breakpoint behind, when the location
    /// is in no loaded image (the error a breakpoint there would be kept pending for).
    RunTo(BreakpointLocation),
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
    /// Write bytes to the launched program's stdin, when the platform connected it to a
    /// terminal ([`CapturedInput`](crate::CapturedInput)). Never blocks: answered with
    /// [`Response::InputWritten`], the count the terminal took now, which is less than
    /// given (or zero) while its input queue is full.
    WriteInput(Vec<u8>),
    /// Add a breakpoint ([`Session::set_breakpoint`]). Answered with
    /// [`Response::Breakpoint`].
    SetBreakpoint(BreakpointLocation),
    /// Add a breakpoint with an optional hit condition
    /// ([`Session::set_breakpoint_with_condition`]). Answered with
    /// [`Response::Breakpoint`].
    SetBreakpointWithCondition
    {
        /// Where to set the breakpoint.
        location: BreakpointLocation,
        /// When a hit stops the program; `None` stops on every hit.
        hit_condition: Option<HitCondition>,
    },
    /// Set or clear a breakpoint's hit condition
    /// ([`Session::set_breakpoint_hit_condition`]). Answered with
    /// [`Response::Breakpoint`].
    SetBreakpointHitCondition
    {
        /// The logical breakpoint to update.
        id: LogicalBreakpointId,
        /// The new hit condition, or `None` to clear it.
        condition: Option<HitCondition>,
    },
    /// Add a breakpoint with any of its conditions in one edit, so no hit runs between
    /// adding it and conditioning it. Answered with [`Response::Breakpoint`].
    SetBreakpointWithConditions
    {
        /// Where to set the breakpoint.
        location: BreakpointLocation,
        /// When a hit stops the program; `None` stops on every hit.
        hit_condition: Option<HitCondition>,
        /// A value comparison a hit must satisfy; `None` for none.
        condition: Option<ValueCondition>,
        /// A logpoint's message; `None` for a breakpoint that stops.
        log_message: Option<LogMessage>,
    },
    /// Add the breakpoint a [`BreakpointSpec`] describes, software or hardware
    /// ([`Session::set_hardware_breakpoint`]), with its conditions, in one edit. Answered
    /// with [`Response::Breakpoint`].
    SetBreakpointFromSpec(BreakpointSpec),
    /// Set or clear a breakpoint's value condition
    /// ([`Session::set_breakpoint_condition`]). Answered with [`Response::Breakpoint`].
    SetBreakpointCondition
    {
        /// The logical breakpoint to update.
        id: LogicalBreakpointId,
        /// The new value condition, or `None` to clear it.
        condition: Option<ValueCondition>,
    },
    /// Make a breakpoint a logpoint, or with `None` a breakpoint that stops again
    /// ([`Session::set_breakpoint_log_message`]). Answered with [`Response::Breakpoint`].
    SetBreakpointLogMessage
    {
        /// The logical breakpoint to update.
        id: LogicalBreakpointId,
        /// The message to print at each hit, or `None`.
        message: Option<LogMessage>,
    },
    /// Enable or clear `collect` aggregation on a logpoint
    /// ([`Session::set_breakpoint_log_collect`]). Answered with [`Response::Breakpoint`].
    SetBreakpointLogCollect
    {
        /// The logical breakpoint to update.
        id: LogicalBreakpointId,
        /// The collect configuration, or `None` to stream each hit.
        collect: Option<LogCollect>,
    },
    /// Remove a breakpoint ([`Session::delete_breakpoint`]). Answered with
    /// [`Response::Done`].
    DeleteBreakpoint(LogicalBreakpointId),
    /// Re-arm a breakpoint ([`Session::enable_breakpoint`]). Answered with
    /// [`Response::Done`].
    EnableBreakpoint(LogicalBreakpointId),
    /// Stop trapping at a breakpoint ([`Session::disable_breakpoint`]). Answered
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
    /// Delete some breakpoints and add others with optional hit conditions, value
    /// conditions or log messages as one edit: while the program runs, under one
    /// interrupt and one resume. Answered with [`Response::BreakpointEdits`].
    EditConditionalBreakpoints
    {
        /// Breakpoints to delete, in order.
        delete: Vec<LogicalBreakpointId>,
        /// Breakpoints to add, in order.
        add: Vec<BreakpointSpec>,
    },
    /// Every breakpoint ([`Session::breakpoints`]). Answered with
    /// [`Response::Breakpoints`].
    Breakpoints,
    /// Where a breakpoint at a location would land, without setting one
    /// ([`Session::preview_location`]): its sites, or why it would be pending. Changes no
    /// breakpoint. Answered with [`Response::ResolvedLocation`].
    ResolveLocation(BreakpointLocation),
    /// Enable or disable stopping when the debuggee panics
    /// ([`Session::set_break_on_panic`]). Applied like a breakpoint edit while the
    /// program runs. Answered with [`Response::Done`].
    SetBreakOnPanic(bool),
    /// Whether stopping when the debuggee panics is enabled
    /// ([`Session::break_on_panic`]). Answered with [`Response::BreakOnPanic`].
    BreakOnPanic,
    /// Stop where the program passes an error up with `?`, record it, or do neither
    /// ([`Session::set_error_catch`]). Works in any state, like a breakpoint edit: without a
    /// process it is for the next one, and a running program is interrupted for it and runs on.
    /// Kept across launches. Answered with [`Response::Done`].
    SetErrorCatch(ErrorCatchMode),
    /// What [`Request::SetErrorCatch`] is set to, how much of the program it covers, and
    /// whether a recording is complete ([`Session::error_catch_status`]). Works in any state.
    /// Answered with [`Response::ErrorCatchStatus`].
    ErrorCatchStatus,
    /// The errors recorded in this run, or in the last one if it has ended, in the order they
    /// were first passed up, paged ([`Session::error_chains`]). Works in any state. They are
    /// kept until the mode changes to [`ErrorCatchMode::Record`] or a launch or an attach begins
    /// a new program. After an `exec` they are kept until the new program is resumed from
    /// [`StopEvent::Exec`]. Answered with [`Response::ErrorChains`].
    ErrorChains
    {
        /// First chain.
        start: usize,
        /// Most chains; `0` answers only the total. There are never more than
        /// [`MAX_ERROR_HITS`](ferros_core::MAX_ERROR_HITS).
        count: usize,
    },
    /// Whether the program's own code was compiled with optimization, in which case the
    /// compiler may have removed a `?` ([`Session::is_own_code_optimized`]). Requires a stopped
    /// process. Answered with [`Response::OwnCodeOptimized`].
    OwnCodeOptimized,
    /// Watch the value a path selects (from a local of the selected frame or, when none
    /// has its root's name, a static) with a hardware watchpoint
    /// ([`Session::set_watchpoint`]). Requires a stopped process. Answered with
    /// [`Response::Watchpoint`].
    SetWatchpoint
    {
        /// The value to watch.
        path: Path,
        /// Which accesses stop.
        access: WatchAccess,
    },
    /// Delete a watchpoint ([`Session::delete_watchpoint`]). Answered with
    /// [`Response::Done`].
    DeleteWatchpoint(WatchpointId),
    /// Every watchpoint ([`Session::watchpoints`]). Answered with [`Response::Watchpoints`].
    Watchpoints,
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
    /// Decode `count` instructions at `address` with their symbols and source lines
    /// ([`Session::disassemble`]); breakpoint traps show the original instruction.
    /// Answered with [`Response::Instructions`].
    Disassemble
    {
        /// First instruction.
        address: Address,
        /// Instructions to decode, at most [`MAX_DISASSEMBLY`](crate::MAX_DISASSEMBLY).
        count: usize,
    },
    /// Write bytes at an address ([`Session::write_memory`]). Answered with
    /// [`Response::Done`].
    WriteMemory
    {
        /// First byte.
        address: Address,
        /// Bytes to write.
        data: Vec<u8>,
    },
    /// Write the selected thread's registers ([`Session::write_registers`]). Answered
    /// with [`Response::Done`].
    WriteRegisters(Registers),
    /// Write `thread`'s registers ([`Session::write_registers_for`]). Answered with
    /// [`Response::Done`].
    WriteThreadRegisters
    {
        /// The thread.
        thread: ThreadId,
        /// The registers to write.
        registers: Registers,
    },
    /// The target's mapped memory regions ([`Session::memory_regions`]). Answered with
    /// [`Response::MemoryRegions`].
    MemoryRegions,
    /// Keep every other thread suspended for the whole of a source step, or not
    /// ([`Session::set_scheduler_locking`]). Answered with [`Response::Done`].
    SetSchedulerLocking(bool),
    /// Whether source steps keep every other thread suspended
    /// ([`Session::scheduler_locking`]). Answered with [`Response::SchedulerLocking`].
    SchedulerLocking,
    /// Choose which callees `step` runs over ([`Session::set_step_filter`]). Answered
    /// with [`Response::Done`].
    SetStepFilter(StepFilter),
    /// Which callees `step` runs over ([`Session::step_filter`]). Answered with
    /// [`Response::StepFilter`].
    StepFilter,
    /// Pass a signal on to the program without a stop, or stop for it
    /// ([`Session::set_signal_pass`]). Served while the program runs too. Answered with
    /// [`Response::Done`].
    SetSignalPass
    {
        /// The platform's number of the signal.
        signal: i32,
        /// Pass it on without a stop.
        pass: bool,
    },
    /// The signals passed on without a stop ([`Session::passed_signals`]). Answered with
    /// [`Response::PassedSignals`].
    PassedSignals,
    /// The symbols at an address ([`Session::symbolicate`]). Answered with
    /// [`Response::Symbolication`].
    Symbolicate(Address),
    /// The function and source line of an address ([`Session::source_position`]).
    /// Answered with [`Response::SourcePosition`].
    SourcePosition(Address),
    /// The loaded images ([`Session::images`]). Answered with [`Response::Images`].
    Images,
    /// The load addresses of the loaded images with source debug information
    /// ([`Session::images_with_debug_info`]). Answered with
    /// [`Response::ImagesWithDebugInfo`].
    ImagesWithDebugInfo,
    /// Source files with line information across the main executable and every loaded
    /// library with debug info, whose path contains `filter`, paged
    /// ([`Session::source_files`]). Works at the launch stop, before the program runs.
    /// Answered with [`Response::SourceFiles`].
    SourceFiles
    {
        /// Substring of the path, ignoring ASCII case; `None` or blank for every file.
        filter: Option<String>,
        /// First file, in path order.
        start: usize,
        /// Most files; `0` answers only the total.
        count: usize,
    },
    /// Functions with line information across the main executable and every loaded
    /// library with debug info, whose name contains `filter`, paged
    /// ([`Session::functions`]). Works at the launch stop, before the program runs.
    /// Answered with [`Response::Functions`].
    Functions
    {
        /// Substring of the name, ignoring ASCII case; `None` or blank for every function.
        filter: Option<String>,
        /// First function, in name order.
        start: usize,
        /// Most functions; `0` answers only the total.
        count: usize,
    },
    /// The selected frame's arguments and locals, rendered. Answered with
    /// [`Response::Values`].
    Locals,
    /// The main executable's statics, rendered, whose qualified name contains the filter
    /// ([`Session::statics`]). Answered with [`Response::Values`].
    Globals(Option<String>),
    /// Evaluate a path from a local of the selected frame or, when none has its root's
    /// name, a static. Answered with [`Response::Evaluation`].
    Evaluate(Path),
    /// The operands on a source line, the text of the line the selected frame is stopped
    /// on, each evaluated in that frame ([`Session::source_line_operands`]), named by its
    /// path. Answered with [`Response::Values`].
    SourceOperands(String),
    /// Observe the selected frame's locals as a delta against its cached baseline (or
    /// full locals with a [`DeltaFallback`](crate::DeltaFallback) reason) plus all active
    /// pinned expressions (ADR 0004). Answered with [`Response::Delta`].
    ObserveDelta
    {
        /// Optional expected base stop generation; a mismatch falls back to full output.
        base: Option<u64>,
        /// Force full output (`explicit_full`) while refreshing the cached baseline.
        full: bool,
        /// The current stop's source file path, if known.
        source_file: Option<String>,
    },
    /// Add a pinned expression (`pin <path>`) reported at every stop. Idempotent by
    /// canonical path. Answered with [`Response::Pin`].
    AddPin(Path),
    /// Remove a pinned expression by id. Answered with [`Response::Pin`] (the removed pin).
    RemovePin(PinId),
    /// Remove a pinned expression by path. Answered with [`Response::Pin`] (the removed pin).
    RemovePinByPath(String),
    /// List every active pinned expression, in id order. Answered with [`Response::Pins`].
    Pins,
    /// Evaluate every active pinned expression in the selected frame. Answered with
    /// [`Response::PinnedValues`].
    EvaluatePins,
    /// What the session knows about a stop: the breakpoint hit, the pc and its source
    /// position. Answered with [`Response::StopDetails`].
    StopDetails(StopEvent),
    /// The warnings about the process, as of its last start. Answered with
    /// [`Response::Notices`].
    ProcessNotices,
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
    /// The live tasks of the program's async runtime ([`Session::async_tasks`], cached
    /// for the stop). No supported runtime linked is an empty list with a diagnostic, not
    /// an error. Answered with [`Response::AsyncTasks`].
    AsyncTasks,
    /// The logical async call chain of the task with this id ([`Session::async_backtrace`],
    /// cached for the stop), innermost first. Answered with [`Response::AsyncFrames`].
    AsyncBacktrace(u64),
    /// The live locals, upvars and awaited future of an async frame from the current stop
    /// ([`Session::async_frame_variables`]), as value-tree nodes. Answered with
    /// [`Response::AsyncFrameVariables`].
    AsyncFrameVariables(AsyncFrame),
    /// Serve an inspection read ([`ReadRequest`]) and stamp its answer with the stop it
    /// was served in. Answered with [`Response::Stamped`].
    Stamped(ReadRequest),
    /// Serve `request` rendering values with `format` instead of
    /// [`ControllerOptions::format`]. Answered as `request` is. Only a request that
    /// renders values may be wrapped: [`Request::Locals`], [`Request::Globals`],
    /// [`Request::Evaluate`], [`Request::FrameNodes`], [`Request::StaticNodes`],
    /// [`Request::EvaluateNode`], [`Request::AsyncFrameVariables`], or a
    /// [`Request::Stamped`] of one of the last four; any other is refused with
    /// [`DebuggerError::InvalidArgument`].
    WithFormat
    {
        /// The limits for this request.
        format: FormatOptions,
        /// The request to serve.
        request: Box<Request>,
    },
    /// Run a task with the session ([`SessionTask`] lists what a task must not do).
    /// Answered with [`Response::Done`] after it ran. Only with the `test-util` feature.
    #[cfg(any(test, feature = "test-util"))]
    WithSession(SessionTask),
    /// Attach a notice to a message, as a check would. Answered with [`Response::Done`].
    /// Only with the `test-util` feature.
    #[cfg(any(test, feature = "test-util"))]
    AddNotice(NoticePlace, Notice),
}

/// An inspection read that can be stamped with the stop it was served in
/// ([`Request::Stamped`]).
#[derive(Debug)]
#[non_exhaustive]
pub enum ReadRequest
{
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
    /// The warnings that explain why a name is no variable of frame `index` of `thread`, for
    /// the error that says so. Answered with [`Response::Notices`].
    LookupNotices
    {
        /// The thread.
        thread: ThreadId,
        /// The frame, as [`Session::stack_trace_for`] numbers it.
        index: usize,
    },
    /// The warnings for the message that lists the variables of frame `index` of `thread`.
    /// A warning about the session ([`NoticeCode::UnverifiedCompiler`](super::NoticeCode))
    /// is in one answer only. Answered with [`Response::Notices`].
    FrameNotices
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
    /// Run `query` over the value its path selects from a local of the selected frame or,
    /// when none has its root's name, a static ([`Session::query`]), starting at source
    /// position `start`. Answered with [`Response::Query`].
    Query
    {
        /// The query, parsed.
        query: Box<Query>,
        /// The source position to start the walk at ([`QueryOptions::start`](ferros_core::values::QueryOptions::start)).
        start: u64,
    },
    /// The live tasks of the program's async runtime ([`Session::async_tasks`], cached
    /// for the stop). No supported runtime linked is an empty list with a diagnostic, not
    /// an error. Answered with [`Response::AsyncTasks`].
    AsyncTasks,
    /// The logical async call chain of the task with this id ([`Session::async_backtrace`],
    /// cached for the stop), innermost first. Answered with [`Response::AsyncFrames`].
    AsyncBacktrace(u64),
    /// The live locals, upvars and awaited future of an async frame from the current stop
    /// ([`Session::async_frame_variables`]), as value-tree nodes. Answered with
    /// [`Response::AsyncFrameVariables`].
    AsyncFrameVariables(AsyncFrame),
}

/// A read's answer and the stop it was served in.
///
/// `stop_generation` is [`Session::stop_generation`] sampled in the same worker turn as
/// the read, so it names the stop the answer describes even when the program stopped
/// between an earlier [`Requester::status`] and the read. A front end that keys its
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

/// A thread and the name the program gave it (`None` when unnamed), as
/// [`Requester::named_threads`] lists it.
pub type NamedThread = (ThreadId, Option<String>);

/// One thread as [`Requester::thread_infos`] lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ThreadInfo
{
    /// The thread.
    pub thread: ThreadId,
    /// The name the program gave it; `None` when unnamed or unreadable.
    pub name: Option<String>,
    /// Why it is stopped, when it stopped on its own in the current stop (see
    /// [`Response::Threads`]); `None` for a thread that is only suspended.
    pub stop_reason: Option<ThreadStopReason>,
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
    /// How many bytes of a [`Request::WriteInput`] the program's terminal took.
    InputWritten(usize),
    /// The breakpoint just added.
    Breakpoint(LogicalBreakpoint),
    /// Every breakpoint, in id order.
    Breakpoints(Vec<LogicalBreakpoint>),
    /// Where a [`Request::ResolveLocation`] would land.
    ResolvedLocation(ResolvedLocation),
    /// What each part of a [`Request::EditBreakpoints`] did.
    BreakpointEdits(BreakpointEdits),
    /// Whether stopping on panics is enabled.
    BreakOnPanic(bool),
    /// What is done with errors passed up with `?`, and the limits of that.
    ErrorCatchStatus(ErrorCatchStatus),
    /// How many errors were recorded as chains, and the page asked for.
    ErrorChains
    {
        /// Every chain.
        total: usize,
        /// The page asked for.
        chains: Vec<ErrorChain>,
    },
    /// Whether the program's own code is optimized; `None` when that cannot be told.
    OwnCodeOptimized(Option<bool>),
    /// The watchpoint just added.
    Watchpoint(Watchpoint),
    /// Every watchpoint, in id order.
    Watchpoints(Vec<Watchpoint>),
    /// The threads of the process.
    Threads
    {
        /// Every thread, in the backend's order.
        threads: Vec<ThreadId>,
        /// Each thread's name, by index into `threads`; `None` for an unnamed thread,
        /// one whose name could not be read, or a backend that cannot read names.
        names: Vec<Option<String>>,
        /// Why each thread is stopped, by index into `threads`
        /// ([`Session::thread_stop_reasons`]):
        /// with several threads stopped together, each one's own stop, including those
        /// still queued. `None` for a thread that is only suspended, or when the reasons
        /// could not be read.
        stop_reasons: Vec<Option<ThreadStopReason>>,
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
    /// Instructions a [`Request::Disassemble`] decoded, in address order.
    Instructions(Vec<DisassembledInstruction>),
    /// The target's mapped memory regions.
    MemoryRegions(Vec<MemoryRegion>),
    /// Whether source steps keep every other thread suspended.
    SchedulerLocking(bool),
    /// Which callees `step` runs over.
    StepFilter(StepFilter),
    /// The numbers of the signals passed on without a stop, in ascending order.
    PassedSignals(Vec<i32>),
    /// The symbols at an address, or `None` when no loaded image has any there.
    Symbolication(Option<Symbolication>),
    /// The function and source line of an address.
    SourcePosition(SourcePosition),
    /// The loaded images.
    Images(Vec<LoadedImage>),
    /// The load addresses of the loaded images with source debug information.
    ImagesWithDebugInfo(Vec<Address>),
    /// How many source files match a [`Request::SourceFiles`], and the page asked for.
    SourceFiles
    {
        /// Every matching file.
        total: usize,
        /// The page asked for.
        files: Vec<SourceFile>,
    },
    /// How many functions match a [`Request::Functions`], and the page asked for.
    Functions
    {
        /// Every matching function.
        total: usize,
        /// The page asked for.
        functions: Vec<FunctionSymbol>,
    },
    /// Rendered variables.
    Values(Vec<RenderedValue>),
    /// Delta observation (or full-locals fallback) and evaluated pins.
    Delta(Box<DeltaObservation>),
    /// One pinned expression (added or removed).
    Pin(Pin),
    /// Every active pinned expression, in id order.
    Pins(Vec<Pin>),
    /// Evaluated pinned expressions at the current stop.
    PinnedValues(Vec<PinnedValue>),
    /// The result of evaluating a path.
    Evaluation(Evaluation),
    /// What the session knows about a stop.
    StopDetails(StopDetails),
    /// Warnings about the process or a frame's variables; empty when there is nothing to say.
    Notices(Vec<Notice>),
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
    /// The result of a [`ReadRequest::Query`].
    Query(Box<QueryOutput>),
    /// The tasks of the program's async runtime.
    AsyncTasks(AsyncTasks),
    /// A task's logical async call chain, innermost first.
    AsyncFrames(Vec<AsyncFrame>),
    /// An async frame's variables.
    AsyncFrameVariables(AsyncFrameVariables),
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
        /// The thread a step resumed; `None` when every thread resumed
        /// ([`ResumeMode::Continue`]). A source step lets its peers run while it runs
        /// over a call (see [`Session::step_over`]).
        thread: Option<ThreadId>,
    },
    /// The program stopped (breakpoint, step, signal, fault, interrupt).
    Stopped(StopEvent),
    /// The program ended ([`StopEvent::is_terminal`]), on its own or by a kill.
    Exited(StopEvent),
    /// The program stopped because the deadline of its run passed
    /// ([`Request::ResumeWithDeadline`]), in place of [`Stopped`](Self::Stopped): the
    /// interrupt the controller sent stopped it, and nobody else asked for one. The event is a
    /// [`StopEvent::Interrupted`]. The program is stopped as after any other stop.
    ///
    /// What threads ran into at that same moment is queued, and published by the next
    /// resumes, one stop each. Until then [`Request::Threads`] names it, except for the thread
    /// this event names: that one has [`StopEvent::Interrupted`] as its reason, also when a
    /// stop of its own is queued, which may be the first to be published.
    TimedOut(StopEvent),
    /// The deadline of the program's run passed, and it still runs: interrupting it failed
    /// with this error, or it did not stop within
    /// [`ControllerOptions::deadline_stop_timeout`]. Published once. The run is not over: a
    /// stop or exit that still comes is published as usual.
    ///
    /// Only [`Request::Kill`] is certain to end it. When the interrupt was sent and its stop
    /// did not come, a [`Request::Interrupt`] is answered with [`Response::Done`] but sends
    /// no second one: it waits for the same stop, which may never come.
    TimedOutRunning(DebuggerError),
    /// Waiting for the running program failed repeatedly and the program can no longer
    /// be followed. The session is still running; `kill` and shutting down still work.
    WaitFailed(DebuggerError),
    /// Waiting for the running program failed after an internal stop, leaving the
    /// session stopped ([`SessionState::Stopped`]). The program is not lost; inspection
    /// and `continue` still work.
    WaitStopped(DebuggerError),
    /// A logpoint was hit and printed its message; the program did not stop. Published
    /// in hit order, before the stop or exit that follows the hits.
    Log(LogpointMessage),
    /// An aggregated summary of a `collect` logpoint, flushed at the next stop or exit.
    /// Published in breakpoint id order, before the stop or exit that triggered the flush.
    LogReport(LogpointReport),
    /// A pending logical breakpoint resolved (for example when a shared library loaded), or
    /// the process replaced its program and the breakpoint was looked up again there.
    /// Published in id order, before any stop or exit that follows.
    BreakpointChanged(Box<LogicalBreakpoint>),
    /// The launched program wrote to a captured stream ([`Controller::spawn_capturing`]).
    /// Published in the order read, before the [`Exited`](Self::Exited) of its process
    /// unless dropped by the queue bound (see `stdio.rs`).
    Output(Output),
    /// Queued [`Output`](Self::Output) was dropped at this position in the event stream
    /// because the queue reached [`ControllerOptions::max_queued_output_bytes`].
    OutputDropped
    {
        /// Number of output text bytes dropped at this point.
        bytes: u64,
    },
}

/// How a run with a deadline ended
/// ([`Controller::run_until_stop_or_deadline`](crate::Controller::run_until_stop_or_deadline)).
#[derive(Debug)]
#[must_use]
#[non_exhaustive]
pub enum RunOutcome
{
    /// The program stopped before the deadline, or something other than the deadline's
    /// interrupt stopped it ([`ControllerEvent::Stopped`]): a breakpoint, a signal, a crash,
    /// or an interrupt a caller asked for.
    Stopped(StopEvent),
    /// The program ended, on its own or by a kill ([`ControllerEvent::Exited`]).
    Exited(StopEvent),
    /// The deadline passed and the controller stopped the program
    /// ([`ControllerEvent::TimedOut`]). It can be inspected and resumed.
    TimedOut(StopEvent),
    /// The deadline passed and the program could not be stopped
    /// ([`ControllerEvent::TimedOutRunning`]). It still runs.
    TimedOutRunning(DebuggerError),
}

impl RunOutcome
{
    /// Whether the deadline passed, with the program stopped for it or not.
    #[must_use]
    pub const fn timed_out(&self) -> bool
    {
        matches!(self, Self::TimedOut(_) | Self::TimedOutRunning(_))
    }

    /// The stop or exit that ended the run; `None` while the program still runs.
    #[must_use]
    pub const fn stop(&self) -> Option<&StopEvent>
    {
        match self {
            Self::Stopped(event) | Self::Exited(event) | Self::TimedOut(event) => Some(event),
            Self::TimedOutRunning(_) => None,
        }
    }
}
