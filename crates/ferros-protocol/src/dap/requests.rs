//! Arguments of the DAP requests `ferros dap` handles, and the [`Capabilities`] it reports.
//!
//! Each argument struct ignores fields it does not model: clients add their own launch
//! configuration keys (`type`, `request`, `name`, `__sessionId`, ...).

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};

use crate::payloads::SignalAction;

const fn yes() -> bool
{
    true
}

/// Read `signals`. [`SignalAction`] accepts an action it does not know, for contract v1
/// responses; a request refuses one.
fn strict_signals<'de, D: Deserializer<'de>>(deserializer: D) -> Result<BTreeMap<String, SignalAction>, D::Error>
{
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case", expecting = "enum SignalAction")]
    enum Known
    {
        Stop,
        Pass,
    }
    let signals = BTreeMap::<String, Known>::deserialize(deserializer)?;
    Ok(signals
        .into_iter()
        .map(|(name, action)| match action {
            Known::Stop => (name, SignalAction::Stop),
            Known::Pass => (name, SignalAction::Pass),
        })
        .collect())
}

/// `initialize` arguments: who the client is and how it counts lines and columns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeArguments
{
    /// The client's id (`vscode`, ...).
    #[serde(rename = "clientID", default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    /// The client's human-readable name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_name: Option<String>,
    /// The debug type the client chose this adapter for.
    #[serde(rename = "adapterID")]
    pub adapter_id: String,
    /// Lines are 1-based (`true`, the default) or 0-based.
    #[serde(default = "yes")]
    pub lines_start_at1: bool,
    /// Columns are 1-based (`true`, the default) or 0-based.
    #[serde(default = "yes")]
    pub columns_start_at1: bool,
}

/// `launch` arguments: the program to start and how.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LaunchArguments
{
    /// Path of the executable.
    pub program: String,
    /// Arguments passed to the program.
    #[serde(default)]
    pub args: Vec<String>,
    /// Working directory of the program; the adapter's own when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    /// Environment changes over the adapter's environment: a string sets the variable,
    /// `null` removes it.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, Option<String>>,
    /// Report a `stopped` event (`reason: "entry"`) at `configurationDone` instead of
    /// running the program.
    #[serde(default)]
    pub stop_on_entry: bool,
    /// What signals do, by name (`SIGCHLD`): `stop` or `pass`. A signal left out keeps the
    /// debugger's default.
    #[serde(default, deserialize_with = "strict_signals", skip_serializing_if = "BTreeMap::is_empty")]
    pub signals: BTreeMap<String, SignalAction>,
}

/// `attach` arguments: the process to attach to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttachArguments
{
    /// The process id.
    pub pid: u32,
    /// As [`LaunchArguments::signals`].
    #[serde(default, deserialize_with = "strict_signals", skip_serializing_if = "BTreeMap::is_empty")]
    pub signals: BTreeMap<String, SignalAction>,
}

/// `disconnect` arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectArguments
{
    /// The client will restart the session afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<bool>,
    /// Kill the debuggee (`true`) or leave it running (`false`). Absent: a launched
    /// program is killed and an attached one detached.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminate_debuggee: Option<bool>,
    /// Leave the debuggee suspended after the disconnect, when it is not terminated
    /// (see `supportSuspendDebuggee`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspend_debuggee: Option<bool>,
}

/// `terminate` arguments.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TerminateArguments
{
    /// The client will restart the session afterwards.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restart: Option<bool>,
}

/// One exception breakpoint filter the adapter offers (`exceptionBreakpointFilters`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExceptionBreakpointsFilter
{
    /// The filter's id, sent back in `setExceptionBreakpoints`.
    pub filter: String,
    /// Its name in the client's UI.
    pub label: String,
}

/// What the adapter supports: the body of the `initialize` response.
///
/// Every flag is sent explicitly, `false` included, so the wire form states the whole
/// table of `docs/design/interface-layer.md`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
#[expect(clippy::struct_excessive_bools, reason = "DAP's capability table is a flat set of flags")]
pub struct Capabilities
{
    /// The client may send `configurationDone`.
    pub supports_configuration_done_request: bool,
    /// The client may send `setFunctionBreakpoints`.
    pub supports_function_breakpoints: bool,
    /// The client may send `terminate`.
    pub supports_terminate_request: bool,
    /// The client may send `evaluate` with `context: "hover"`.
    pub supports_evaluate_for_hovers: bool,
    /// Execution requests may resume one thread alone.
    pub supports_single_thread_execution_requests: bool,
    /// Breakpoints may carry a condition.
    pub supports_conditional_breakpoints: bool,
    /// Breakpoints may carry a hit count condition.
    pub supports_hit_conditional_breakpoints: bool,
    /// Breakpoints may log a message instead of stopping.
    pub supports_log_points: bool,
    /// The client may set data breakpoints (watchpoints).
    pub supports_data_breakpoints: bool,
    /// The client may send `setVariable`.
    pub supports_set_variable: bool,
    /// The client may send `setExpression`.
    pub supports_set_expression: bool,
    /// The client may send `restart`.
    pub supports_restart_request: bool,
    /// The client may step backwards.
    pub supports_step_back: bool,
    /// The client may send `disassemble`.
    pub supports_disassemble_request: bool,
    /// The client may send `readMemory`.
    pub supports_read_memory_request: bool,
    /// The client may send `writeMemory`.
    pub supports_write_memory_request: bool,
    /// Stepping requests may name a granularity (instruction, line).
    pub supports_stepping_granularity: bool,
    /// The client may send `exceptionInfo`.
    pub supports_exception_info_request: bool,
    /// `disconnect` honors `suspendDebuggee`.
    pub support_suspend_debuggee: bool,
    /// The exception breakpoint filters offered.
    pub exception_breakpoint_filters: Vec<ExceptionBreakpointsFilter>,
    /// The breakpoint modes offered, besides the default (software) one.
    pub breakpoint_modes: Vec<super::BreakpointMode>,
}
