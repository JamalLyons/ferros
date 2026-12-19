//! Breakpoint and execution-control types: the arguments of `setBreakpoints`,
//! `setFunctionBreakpoints`, `setExceptionBreakpoints`, `continue`, `next`, `stepIn`,
//! `stepOut` and `pause`, their response bodies, the `breakpoint` event body, and
//! `exceptionInfo`'s arguments and body.

use serde::{Deserialize, Serialize};

/// A source file, named by its path.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source
{
    /// Its name in the client's UI (usually the file name).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its path. A source without one (only a `sourceReference`) cannot hold breakpoints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

impl Source
{
    /// The source at `path`, named after its last component.
    #[must_use]
    pub fn from_path(path: impl Into<String>) -> Self
    {
        let path = path.into();
        let name = path
            .rsplit(['/', '\\'])
            .next()
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
        Self { name, path: Some(path) }
    }
}

/// One breakpoint asked for in `setBreakpoints`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceBreakpoint
{
    /// The line (1-based).
    pub line: i64,
    /// The column; ignored, a breakpoint is per line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<i64>,
    /// A value condition (`<path> <op> <literal>`); stops only when it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// A hit count condition (`<n>`, `== <n>`, `>= <n>`, or `% <n>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<String>,
    /// A logpoint message (`text {path} text`), emitted as a console `output` event
    /// instead of stopping.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_message: Option<String>,
    /// One of the adapter's `breakpointModes`: [`HARDWARE_BREAKPOINT_MODE`] for a hardware
    /// execution breakpoint; absent for a software breakpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// `setBreakpoints` arguments: the complete list of breakpoints of one source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetBreakpointsArguments
{
    /// The source the breakpoints are in.
    pub source: Source,
    /// Every breakpoint of the source; absent or empty clears them.
    #[serde(default)]
    pub breakpoints: Vec<SourceBreakpoint>,
    /// The source changed since its breakpoints were set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_modified: Option<bool>,
}

/// One function breakpoint asked for in `setFunctionBreakpoints`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FunctionBreakpoint
{
    /// The function's name (a Rust path, matched on `::` boundaries).
    pub name: String,
    /// A value condition (`<path> <op> <literal>`); stops only when it holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// A hit count condition (`<n>`, `== <n>`, `>= <n>`, or `% <n>`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hit_condition: Option<String>,
    /// One of the adapter's `breakpointModes`: [`HARDWARE_BREAKPOINT_MODE`] for a hardware
    /// execution breakpoint; absent for a software breakpoint.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
}

/// The `mode` of a hardware execution breakpoint: it uses one of the CPU's few
/// breakpoint registers instead of a trap written into the program's code.
pub const HARDWARE_BREAKPOINT_MODE: &str = "hardware";

/// One breakpoint mode the adapter offers (`Capabilities.breakpointModes`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BreakpointMode
{
    /// The mode's id, sent back as a breakpoint's `mode`.
    pub mode: String,
    /// Its name in the client's UI.
    pub label: String,
    /// A longer explanation, shown as a tooltip.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The breakpoint kinds it applies to (`source`, `exception`, `data`, `instruction`).
    pub applies_to: Vec<String>,
}

/// `setFunctionBreakpoints` arguments: the complete list of function breakpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetFunctionBreakpointsArguments
{
    /// Every function breakpoint; empty clears them.
    pub breakpoints: Vec<FunctionBreakpoint>,
}

/// The id of the one exception breakpoint filter the adapter offers: stop when the
/// debuggee panics.
pub const RUST_PANIC_FILTER: &str = "rust-panic";

/// `setExceptionBreakpoints` arguments. The only filter offered is
/// [`RUST_PANIC_FILTER`]; an empty list turns it off.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetExceptionBreakpointsArguments
{
    /// The ids of the filters to turn on.
    #[serde(default)]
    pub filters: Vec<String>,
}

/// A breakpoint as the adapter reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Breakpoint
{
    /// The adapter's id for it, stable for its lifetime (used by `breakpoint` events
    /// and `hitBreakpointIds`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    /// It resolved to code and traps.
    pub verified: bool,
    /// Why it is not verified (pending, not found).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// The source it resolved to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<Source>,
    /// The line it resolved to (the first line with code at or after the one asked
    /// for), or the line asked for while unverified.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
}

/// Body of the `setBreakpoints` and `setFunctionBreakpoints` responses: one entry per
/// breakpoint asked for, in the order asked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetBreakpointsResponseBody
{
    /// The breakpoints.
    pub breakpoints: Vec<Breakpoint>,
}

/// Why a `breakpoint` event was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum BreakpointEventReason
{
    /// A breakpoint changed (a pending one resolved).
    Changed,
    /// A breakpoint was added.
    New,
    /// A breakpoint was removed.
    Removed,
}

/// Body of the `breakpoint` event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BreakpointEventBody
{
    /// What happened.
    pub reason: BreakpointEventReason,
    /// The breakpoint, with its `id`.
    pub breakpoint: Breakpoint,
}

/// Arguments of `continue`, `next`, `stepIn`, `stepOut` and `pause`: the thread named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadArguments
{
    /// The thread (a DAP thread id).
    pub thread_id: i64,
    /// Resume only this thread; unsupported (`supportsSingleThreadExecutionRequests` is
    /// `false`), so ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub single_thread: Option<bool>,
}

/// Body of the `continue` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContinueResponseBody
{
    /// Every thread continued. Always `true`.
    pub all_threads_continued: bool,
}

/// `exceptionInfo` arguments: the thread whose exception is asked for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionInfoArguments
{
    /// The thread (a DAP thread id).
    pub thread_id: i64,
}

/// When an exception stops the program (`exceptionInfo.breakMode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ExceptionBreakMode
{
    /// Never stops.
    Never,
    /// Always stops (an enabled filter: a panic, caught or not).
    Always,
    /// Stops when nothing handles it (a signal or fault the program does not catch).
    Unhandled,
    /// Stops when user code does not handle it.
    UserUnhandled,
}

/// Body of the `exceptionInfo` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionInfoResponseBody
{
    /// What kind of exception: [`RUST_PANIC_FILTER`], `signal` or `fault`.
    pub exception_id: String,
    /// Its description: the panic message, the signal, or the fault.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// When it stops the program.
    pub break_mode: ExceptionBreakMode,
}
