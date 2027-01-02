//! Line-level messages of JSON contract v1.
//!
//! Every line a machine front end writes is one [`Message`]: a [`Response`], an [`Event`]
//! or an [`ErrorEnvelope`], each carrying `"version": 1` and a `kind` discriminator. Input
//! lines are [`Request`]s. Field order on the wire is `version`, `kind`, then the rest, as
//! the design document shows.

use ferros_controller::ControllerEvent;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::{Map, Value};

use crate::async_task::{AsyncBacktrace, AsyncTaskChains, AsyncTasksList};
use crate::breakpoint::Breakpoint;
use crate::disassembly::Disassembly;
use crate::error::{ErrorCode, ErrorObject};
use crate::payloads::{
    Backtrace, BreakpointDeleted, BreakpointEvent, BreakpointToggled, BreakpointsList, Catch, Continued, ErrorChains,
    Exited, FrameSelected, Globals, Help, ImagesList, Locals, Log, LogReport, Memory, Output, OutputDropped, Pin,
    PinDeleted, PinsList, Print, QueryResult, Quit, RegisterSet, Signals, Started, Status, StepFilter, ThreadSelected,
    ThreadsList, ValueChildrenPage,
};
use crate::stop::{SignalNames, Stop};
use crate::watchpoint::{Watchpoint, WatchpointDeleted, WatchpointsList};
use crate::{PROTOCOL_VERSION, open};

const fn default_version() -> u32
{
    PROTOCOL_VERSION
}

/// A caller-chosen correlation id, echoed in the matching response or error.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestId
{
    /// A numeric id.
    Number(u64),
    /// A string id.
    String(String),
}

impl From<u64> for RequestId
{
    fn from(id: u64) -> Self
    {
        Self::Number(id)
    }
}

impl From<&str> for RequestId
{
    fn from(id: &str) -> Self
    {
        Self::String(id.to_owned())
    }
}

/// A request's arguments (`args`): the CLI argument string, or a structured object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RequestArgs
{
    /// The same syntax the CLI command takes (`"src/main.rs:42"`).
    Text(String),
    /// Structured parameters.
    Structured(Map<String, Value>),
}

/// One input line of interactive JSON-lines mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request
{
    /// Protocol version; `1` when omitted.
    #[serde(default = "default_version")]
    pub version: u32,
    /// Correlation id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<RequestId>,
    /// Command name or alias (or `expand_value`).
    pub command: String,
    /// Arguments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args: Option<RequestArgs>,
}

impl Request
{
    /// A version-1 request for `command` with no id or arguments.
    #[must_use]
    pub fn new(command: impl Into<String>) -> Self
    {
        Self {
            version: PROTOCOL_VERSION,
            id: None,
            command: command.into(),
            args: None,
        }
    }

    /// Parse one input line.
    ///
    /// # Errors
    /// `parse_error` for text that is not JSON, `invalid_request` for JSON that is not a
    /// request, `unsupported_version` for a `version` other than [`PROTOCOL_VERSION`].
    pub fn from_line(line: &str) -> Result<Self, ErrorObject>
    {
        let value: Value =
            serde_json::from_str(line).map_err(|error| ErrorObject::new(ErrorCode::ParseError, error.to_string()))?;
        let request: Self =
            serde_json::from_value(value).map_err(|error| ErrorObject::new(ErrorCode::InvalidRequest, error.to_string()))?;
        request.check_version()?;
        Ok(request)
    }

    /// Fail unless the request speaks [`PROTOCOL_VERSION`].
    ///
    /// # Errors
    /// `unsupported_version` naming the version asked for.
    pub fn check_version(&self) -> Result<(), ErrorObject>
    {
        if self.version == PROTOCOL_VERSION {
            Ok(())
        } else {
            Err(ErrorObject::new(
                ErrorCode::UnsupportedVersion,
                format!(
                    "unsupported protocol version {} (this build speaks {PROTOCOL_VERSION})",
                    self.version
                ),
            ))
        }
    }
}

/// The `kind` of a [`Response`]: always `"response"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseKind
{
    /// `"response"`.
    #[default]
    Response,
}

/// The `kind` of an [`Event`]: always `"event"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind
{
    /// `"event"`.
    #[default]
    Event,
}

/// The `kind` of an [`ErrorEnvelope`]: always `"error"`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind
{
    /// `"error"`.
    #[default]
    Error,
}

/// A response payload: its `type` and `data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
#[non_exhaustive]
pub enum ResponseData
{
    /// The stop a run, continue, step or kill waited for.
    Stop(Stop),
    /// `run` relaunched the program.
    Launched(Started),
    /// The session's state.
    Status(Status),
    /// The session ended.
    Quit(Quit),
    /// The breakpoint added.
    Breakpoint(Breakpoint),
    /// A breakpoint removed.
    BreakpointDeleted(BreakpointDeleted),
    /// A breakpoint enabled or disabled.
    BreakpointToggled(BreakpointToggled),
    /// Every breakpoint.
    BreakpointsList(BreakpointsList),
    /// Catchpoint settings.
    Catch(Catch),
    /// The errors recorded with `catch err record` (added after v1 shipped).
    ErrorChains(ErrorChains),
    /// The step filter.
    StepFilter(StepFilter),
    /// What signals do (added after v1 shipped).
    Signals(Signals),
    /// A thread's registers.
    Registers(RegisterSet),
    /// Bytes read.
    Memory(Memory),
    /// The threads.
    ThreadsList(ThreadsList),
    /// The selected thread.
    ThreadSelected(ThreadSelected),
    /// A thread's frames.
    Backtrace(Backtrace),
    /// The selected frame.
    FrameSelected(FrameSelected),
    /// The loaded images.
    ImagesList(ImagesList),
    /// Command help.
    Help(Help),
    /// The selected frame's variables.
    Locals(Locals),
    /// An evaluated path.
    Print(Print),
    /// Statics.
    Globals(Globals),
    /// A page of a value's children.
    ValueChildren(ValueChildrenPage),
    /// A query's result (added after v1 shipped).
    Query(QueryResult),
    /// The watchpoint added (added after v1 shipped).
    Watchpoint(Watchpoint),
    /// A watchpoint removed (added after v1 shipped).
    WatchpointDeleted(WatchpointDeleted),
    /// Every watchpoint (added after v1 shipped).
    WatchpointsList(WatchpointsList),
    /// Decoded instructions (added after v1 shipped).
    Disassembly(Disassembly),
    /// Live async runtime tasks (added after v1 shipped).
    AsyncTasksList(AsyncTasksList),
    /// Live tasks grouped by identical await chain (`tasks --chains`).
    AsyncTaskChains(AsyncTaskChains),
    /// A task's logical async call chain (added after v1 shipped).
    AsyncBacktrace(AsyncBacktrace),
    /// A pinned expression was added (added after v1 shipped).
    Pin(Pin),
    /// A pinned expression was removed (added after v1 shipped).
    PinDeleted(PinDeleted),
    /// Every active pinned expression (added after v1 shipped).
    PinsList(PinsList),
    /// A response this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized
    {
        /// The unknown `type`.
        #[serde(rename = "type", deserialize_with = "unlisted_response")]
        name: String,
        /// Its payload.
        #[serde(default)]
        data: Value,
    },
}

impl ResponseData
{
    /// Every `type` this build knows, in contract order.
    pub const NAMES: [&str; 35] = [
        "stop",
        "launched",
        "status",
        "quit",
        "breakpoint",
        "breakpoint_deleted",
        "breakpoint_toggled",
        "breakpoints_list",
        "catch",
        "error_chains",
        "step_filter",
        "signals",
        "registers",
        "memory",
        "threads_list",
        "thread_selected",
        "backtrace",
        "frame_selected",
        "images_list",
        "help",
        "locals",
        "print",
        "globals",
        "value_children",
        "query",
        "watchpoint",
        "watchpoint_deleted",
        "watchpoints_list",
        "disassembly",
        "async_tasks_list",
        "async_task_chains",
        "async_backtrace",
        "pin",
        "pin_deleted",
        "pins_list",
    ];
}

/// Reads the `type` of [`ResponseData::Unrecognized`].
fn unlisted_response<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error>
{
    open::unlisted(deserializer, &ResponseData::NAMES)
}

/// The answer to one command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response
{
    /// Protocol version.
    pub version: u32,
    /// `"response"`.
    pub kind: ResponseKind,
    /// The request's id; `null` when it had none.
    #[serde(default)]
    pub id: Option<RequestId>,
    /// The canonical command name executed.
    pub command: String,
    /// The payload.
    #[serde(flatten)]
    pub data: ResponseData,
}

impl Response
{
    /// A version-1 response to `command`.
    #[must_use]
    pub fn new(id: Option<RequestId>, command: impl Into<String>, data: ResponseData) -> Self
    {
        Self {
            version: PROTOCOL_VERSION,
            kind: ResponseKind::Response,
            id,
            command: command.into(),
            data,
        }
    }
}

/// An event payload: its `event` name and `data`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
#[non_exhaustive]
pub enum EventData
{
    /// The session launched a process.
    Launched(Started),
    /// The session attached to a process.
    Attached(Started),
    /// The target stopped with no request waiting on the stop.
    Stopped(Stop),
    /// The target resumed.
    Continued(Continued),
    /// The process ended with no request waiting on the stop.
    Exited(Exited),
    /// The program wrote to a captured stream.
    Output(Output),
    /// Program output was dropped because the controller queue hit its memory bound.
    OutputDropped(OutputDropped),
    /// A breakpoint changed outside a request's own response.
    Breakpoint(BreakpointEvent),
    /// A logpoint printed its message; the program did not stop.
    Log(Log),
    /// An aggregated summary of a `collect` logpoint, emitted at the next stop or exit.
    LogReport(LogReport),
    /// An event this build does not know, as received ([`open`]).
    #[serde(untagged)]
    Unrecognized
    {
        /// The unknown `event`.
        #[serde(rename = "event", deserialize_with = "unlisted_event")]
        name: String,
        /// Its payload.
        #[serde(default)]
        data: Value,
    },
}

impl EventData
{
    /// Every `event` this build knows, in contract order.
    pub const NAMES: [&str; 10] = [
        "launched",
        "attached",
        "stopped",
        "continued",
        "exited",
        "output",
        "output_dropped",
        "breakpoint",
        "log",
        "log_report",
    ];
}

/// Reads the `event` of [`EventData::Unrecognized`].
fn unlisted_event<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error>
{
    open::unlisted(deserializer, &EventData::NAMES)
}

impl EventData
{
    /// The event a controller event becomes, or `None` for one with no event form
    /// (a wait failure is reported as an error; a stop event that is not terminal under
    /// [`ControllerEvent::Exited`] is impossible and yields `None`).
    #[must_use]
    pub fn from_controller(event: &ControllerEvent) -> Option<Self>
    {
        match event {
            ControllerEvent::Continued { thread } => Some(Self::Continued(match thread {
                Some(thread) => Continued::thread(*thread),
                None => Continued::all(),
            })),
            ControllerEvent::Stopped(stop) => Some(Self::Stopped(Stop::from(stop))),
            ControllerEvent::Exited(stop) => Exited::from_stop(stop).map(Self::Exited),
            ControllerEvent::Output(output) => Some(Self::Output(Output::from(output))),
            ControllerEvent::OutputDropped { bytes } => Some(Self::OutputDropped(OutputDropped { bytes: *bytes })),
            ControllerEvent::Log(message) => Some(Self::Log(Log::from(message))),
            ControllerEvent::LogReport(report) => Some(Self::LogReport(LogReport::from(report))),
            ControllerEvent::BreakpointChanged(breakpoint) => Some(Self::Breakpoint(BreakpointEvent {
                reason: crate::payloads::BreakpointEventReason::Changed,
                breakpoint: crate::breakpoint::Breakpoint::from(breakpoint.as_ref()),
            })),
            _ => None,
        }
    }

    /// Name the signal of a `stopped` or `exited` event with `names`; other events have none.
    #[must_use]
    pub fn with_signal_name(self, names: SignalNames) -> Self
    {
        match self {
            Self::Stopped(stop) => Self::Stopped(stop.with_signal_name(names)),
            Self::Exited(exited) => Self::Exited(exited.with_signal_name(names)),
            other => other,
        }
    }
}

/// Something the target did, not tied to a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event
{
    /// Protocol version.
    pub version: u32,
    /// `"event"`.
    pub kind: EventKind,
    /// The payload.
    #[serde(flatten)]
    pub data: EventData,
}

impl Event
{
    /// A version-1 event.
    #[must_use]
    pub fn new(data: EventData) -> Self
    {
        Self {
            version: PROTOCOL_VERSION,
            kind: EventKind::Event,
            data,
        }
    }
}

/// A failed request (or a line that could not be parsed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorEnvelope
{
    /// Protocol version.
    pub version: u32,
    /// `"error"`.
    pub kind: ErrorKind,
    /// The request's id, when known.
    #[serde(default)]
    pub id: Option<RequestId>,
    /// The command that failed, if it was parsed.
    #[serde(default)]
    pub command: Option<String>,
    /// The failure.
    pub error: ErrorObject,
}

impl ErrorEnvelope
{
    /// A version-1 error envelope.
    #[must_use]
    pub fn new(id: Option<RequestId>, command: Option<String>, error: ErrorObject) -> Self
    {
        Self {
            version: PROTOCOL_VERSION,
            kind: ErrorKind::Error,
            id,
            command,
            error,
        }
    }
}

/// Any output line: a response, an event or an error, told apart by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Message
{
    /// `kind: "response"`.
    Response(Response),
    /// `kind: "event"`.
    Event(Event),
    /// `kind: "error"`.
    Error(ErrorEnvelope),
}

impl Message
{
    /// The message as one compact JSON line, without the trailing newline.
    ///
    /// # Panics
    /// Never: every field serializes to JSON.
    #[must_use]
    pub fn to_line(&self) -> String
    {
        serde_json::to_string(self).expect("protocol messages always serialize")
    }

    /// Parse one output line.
    ///
    /// # Errors
    /// The JSON error when `line` is not a contract v1 message.
    pub fn from_line(line: &str) -> serde_json::Result<Self>
    {
        serde_json::from_str(line)
    }
}

impl From<Response> for Message
{
    fn from(response: Response) -> Self
    {
        Self::Response(response)
    }
}

impl From<Event> for Message
{
    fn from(event: Event) -> Self
    {
        Self::Event(event)
    }
}

impl From<ErrorEnvelope> for Message
{
    fn from(error: ErrorEnvelope) -> Self
    {
        Self::Error(error)
    }
}
