//! Every response and event payload besides the core objects ([`Stop`], [`Breakpoint`],
//! [`Frame`], [`Variable`], [`ErrorObject`](crate::ErrorObject)).
//!
//! Each payload is the `data` of a `response` (named by its `type`) or of an `event`
//! (named by its `event`). Constructors take the `ferros-core` and controller types the
//! front ends already hold.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Process lifecycle and events ----`: `Started`, `Continued`, `ExitReason`, `Exited`,
//!   `OutputStream`, `Output`, `Log`, `LogRun`, `LogSeries`, `LogSample`, `LogReport`,
//!   `OutputDropped`, `BreakpointEventReason`, `BreakpointEvent`, `State`, `Status`,
//!   `Ownership`, `QuitAction`, `Quit`.
//! - `---- Breakpoints and execution settings ----`: `BreakpointDeleted`, `BreakpointToggled`,
//!   `BreakpointsList`, `ErrorCatch`, `Catch`, `ErrorRecording`, `RecordedErrorChain`, `ErrorChains`, `StepFilterLevel`, `StepFilter`,
//!   `SignalAction`, `SignalRule`, `Signals`.
//! - `---- Target state ----`: `RegisterValue`, `RegisterSet`, `Memory`, `ThreadEntry`,
//!   `ThreadStop`, `ThreadsList`, `ThreadSelected`, `Backtrace`, `FrameSelected`, `ImageRole`,
//!   `BuildIdInfo`, `Image`, `ImagesList`, `HelpEntry`, `Help`.
//! - `---- Values ----`: `Locals`, `Print`, `StaticEntry`, `Globals`, `ValueChildrenPage`,
//!   `QueryResult`, `QueryAnswer`, `QueryBudgetExceeded`, `QueryVariantCount`.
//! - `---- Delta stops and pins ----`: `Pin`, `PinDeleted`, `PinsList`, `PinnedValue`,
//!   `DeltaFallback`, `DeltaChange`, `StopDelta`.

use ferros_controller as controller;
use ferros_controller::{Released, RenderedValue};
use ferros_core::backend::LoadedImage;
use ferros_core::{
    Architecture, BuildIdentity, DebuggerError, ErrorCatchMode, ErrorCatchStatus, ErrorChain, LogicalBreakpointId,
    ProcessId, ProcessOwnership, Registers, SessionState, StopEvent, ThreadId,
};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::agent::AgentViewOptions;
use crate::breakpoint::Breakpoint;
use crate::failure_report::ErrorPropagation;
use crate::frame::{Frame, FrameOrigin};
use crate::hex::HexAddress;
use crate::notice::Notice;
use crate::open;
use crate::stop::{SignalNames, Stop};
use crate::variable::Variable;

// ---- Process lifecycle and events ----

/// A process the session started or attached to (`launched` / `attached`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started
{
    /// The process id.
    pub pid: u32,
    /// Breakpoints carried over and not yet resolved in the new process.
    pub pending_breakpoints: Vec<Breakpoint>,
    /// Warnings about the process; empty when there is nothing to say (added after v1
    /// shipped; readers of v1 ignore it).
    #[serde(default, with = "crate::notice", skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
}

impl Started
{
    /// The process `pid` and the breakpoints still pending in it.
    #[must_use]
    pub fn new(pid: ProcessId, pending_breakpoints: &[ferros_core::LogicalBreakpoint]) -> Self
    {
        Self {
            pid: pid.raw(),
            pending_breakpoints: pending_breakpoints.iter().map(Breakpoint::from).collect(),
            notices: Vec::new(),
        }
    }

    /// Set the warnings about the process.
    #[must_use]
    pub fn with_notices(mut self, notices: Vec<Notice>) -> Self
    {
        self.notices = notices;
        self
    }
}

/// The target resumed (`continued` event).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Continued
{
    /// Every thread resumed.
    pub all_threads: bool,
    /// The one thread resumed, when not all were.
    pub thread_id: Option<u64>,
}

impl Continued
{
    /// Every thread resumed.
    #[must_use]
    pub fn all() -> Self
    {
        Self {
            all_threads: true,
            thread_id: None,
        }
    }

    /// Only `thread` resumed.
    #[must_use]
    pub fn thread(thread: ThreadId) -> Self
    {
        Self {
            all_threads: false,
            thread_id: Some(thread.raw()),
        }
    }
}

/// How a process ended (`reason` of `exited`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExitReason
{
    /// It exited with a status.
    Exited,
    /// It was killed by a signal.
    Killed,
}

/// The process ended (`exited` event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exited
{
    /// How it ended.
    pub reason: ExitReason,
    /// Its exit status, for `exited`.
    pub exit_code: Option<i32>,
    /// The killing signal, for `killed`.
    pub signal: Option<i32>,
    /// For `killed`: why, when ferros knows more than the signal (added after v1 shipped;
    /// readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The name of `signal` on the debugged machine (`SIGKILL`); absent when unknown (added
    /// after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_name: Option<String>,
}

impl Exited
{
    /// Name `signal` with `names`.
    #[must_use]
    pub fn with_signal_name(mut self, names: SignalNames) -> Self
    {
        self.signal_name = self.signal.and_then(names).map(str::to_owned);
        self
    }

    /// The exit `event` describes, or `None` when it is not terminal.
    #[must_use]
    pub fn from_stop(event: &StopEvent) -> Option<Self>
    {
        match event {
            StopEvent::Exited { code } => Some(Self {
                reason: ExitReason::Exited,
                exit_code: Some(*code),
                signal: None,
                detail: None,
                signal_name: None,
            }),
            StopEvent::Killed { signal, detail } => Some(Self {
                reason: ExitReason::Killed,
                exit_code: None,
                signal: Some(*signal),
                detail: detail.clone(),
                signal_name: None,
            }),
            _ => None,
        }
    }
}

/// Which program stream produced output (`stream`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputStream
{
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<controller::OutputStream> for OutputStream
{
    fn from(stream: controller::OutputStream) -> Self
    {
        match stream {
            controller::OutputStream::Stdout => Self::Stdout,
            controller::OutputStream::Stderr => Self::Stderr,
        }
    }
}

/// Text the program wrote to a captured stream (`output` event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output
{
    /// The stream.
    pub stream: OutputStream,
    /// The chunk, decoded as lossy UTF-8.
    pub text: String,
}

impl From<&controller::Output> for Output
{
    fn from(output: &controller::Output) -> Self
    {
        Self {
            stream: OutputStream::from(output.stream),
            text: output.text.clone(),
        }
    }
}

/// A logpoint's message for one hit (`log` event); the program did not stop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Log
{
    /// The logpoint's breakpoint id.
    pub breakpoint_id: u64,
    /// The thread that hit it.
    pub thread_id: u64,
    /// The rendered message.
    pub text: String,
    /// Messages dropped just before this one because the queue was full.
    pub dropped_before: u64,
}

impl From<&ferros_core::LogpointMessage> for Log
{
    fn from(message: &ferros_core::LogpointMessage) -> Self
    {
        Self {
            breakpoint_id: message.id.raw(),
            thread_id: message.thread.raw(),
            text: message.text.clone(),
            dropped_before: message.dropped_before,
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref, reason = "serde skip_serializing_if requires &T")]
const fn is_zero_u64(value: &u64) -> bool
{
    *value == 0
}

/// One run of consecutive identical values in a collected logpoint series.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogRun
{
    /// The rendered value.
    pub value: String,
    /// Consecutive hits with this value.
    pub count: u64,
}

impl From<&ferros_core::LogRun> for LogRun
{
    fn from(run: &ferros_core::LogRun) -> Self
    {
        Self {
            value: run.value.clone(),
            count: run.count,
        }
    }
}

/// Aggregated values for one `{path}` hole in a collected logpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogSeries
{
    /// The path expression as written.
    pub path: String,
    /// The value on the first hit.
    pub first: String,
    /// The value on the most recent hit.
    pub last: String,
    /// Distinct values observed, capped at 32 (`distinct_capped` is `true` when more were seen).
    pub distinct: usize,
    /// `true` when more than 32 distinct values were observed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub distinct_capped: bool,
    /// Run-length encoded values when the run list stayed within the cap (32 runs);
    /// omitted when the series changed too often to list compactly.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<LogRun>,
}

impl From<&ferros_core::LogSeries> for LogSeries
{
    fn from(series: &ferros_core::LogSeries) -> Self
    {
        Self {
            path: series.path.clone(),
            first: series.first.clone(),
            last: series.last.clone(),
            distinct: series.distinct,
            distinct_capped: series.distinct_capped,
            runs: series.runs.iter().map(LogRun::from).collect(),
        }
    }
}

/// One hit recorded by a collected logpoint's `where` filter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogSample
{
    /// 1-based hit index within this report.
    pub hit: u64,
    /// The thread that hit it.
    pub thread_id: u64,
    /// The rendered log message at this hit.
    pub text: String,
}

impl From<&ferros_core::LogSample> for LogSample
{
    fn from(sample: &ferros_core::LogSample) -> Self
    {
        Self {
            hit: sample.hit,
            thread_id: sample.thread.raw(),
            text: sample.text.clone(),
        }
    }
}

/// Aggregated summary of a `collect` logpoint, emitted at the next stop or exit
/// (`log_report` event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogReport
{
    /// The logpoint's breakpoint id.
    pub breakpoint_id: u64,
    /// Total hits aggregated since the previous stop (or launch).
    pub hits: u64,
    /// Per-`{path}` aggregated series, in template order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub series: Vec<LogSeries>,
    /// Hits matching the optional `where` condition (capped at 32).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub samples: Vec<LogSample>,
    /// Matching `where` hits omitted because the sample list reached its cap.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub samples_dropped: u64,
}

impl From<&ferros_core::LogpointReport> for LogReport
{
    fn from(report: &ferros_core::LogpointReport) -> Self
    {
        Self {
            breakpoint_id: report.id.raw(),
            hits: report.hits,
            series: report.series.iter().map(LogSeries::from).collect(),
            samples: report.samples.iter().map(LogSample::from).collect(),
            samples_dropped: report.samples_dropped,
        }
    }
}

/// Program output dropped to keep the controller queue within its memory bound
/// (`output_dropped` event).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputDropped
{
    /// Number of UTF-8 text bytes dropped at this point in the stream.
    pub bytes: u64,
}

/// Why a `breakpoint` event was sent (`reason`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BreakpointEventReason
{
    /// A breakpoint was added.
    New,
    /// A breakpoint's sites, pending state or enabled state changed.
    Changed,
    /// A breakpoint was removed.
    Removed,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

/// A breakpoint changed outside a request's own response (`breakpoint` event).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakpointEvent
{
    /// What happened to it.
    pub reason: BreakpointEventReason,
    /// The breakpoint, as it is now (as it was, for `removed`).
    pub breakpoint: Breakpoint,
}

/// The session's state (`state` of `status`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State
{
    /// No process yet, or the last one was detached.
    NotStarted,
    /// Every thread is stopped.
    Stopped,
    /// The process runs.
    Running,
    /// The process ended.
    Exited,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<SessionState> for State
{
    fn from(state: SessionState) -> Self
    {
        match state {
            SessionState::NotStarted => Self::NotStarted,
            SessionState::Stopped => Self::Stopped,
            SessionState::Running => Self::Running,
            SessionState::Exited => Self::Exited,
        }
    }
}

/// A snapshot of the session (`status`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status
{
    /// The session's state.
    pub state: State,
    /// The process, if any.
    pub pid: Option<u32>,
    /// Whether the process was launched or attached; `null` before the first start.
    #[serde(default)]
    pub ownership: Option<Ownership>,
    /// The selected thread.
    pub selected_thread: Option<u64>,
    /// The process was launched and is at its initial stop, having never run. Always
    /// `false` for an attached process.
    pub at_entry: bool,
    /// The last stop, if any.
    pub last_stop: Option<Stop>,
}

impl From<&controller::Status> for Status
{
    fn from(status: &controller::Status) -> Self
    {
        // A resume whose stop is not published yet reads as running, whatever the
        // session's own state says.
        let state = if status.running {
            State::Running
        } else {
            State::from(status.state)
        };
        Self {
            state,
            pid: status.pid.map(ProcessId::raw),
            ownership: status.ownership.map(Ownership::from),
            selected_thread: status.selected_thread.map(ThreadId::raw),
            at_entry: status.at_entry,
            last_stop: status.last_stop.as_ref().map(|event| {
                let stop = Stop::from(event);
                if status.stop_generation > 0 {
                    stop.with_stop(status.stop_generation)
                } else {
                    stop
                }
            }),
        }
    }
}

/// How the session got its process (`ownership` of `status`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ownership
{
    /// Started by `launch` (or `run` after an exit).
    Launched,
    /// Taken over by `attach` while it ran.
    Attached,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ProcessOwnership> for Ownership
{
    fn from(ownership: ProcessOwnership) -> Self
    {
        match ownership {
            ProcessOwnership::Launched => Self::Launched,
            ProcessOwnership::Attached => Self::Attached,
        }
    }
}

/// What ending the session did to the process (`action` of `quit`, also the answer to
/// `detach`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuitAction
{
    /// The launched process was killed.
    Killed,
    /// The process (attached, or launched and released by `detach`) was detached and
    /// keeps running.
    Detached,
    /// The process was detached and left job-control stopped (`detach --suspended`); it
    /// runs again on `SIGCONT`.
    DetachedSuspended,
    /// There was no process to release.
    None,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

/// The session ended (`quit` or `detach`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Quit
{
    /// What happened to the process.
    pub action: QuitAction,
    /// The process, if there was one.
    pub pid: Option<u32>,
}

impl From<Option<Released>> for Quit
{
    fn from(released: Option<Released>) -> Self
    {
        match released {
            Some(Released::Killed(pid)) => Self {
                action: QuitAction::Killed,
                pid: Some(pid.raw()),
            },
            Some(Released::Detached(pid)) => Self {
                action: QuitAction::Detached,
                pid: Some(pid.raw()),
            },
            None => Self {
                action: QuitAction::None,
                pid: None,
            },
        }
    }
}

// ---- Breakpoints and execution settings ----

/// A breakpoint was removed (`breakpoint_deleted`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakpointDeleted
{
    /// Its id.
    pub id: u64,
}

impl From<LogicalBreakpointId> for BreakpointDeleted
{
    fn from(id: LogicalBreakpointId) -> Self
    {
        Self { id: id.raw() }
    }
}

/// A breakpoint was enabled or disabled (`breakpoint_toggled`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakpointToggled
{
    /// Its id.
    pub id: u64,
    /// Whether it is enabled now.
    pub enabled: bool,
}

/// Every breakpoint, in id order (`breakpoints_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakpointsList
{
    /// The breakpoints.
    pub breakpoints: Vec<Breakpoint>,
}

/// What the session does where the program passes an error up with `?` (`err` of `catch`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCatch
{
    /// Nothing. The default.
    Off,
    /// Stop there (`error_propagated`).
    On,
    /// Record it for `catch err chains`, and run on.
    Record,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ErrorCatchMode> for ErrorCatch
{
    fn from(mode: ErrorCatchMode) -> Self
    {
        match mode {
            ErrorCatchMode::Off => Self::Off,
            ErrorCatchMode::Stop => Self::On,
            ErrorCatchMode::Record => Self::Record,
            // The engine's list is open.
            other => Self::Unrecognized(format!("{other:?}").to_lowercase()),
        }
    }
}

/// Catchpoint settings (`catch`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Catch
{
    /// Whether stopping on Rust panics is enabled.
    pub panic: bool,
    /// What is done with an error passed up with `?`; absent from a ferros that does not say
    /// (added after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub err: Option<ErrorCatch>,
    /// How many recorded error chains this `catch err record` discarded, because it began a new
    /// recording; absent for none (added after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub discarded_chains: Option<usize>,
    /// What `err` does not see in this program; empty when there is nothing to say (added after
    /// v1 shipped; readers of v1 ignore it).
    #[serde(default, with = "crate::notice", skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
}

/// What became of the recording that `catch err chains` reads (`recording`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorRecording
{
    /// `catch err record` was not used in this run of the program.
    Never,
    /// It is on, and the program has not run since. Each launch starts a new recording.
    NotRun,
    /// It is on. If the program has ended, it was on to the end.
    On,
    /// Errors were passed up too often, or one could not be read: later ones are not in it.
    Ended,
    /// It was turned off. Later errors are not in it.
    Off,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<&ErrorCatchStatus> for ErrorRecording
{
    fn from(status: &ErrorCatchStatus) -> Self
    {
        use ferros_core::ErrorRecording as Engine;

        match status.recording {
            Engine::Never => Self::Never,
            _ if status.truncated => Self::Ended,
            _ if status.mode != ErrorCatchMode::Record => Self::Off,
            Engine::NotRun => Self::NotRun,
            _ => Self::On,
        }
    }
}

/// One recorded error on its way up (`chains[]` of `error_chains`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct RecordedErrorChain
{
    /// Which one it is, counted from 1 in the order they started.
    pub number: usize,
    /// The thread it was passed up on.
    pub thread_id: u64,
    /// Its way, as `error_chain` of a [`FailureReport`](crate::FailureReport): outwards from the first
    /// `?` that is proven to have passed on the same error. That need not be where the error is from.
    pub error_chain: Vec<ErrorPropagation>,
    /// How many variables of the function the chain started in are not in `locals`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted_locals: Option<usize>,
}

/// The errors recorded with `catch err record` (`error_chains` of `catch err chains`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ErrorChains
{
    /// What became of the recording.
    pub recording: ErrorRecording,
    /// How many chains there are. `chains` has the last of them.
    pub total: usize,
    /// The chains that started last, the newest one at the end.
    pub chains: Vec<RecordedErrorChain>,
    /// When there is none: why. It never means that the program had no error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_reason: Option<String>,
    /// What may be missing; empty when there is nothing to say.
    #[serde(default, with = "crate::notice", skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
}

impl ErrorChains
{
    /// The last `count` of `chains`, which are all of a recording with `status`.
    #[must_use]
    pub fn new(status: &ErrorCatchStatus, chains: &[ErrorChain], count: usize, options: &AgentViewOptions) -> Self
    {
        let recording = ErrorRecording::from(status);
        let first = chains.len().saturating_sub(count);
        let shown = chains.iter().enumerate().skip(first).map(|(index, chain)| {
            let (error_chain, omitted_locals) = ErrorPropagation::from_chain(chain, options);
            RecordedErrorChain {
                number: index + 1,
                thread_id: chain.thread.raw(),
                error_chain,
                omitted_locals: (omitted_locals > 0).then_some(omitted_locals),
            }
        });
        Self {
            total: chains.len(),
            chains: shown.collect(),
            empty_reason: chains.is_empty().then(|| recording.why_empty(status).to_owned()),
            recording,
            notices: Notice::for_error_chains(status),
        }
    }
}

impl ErrorRecording
{
    /// Why a recording like this has nothing.
    fn why_empty(&self, status: &ErrorCatchStatus) -> &'static str
    {
        let ran = status.recording == ferros_core::ErrorRecording::Ran;
        match self {
            Self::Never => "nothing was recorded in this run: `catch err record` starts recording",
            Self::NotRun => "the program has not run since the recording began; each launch begins a new one",
            Self::Ended => "the recording ended before it had an error of the program's own code",
            Self::Off if ran => "nothing was recorded before recording was turned off",
            Self::Off => "recording was turned off before the program ran",
            _ => {
                "no error passed up with `?` was recorded. One that was returned without `?`, as with `return Err(..)`, is \
                 not seen"
            }
        }
    }
}

/// Which callees `step` runs over instead of entering (`step_filter` of `step-filter`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepFilterLevel
{
    /// Enter every callee with line information.
    Off,
    /// Run over the Rust standard library (`std`, `core`, `alloc`). The default.
    Std,
    /// Run over the standard library and dependencies.
    Deps,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ferros_core::StepFilter> for StepFilterLevel
{
    fn from(filter: ferros_core::StepFilter) -> Self
    {
        match filter {
            ferros_core::StepFilter::Off => Self::Off,
            ferros_core::StepFilter::Std => Self::Std,
            ferros_core::StepFilter::Deps => Self::Deps,
        }
    }
}

/// Fails with [`DebuggerError::InvalidArgument`] for a level this build does not know.
impl TryFrom<&StepFilterLevel> for ferros_core::StepFilter
{
    type Error = DebuggerError;

    fn try_from(level: &StepFilterLevel) -> Result<Self, DebuggerError>
    {
        Ok(match level {
            StepFilterLevel::Off => Self::Off,
            StepFilterLevel::Std => Self::Std,
            StepFilterLevel::Deps => Self::Deps,
            StepFilterLevel::Unrecognized(level) => {
                return Err(DebuggerError::InvalidArgument(format!("unknown step filter `{level}`")));
            }
        })
    }
}

/// What a signal the program gets does (`action` of `handle`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignalAction
{
    /// Stop the program; the next continue passes the signal on.
    Stop,
    /// Pass the signal on without a stop.
    Pass,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

/// One signal and what it does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignalRule
{
    /// The signal's number on the target.
    pub signal: i32,
    /// Its name (`SIGCHLD`), or `null` when the platform's table has none.
    pub name: Option<String>,
    /// What it does.
    pub action: SignalAction,
}

/// What signals do (`handle`): the signal the command named or, without one, every signal
/// passed on without a stop (any other signal stops the program).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Signals
{
    /// The signals, in ascending order.
    pub signals: Vec<SignalRule>,
}

/// The step filter (`step-filter`): its level after the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StepFilter
{
    /// Which callees `step` runs over.
    pub step_filter: StepFilterLevel,
}

impl From<&[ferros_core::LogicalBreakpoint]> for BreakpointsList
{
    fn from(breakpoints: &[ferros_core::LogicalBreakpoint]) -> Self
    {
        Self {
            breakpoints: breakpoints.iter().map(Breakpoint::from).collect(),
        }
    }
}

// ---- Target state ----

/// One named register value (`general[]` of `registers`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterValue
{
    /// Register name (`x0`, `r3`, ...).
    pub name: String,
    /// Its value.
    pub value: HexAddress,
}

/// A thread's registers (`registers`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterSet
{
    /// The thread.
    pub thread_id: u64,
    /// The architecture (`arm64`, `x86_64`, or another name).
    pub architecture: String,
    /// Program counter.
    pub pc: HexAddress,
    /// Stack pointer.
    pub sp: HexAddress,
    /// Frame pointer.
    pub fp: HexAddress,
    /// Link register, on arm64.
    pub lr: Option<HexAddress>,
    /// The status register's name: `cpsr` on arm64, `flags` otherwise.
    pub status_name: String,
    /// The status register.
    pub status: HexAddress,
    /// The general registers: `x0`..`x28` on arm64, `r0`.. otherwise.
    pub general: Vec<RegisterValue>,
}

impl RegisterSet
{
    /// The registers of `thread`, named the way the REPL's `registers` command names them.
    #[must_use]
    pub fn new(thread: ThreadId, registers: &Registers) -> Self
    {
        let named = |prefix: &str, values: &[u64]| {
            values
                .iter()
                .enumerate()
                .map(|(index, value)| RegisterValue {
                    name: format!("{prefix}{index}"),
                    value: HexAddress(*value),
                })
                .collect()
        };
        let architecture = registers.architecture();
        let (lr, status_name, general) = if architecture == Architecture::Arm64 {
            let general = &registers.general[..registers.general.len().min(29)];
            (
                registers.general.get(30).copied().map(HexAddress),
                "cpsr",
                named("x", general),
            )
        } else {
            (None, "flags", named("r", &registers.general))
        };
        Self {
            thread_id: thread.raw(),
            architecture: architecture.to_string(),
            pc: HexAddress::from(registers.pc),
            sp: HexAddress::from(registers.sp),
            fp: HexAddress::from(registers.fp),
            lr,
            status_name: status_name.to_owned(),
            status: HexAddress(registers.status),
            general,
        }
    }
}

/// Bytes read from the target (`memory`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Memory
{
    /// The first byte's address.
    pub address: HexAddress,
    /// The number of bytes.
    pub length: usize,
    /// The bytes as a lowercase hex string, two digits each.
    pub hex: String,
}

impl Memory
{
    /// `bytes` read at `address`.
    #[must_use]
    pub fn new(address: ferros_core::Address, bytes: &[u8]) -> Self
    {
        use std::fmt::Write as _;
        let mut hex = String::with_capacity(bytes.len() * 2);
        for byte in bytes {
            let _ = write!(hex, "{byte:02x}");
        }
        Self {
            address: HexAddress::from(address),
            length: bytes.len(),
            hex,
        }
    }
}

/// One thread of the process (`threads[]` of `threads_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadEntry
{
    /// 0-based index in the backend's order (what `thread <index>` selects).
    pub index: usize,
    /// The thread id.
    pub thread_id: u64,
    /// Whether it is selected.
    pub selected: bool,
    /// The name the program gave the thread; absent for an unnamed thread.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Why the thread is stopped, when it stopped on its own in the current stop;
    /// absent for a thread that is only suspended. With several threads stopped
    /// together, each carries its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<ThreadStop>,
}

/// Why one thread is stopped (`stop_reason` of a `threads[]` entry).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadStop
{
    /// The kind of stop.
    pub reason: crate::stop::StopReason,
    /// The pc of a breakpoint, panic or `error_propagated` stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pc: Option<HexAddress>,
    /// The logical breakpoint a breakpoint stop is at.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakpoint_id: Option<u64>,
    /// The signal number of a signal stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    /// The name of `signal` on the debugged machine; absent when unknown (added after v1
    /// shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal_name: Option<String>,
    /// The stop is still queued: a later stop reports it without the program running,
    /// and its breakpoint conditions are not judged yet.
    pub queued: bool,
}

impl From<&ferros_core::ThreadStopReason> for ThreadStop
{
    fn from(reason: &ferros_core::ThreadStopReason) -> Self
    {
        let stop = Stop::from(&reason.event);
        Self {
            reason: stop.reason,
            pc: stop.pc,
            breakpoint_id: reason.breakpoint.map(LogicalBreakpointId::raw),
            signal: stop.signal,
            signal_name: None,
            queued: reason.queued,
        }
    }
}

/// The threads of the process (`threads_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadsList
{
    /// The selected thread.
    pub selected_thread: Option<u64>,
    /// Every thread, in the backend's order.
    pub threads: Vec<ThreadEntry>,
}

impl ThreadsList
{
    /// `threads` in the backend's order, unnamed, with `selected` marked.
    #[must_use]
    pub fn new(threads: &[ThreadId], selected: Option<ThreadId>) -> Self
    {
        let threads: Vec<_> = threads.iter().map(|&thread| (thread, None)).collect();
        Self::named(&threads, selected)
    }

    /// `threads` with their names in the backend's order, with `selected` marked.
    #[must_use]
    pub fn named(threads: &[(ThreadId, Option<String>)], selected: Option<ThreadId>) -> Self
    {
        Self {
            selected_thread: selected.map(ThreadId::raw),
            threads: threads
                .iter()
                .enumerate()
                .map(|(index, (thread, name))| ThreadEntry {
                    index,
                    thread_id: thread.raw(),
                    selected: Some(*thread) == selected,
                    name: name.clone(),
                    stop_reason: None,
                })
                .collect(),
        }
    }

    /// Name the signals of the stop reasons with `names`.
    #[must_use]
    pub fn with_signal_names(mut self, names: SignalNames) -> Self
    {
        for reason in self.threads.iter_mut().filter_map(|thread| thread.stop_reason.as_mut()) {
            reason.signal_name = reason.signal.and_then(names).map(str::to_owned);
        }
        self
    }

    /// `threads` with their names and stop reasons in the backend's order, with
    /// `selected` marked.
    #[must_use]
    pub fn with_infos(threads: &[controller::ThreadInfo], selected: Option<ThreadId>) -> Self
    {
        Self {
            selected_thread: selected.map(ThreadId::raw),
            threads: threads
                .iter()
                .enumerate()
                .map(|(index, info)| ThreadEntry {
                    index,
                    thread_id: info.thread.raw(),
                    selected: Some(info.thread) == selected,
                    name: info.name.clone(),
                    stop_reason: info.stop_reason.as_ref().map(ThreadStop::from),
                })
                .collect(),
        }
    }
}

/// The selected thread (`thread_selected`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadSelected
{
    /// Its index, when it is in the thread list.
    pub index: Option<usize>,
    /// Its id, when one is selected.
    pub thread_id: Option<u64>,
}

/// A thread's frames (`backtrace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Backtrace
{
    /// The thread.
    pub thread_id: u64,
    /// Its logical frames, innermost first.
    pub frames: Vec<Frame>,
    /// The stop generation these frames were read in; absent when unknown (added after v1
    /// shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
    /// Frames left out by an `origin` filter, counted per origin; absent when the trace
    /// was not filtered (added after v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden: Option<HiddenFrames>,
}

/// Frames an `origin` filter left out of a backtrace, per origin (`hidden`). A zero count
/// is omitted, so `{}` means nothing was hidden.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenFrames
{
    /// The program's own frames.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub user: u64,
    /// Standard-library frames.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub std: u64,
    /// Dependency frames.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub dependency: u64,
    /// Frames of unknown origin, and of an origin this build does not know.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unknown: u64,
}

impl HiddenFrames
{
    /// Count one more hidden frame of `origin`.
    pub fn add(&mut self, origin: &FrameOrigin)
    {
        let count = match origin {
            FrameOrigin::User => &mut self.user,
            FrameOrigin::Std => &mut self.std,
            FrameOrigin::Dependency => &mut self.dependency,
            FrameOrigin::Unknown | FrameOrigin::Unrecognized(_) => &mut self.unknown,
        };
        *count += 1;
    }

    /// Every hidden frame.
    #[must_use]
    pub fn total(&self) -> u64
    {
        self.user + self.std + self.dependency + self.unknown
    }
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_zero(count: &u64) -> bool
{
    *count == 0
}

impl Backtrace
{
    /// Record the stop generation these frames were read in.
    #[must_use]
    pub fn with_stop(mut self, stop: u64) -> Self
    {
        self.stop = Some(stop);
        self
    }
}

/// The selected frame (`frame_selected`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FrameSelected
{
    /// The frame.
    pub frame: Frame,
}

/// What an image is to the process (`role`).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageRole
{
    /// The program the process runs.
    MainExecutable,
    /// Any other image.
    Library,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl From<ferros_core::backend::ImageRole> for ImageRole
{
    fn from(role: ferros_core::backend::ImageRole) -> Self
    {
        match role {
            ferros_core::backend::ImageRole::MainExecutable => Self::MainExecutable,
            ferros_core::backend::ImageRole::Library => Self::Library,
        }
    }
}

/// An image's build identity (`build_id`), tagged by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BuildIdInfo
{
    /// The id, as lowercase hex.
    Known
    {
        /// The id's bytes in hex.
        value: String,
    },
    /// The backend could not read it this time.
    Unknown,
    /// The image records none.
    Absent,
    /// A `kind` this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized
    {
        /// The unknown `kind`.
        #[serde(deserialize_with = "unlisted_build_id")]
        kind: String,
        /// The object's other fields.
        #[serde(flatten)]
        fields: Map<String, Value>,
    },
}

/// Reads the `kind` of [`BuildIdInfo::Unrecognized`].
fn unlisted_build_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error>
{
    open::unlisted(deserializer, &["known", "unknown", "absent"])
}

impl From<BuildIdentity> for BuildIdInfo
{
    fn from(identity: BuildIdentity) -> Self
    {
        match identity {
            BuildIdentity::Known(id) => Self::Known { value: id.to_string() },
            BuildIdentity::Unknown => Self::Unknown,
            BuildIdentity::Absent => Self::Absent,
        }
    }
}

/// One loaded image (`images[]` of `images_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Image
{
    /// The image file's path.
    pub path: String,
    /// Where it is loaded.
    pub load_address: HexAddress,
    /// What it is to the process.
    pub role: ImageRole,
    /// Its build identity.
    pub build_id: BuildIdInfo,
}

impl From<&LoadedImage> for Image
{
    fn from(image: &LoadedImage) -> Self
    {
        Self {
            path: image.path.display().to_string(),
            load_address: HexAddress::from(image.load_address),
            role: ImageRole::from(image.role),
            build_id: BuildIdInfo::from(image.build_id),
        }
    }
}

/// The loaded images (`images_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagesList
{
    /// The images.
    pub images: Vec<Image>,
}

impl From<&[LoadedImage]> for ImagesList
{
    fn from(images: &[LoadedImage]) -> Self
    {
        Self {
            images: images.iter().map(Image::from).collect(),
        }
    }
}

/// One command's help (`commands[]` of `help`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelpEntry
{
    /// Canonical name.
    pub name: String,
    /// Its aliases.
    pub aliases: Vec<String>,
    /// One-line summary.
    pub summary: String,
    /// Detailed help, when one command was asked for.
    pub help: Option<String>,
}

/// Command help (`help`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Help
{
    /// Every command, or the one asked for.
    pub commands: Vec<HelpEntry>,
}

// ---- Values ----

/// The selected frame's arguments and locals (`locals`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locals
{
    /// The frame's index.
    pub frame_index: usize,
    /// Its variables.
    pub variables: Vec<Variable>,
    /// The stop generation these variables were read in; absent when unknown (added after
    /// v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
    /// Warnings about these variables; empty when there is nothing to say (added after v1
    /// shipped; readers of v1 ignore it).
    #[serde(default, with = "crate::notice", skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
}

impl Locals
{
    /// The rendered `values` of frame `frame_index`.
    #[must_use]
    pub fn new(frame_index: usize, values: &[RenderedValue]) -> Self
    {
        Self {
            frame_index,
            variables: values.iter().map(Variable::from).collect(),
            stop: None,
            notices: Vec::new(),
        }
    }

    /// Record the stop generation these variables were read in.
    #[must_use]
    pub fn with_stop(mut self, stop: u64) -> Self
    {
        self.stop = Some(stop);
        self
    }
}

/// An evaluated print path (`print`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Print
{
    /// The path as given.
    pub path: String,
    /// Whether its root is a static.
    pub is_static: bool,
    /// The static's qualified name, when it is one.
    pub static_name: Option<String>,
    /// The value.
    pub variable: Variable,
    /// The stop generation this value was read in; absent when unknown (added after v1
    /// shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
}

impl Print
{
    /// The value `path` evaluated to.
    #[must_use]
    pub fn new(path: impl Into<String>, value: &RenderedValue) -> Self
    {
        let static_name = match &value.origin {
            controller::ValueOrigin::Static { name, .. } => Some(name.clone()),
            controller::ValueOrigin::Projected { static_name, .. } => static_name.clone(),
            _ => None,
        };
        Self {
            path: path.into(),
            is_static: static_name.is_some(),
            static_name,
            variable: Variable::from(value),
            stop: None,
        }
    }

    /// Record the stop generation this value was read in.
    #[must_use]
    pub fn with_stop(mut self, stop: u64) -> Self
    {
        self.stop = Some(stop);
        self
    }
}

/// One static of the main executable (`statics[]` of `globals`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticEntry
{
    /// Its address in the image file.
    pub file_address: HexAddress,
    /// Its runtime address, when a mapped segment holds it.
    pub address: Option<HexAddress>,
    /// Its value.
    pub variable: Variable,
}

impl StaticEntry
{
    /// The static at `file_address` with its rendered value.
    #[must_use]
    pub fn new(file_address: u64, value: &RenderedValue) -> Self
    {
        let variable = Variable::from(value);
        Self {
            file_address: HexAddress(file_address),
            address: variable.address,
            variable,
        }
    }
}

/// Statics of the main executable (`globals`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Globals
{
    /// The substring filter, if one was given.
    pub filter: Option<String>,
    /// The matching statics.
    pub statics: Vec<StaticEntry>,
}

/// A page of a value's children (`value_children`, answering `expand_value`).
///
/// Named `ValueChildrenPage`, not `ValueChildren`, so it is not confused with
/// [`ferros_core::values::ValueChildren`], which says that a node has children (their
/// handle, kind and count) without holding any (#669). The wire `type` stays
/// `value_children`: it comes from [`ResponseData::ValueChildren`](crate::ResponseData::ValueChildren).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValueChildrenPage
{
    /// The handle expanded.
    pub handle: u64,
    /// Index of the first child in this page.
    pub start: usize,
    /// The total number of children, when known.
    pub total: Option<usize>,
    /// The children.
    pub children: Vec<Variable>,
    /// The stop generation these children were read in; absent when unknown (added after
    /// v1 shipped; readers of v1 ignore it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
}

impl ValueChildrenPage
{
    /// Record the stop generation these children were read in.
    #[must_use]
    pub fn with_stop(mut self, stop: u64) -> Self
    {
        self.stop = Some(stop);
        self
    }
}

/// A query's result (`query`): what its last stage found, and how the walk went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryResult
{
    /// The query as parsed, in its canonical spelling.
    pub query: String,
    /// What the query found.
    pub answer: QueryAnswer,
    /// Elements visited from the source collection.
    pub visited: u64,
    /// Elements the source collection holds, when the query walked one.
    pub total: Option<u64>,
    /// Set when a budget stopped the walk; `start` the query again from its cursor to go on.
    pub budget_exceeded: Option<QueryBudgetExceeded>,
    /// Elements a `where`, `min`, `max` or `variants` stage skipped.
    pub skipped: u64,
    /// Why the first skipped element was skipped.
    pub first_error: Option<String>,
    /// Why the source could not be walked to its end, such as links that repeat.
    pub incomplete: Option<String>,
    /// The stop generation this result was read in; absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<u64>,
}

/// The answer of a [`QueryResult`], by the query's last stage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueryAnswer
{
    /// A query with no stages: the value itself.
    Node
    {
        /// The value.
        variable: Variable,
    },
    /// `len` or `count`.
    Count
    {
        /// The count.
        count: u64,
    },
    /// `keys`: the names of the elements.
    Keys
    {
        /// The names.
        keys: Vec<String>,
    },
    /// The elements after `first`, `slice`, `map` and `where`, named by source position or
    /// key; each has a `children_handle` when it expands.
    Nodes
    {
        /// The elements.
        nodes: Vec<Variable>,
    },
    /// `min` or `max`: the element, or `null` when none could be ordered.
    Extreme
    {
        /// The element.
        variable: Option<Variable>,
    },
    /// `variants`: a count per variant name, in first-seen order, and the elements past
    /// the named variants.
    Variants
    {
        /// Counts by variant name.
        counts: Vec<QueryVariantCount>,
        /// Elements of any other variant.
        other: u64,
    },
    /// A `kind` this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized
    {
        /// The unknown `kind`.
        #[serde(deserialize_with = "unlisted_answer")]
        kind: String,
        /// The object's other fields.
        #[serde(flatten)]
        fields: Map<String, Value>,
    },
}

/// Reads the `kind` of [`QueryAnswer::Unrecognized`].
fn unlisted_answer<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error>
{
    open::unlisted(deserializer, &["node", "count", "keys", "nodes", "extreme", "variants"])
}

/// A query stopped by a budget (`budget_exceeded` of a [`QueryResult`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryBudgetExceeded
{
    /// The limit reached: `elements`, `bytes` or `time`.
    pub limit: String,
    /// The source position of the first element not visited; the `start` to resume at.
    pub cursor: u64,
}

/// How many elements of a `variants` answer hold one variant.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryVariantCount
{
    /// The variant's name.
    pub name: String,
    /// Elements that hold it.
    pub count: u64,
}

// ---- Delta stops and pins ----

/// One pinned path expression (`pin`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin
{
    /// The pin's 1-based id.
    pub id: u64,
    /// The canonical path expression.
    pub path: String,
}

impl From<&controller::Pin> for Pin
{
    fn from(pin: &controller::Pin) -> Self
    {
        Self {
            id: pin.id.raw(),
            path: pin.path.to_string(),
        }
    }
}

/// A pinned expression was removed (`pin_deleted`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinDeleted
{
    /// Its id.
    pub id: u64,
    /// Its canonical path expression.
    pub path: String,
}

impl From<&controller::Pin> for PinDeleted
{
    fn from(pin: &controller::Pin) -> Self
    {
        Self {
            id: pin.id.raw(),
            path: pin.path.to_string(),
        }
    }
}

/// Every active pinned expression, in id order (`pins_list`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinsList
{
    /// The active pins.
    pub pins: Vec<Pin>,
}

/// One pinned expression evaluated at a stop (`pins[]` of a `stop`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedValue
{
    /// The pin's id.
    pub id: u64,
    /// The canonical path expression.
    pub path: String,
    /// The rendered value, or `<unavailable: reason>`.
    pub value: String,
    /// The value's type name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// Why the expression could not be evaluated or read, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
    /// Handle for `expand_value`, when the value has children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children_handle: Option<u64>,
    /// Whether the value has expandable children.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub has_children: bool,
}

impl PinnedValue
{
    /// Build a wire [`PinnedValue`] from the controller's evaluated pin and its registered
    /// wire children handle.
    #[must_use]
    pub fn from_controller(value: &controller::PinnedValue, children_handle: Option<u64>) -> Self
    {
        Self {
            id: value.id.raw(),
            path: value.path.clone(),
            value: value.text.clone(),
            type_name: value.type_name.clone(),
            unavailable_reason: value.unavailable.clone(),
            children_handle,
            has_children: value.children.is_some(),
        }
    }
}

/// Why a `--delta` stop returned full `locals` instead of a delta (ADR 0004).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum DeltaFallback
{
    /// First stop observed for this frame (including new callee, inline frame, or LRU eviction).
    FirstStop,
    /// Stopping thread differed from the previously observed stop's thread.
    ThreadSwitched,
    /// The process was restarted, re-launched, or re-attached.
    Restarted,
    /// Requested `base` stop did not match the cached snapshot, or memory/registers were written.
    BaseMismatch,
    /// Current frame has no stable `FrameKey` (`cfa()` is `None` or unnamed without DWARF).
    MissingCfa,
    /// Caller passed `--full` (`full: true`).
    ExplicitFull,
    /// A value this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized(String),
}

impl DeltaFallback
{
    /// Stable `snake_case` name of this fallback reason.
    #[must_use]
    pub fn as_str(&self) -> &str
    {
        match self {
            Self::FirstStop => "first_stop",
            Self::ThreadSwitched => "thread_switched",
            Self::Restarted => "restarted",
            Self::BaseMismatch => "base_mismatch",
            Self::MissingCfa => "missing_cfa",
            Self::ExplicitFull => "explicit_full",
            Self::Unrecognized(reason) => reason,
        }
    }
}

impl std::fmt::Display for DeltaFallback
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.write_str(self.as_str())
    }
}

impl From<controller::DeltaFallback> for DeltaFallback
{
    fn from(reason: controller::DeltaFallback) -> Self
    {
        match reason {
            controller::DeltaFallback::FirstStop => Self::FirstStop,
            controller::DeltaFallback::ThreadSwitched => Self::ThreadSwitched,
            controller::DeltaFallback::Restarted => Self::Restarted,
            controller::DeltaFallback::BaseMismatch => Self::BaseMismatch,
            controller::DeltaFallback::MissingCfa => Self::MissingCfa,
            controller::DeltaFallback::ExplicitFull | _ => Self::ExplicitFull,
        }
    }
}

/// One variable or depth-1 field whose value changed since `base` (`delta.changed[]`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaChange
{
    /// Variable name (disambiguated when shadowed) or `var.field` for a depth-1 field diff.
    pub path: String,
    /// Rendered value at the `base` stop.
    pub old: String,
    /// Rendered value at the current stop.
    pub new: String,
    /// Handle for `expand_value`, when the new value has children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub children_handle: Option<u64>,
}

/// Diff of the selected frame's locals against a cached base stop (`delta` of a `stop`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopDelta
{
    /// Stop generation this delta was computed against.
    pub base: u64,
    /// Variables or depth-1 fields whose rendered text changed since `base`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<DeltaChange>,
    /// Variables newly in scope since `base`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new: Vec<Variable>,
    /// Names of variables that left scope since `base`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gone: Vec<String>,
    /// Ordered names of in-scope variables whose values did not change since `base`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub same: Vec<String>,
}
