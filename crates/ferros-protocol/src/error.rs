//! The `error` object and its stable error codes.
//!
//! [`ErrorCode`] is the machine-readable half of every failure: a `snake_case` string that
//! never changes meaning within a contract version, plus the JSON-RPC code the `ferros rpc`
//! loop reports for it. [`ErrorObject::from`] maps a [`DebuggerError`] (and the
//! [`BackendError`] it may wrap) onto a code, its `Display` text, and structured detail.

use std::fmt;

use ferros_core::{BackendError, DebuggerError};
use serde::{Deserialize, Serialize};

/// A stable, machine-readable error code (`code`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ErrorCode
{
    /// Malformed JSON on input.
    ParseError,
    /// A missing or invalid envelope field.
    InvalidRequest,
    /// No such command or RPC method.
    UnknownCommand,
    /// A bad argument.
    InvalidArgument,
    /// The envelope's `version` is not one this build speaks.
    UnsupportedVersion,
    /// No process is being debugged.
    NotAttached,
    /// The process must be stopped.
    NotStopped,
    /// A process is already being debugged.
    AlreadyAttached,
    /// The process must be running.
    NotRunning,
    /// The requested process does not exist. No error in this build maps here: a missing
    /// process is a backend [`NotFound`](Self::NotFound). Kept so contract v1's codes do
    /// not change.
    ProcessNotFound,
    /// The backend could not find a process, thread or program.
    NotFound,
    /// No thread with that id.
    ThreadNotFound,
    /// No thread is selected.
    NoThreadSelected,
    /// No breakpoint with that id or at that address.
    BreakpointNotFound,
    /// The OS refused access to the process.
    PermissionDenied,
    /// A source file, line or function lookup failed.
    SourceLookup,
    /// An image has no usable debug information.
    NoDebugInfo,
    /// An image could not be mapped.
    ImageMapping,
    /// Symbols for an image could not be loaded.
    SymbolLoad,
    /// A hardware resource is exhausted.
    ResourceExhausted,
    /// The backend does not support the operation.
    BackendUnsupported,
    /// A stop is pending and must be collected first.
    StopPending,
    /// Detach or kill could not clean up the target.
    CleanupFailed,
    /// Any other operating-system failure.
    OsError,
    /// An I/O failure.
    IoError,
    /// The backend is in the wrong state for the operation.
    InvalidState,
    /// A stop-scoped frame or value handle has expired.
    StaleHandle,
    /// An unexpected internal failure.
    InternalError,
}

impl ErrorCode
{
    /// Every code, in contract order.
    pub const ALL: [Self; 28] = [
        Self::ParseError,
        Self::InvalidRequest,
        Self::UnknownCommand,
        Self::InvalidArgument,
        Self::UnsupportedVersion,
        Self::NotAttached,
        Self::NotStopped,
        Self::AlreadyAttached,
        Self::NotRunning,
        Self::ProcessNotFound,
        Self::NotFound,
        Self::ThreadNotFound,
        Self::NoThreadSelected,
        Self::BreakpointNotFound,
        Self::PermissionDenied,
        Self::SourceLookup,
        Self::NoDebugInfo,
        Self::ImageMapping,
        Self::SymbolLoad,
        Self::ResourceExhausted,
        Self::BackendUnsupported,
        Self::StopPending,
        Self::CleanupFailed,
        Self::OsError,
        Self::IoError,
        Self::InvalidState,
        Self::StaleHandle,
        Self::InternalError,
    ];

    /// The code's wire string.
    #[must_use]
    pub fn as_str(self) -> &'static str
    {
        match self {
            Self::ParseError => "parse_error",
            Self::InvalidRequest => "invalid_request",
            Self::UnknownCommand => "unknown_command",
            Self::InvalidArgument => "invalid_argument",
            Self::UnsupportedVersion => "unsupported_version",
            Self::NotAttached => "not_attached",
            Self::NotStopped => "not_stopped",
            Self::AlreadyAttached => "already_attached",
            Self::NotRunning => "not_running",
            Self::ProcessNotFound => "process_not_found",
            Self::NotFound => "not_found",
            Self::ThreadNotFound => "thread_not_found",
            Self::NoThreadSelected => "no_thread_selected",
            Self::BreakpointNotFound => "breakpoint_not_found",
            Self::PermissionDenied => "permission_denied",
            Self::SourceLookup => "source_lookup",
            Self::NoDebugInfo => "no_debug_info",
            Self::ImageMapping => "image_mapping",
            Self::SymbolLoad => "symbol_load",
            Self::ResourceExhausted => "resource_exhausted",
            Self::BackendUnsupported => "backend_unsupported",
            Self::StopPending => "stop_pending",
            Self::CleanupFailed => "cleanup_failed",
            Self::OsError => "os_error",
            Self::IoError => "io_error",
            Self::InvalidState => "invalid_state",
            Self::StaleHandle => "stale_handle",
            Self::InternalError => "internal_error",
        }
    }

    /// The JSON-RPC 2.0 error code the `ferros rpc` loop reports.
    ///
    /// `unsupported_version` shares `-32602` (invalid params) with `invalid_argument`.
    #[must_use]
    pub fn json_rpc_code(self) -> i32
    {
        match self {
            Self::ParseError => -32700,
            Self::InvalidRequest => -32600,
            Self::UnknownCommand => -32601,
            Self::InvalidArgument | Self::UnsupportedVersion => -32602,
            Self::NotAttached => -32001,
            Self::NotStopped => -32002,
            Self::AlreadyAttached => -32003,
            Self::NotRunning => -32004,
            Self::ProcessNotFound => -32005,
            Self::ThreadNotFound => -32006,
            Self::NoThreadSelected => -32007,
            Self::BreakpointNotFound => -32008,
            Self::PermissionDenied => -32009,
            Self::SourceLookup => -32010,
            Self::NoDebugInfo => -32011,
            Self::ImageMapping => -32012,
            Self::SymbolLoad => -32013,
            Self::ResourceExhausted => -32014,
            Self::BackendUnsupported => -32015,
            Self::StopPending => -32016,
            Self::CleanupFailed => -32017,
            Self::OsError => -32018,
            Self::IoError => -32019,
            Self::InvalidState => -32020,
            Self::StaleHandle => -32021,
            Self::NotFound => -32022,
            Self::InternalError => -32603,
        }
    }
}

impl fmt::Display for ErrorCode
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str(self.as_str())
    }
}

/// Structured metadata of an error (`detail`). Fields that do not apply are omitted.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorDetail
{
    /// The process concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// The breakpoint concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub breakpoint_id: Option<u64>,
    /// The thread concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<u64>,
    /// The raw operating-system error code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os_code: Option<i64>,
    /// The file concerned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// What the user can do about it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remedy: Option<String>,
}

impl ErrorDetail
{
    /// `true` when no field is set.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        *self == Self::default()
    }
}

/// A failure, as reported in an `error` envelope (`error`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorObject
{
    /// Stable machine-readable code.
    pub code: ErrorCode,
    /// Human-readable message.
    pub message: String,
    /// Structured metadata, when there is any.
    pub detail: Option<Box<ErrorDetail>>,
}

impl ErrorObject
{
    /// An error with `code` and `message` and no detail.
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self
    {
        Self {
            code,
            message: message.into(),
            detail: None,
        }
    }

    /// Attach `detail`; an empty detail is stored as `null`.
    #[must_use]
    pub fn with_detail(mut self, detail: ErrorDetail) -> Self
    {
        self.detail = (!detail.is_empty()).then(|| Box::new(detail));
        self
    }
}

impl fmt::Display for ErrorObject
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for ErrorObject {}

/// The code and detail of a backend error.
fn backend_code(error: &BackendError) -> (ErrorCode, ErrorDetail)
{
    let code = match error {
        BackendError::NotFound(_) => ErrorCode::NotFound,
        BackendError::PermissionDenied(_) => ErrorCode::PermissionDenied,
        BackendError::InvalidState(_) => ErrorCode::InvalidState,
        BackendError::StopPending => ErrorCode::StopPending,
        BackendError::Unsupported(_) => ErrorCode::BackendUnsupported,
        BackendError::DetachCleanup(_) | BackendError::KillCleanup(_) => ErrorCode::CleanupFailed,
        BackendError::Os { code, .. } => {
            return (
                ErrorCode::OsError,
                ErrorDetail {
                    os_code: Some(*code),
                    ..ErrorDetail::default()
                },
            );
        }
        // `BackendError` is `#[non_exhaustive]`; a variant this build does not know is internal.
        _ => ErrorCode::InternalError,
    };
    (code, ErrorDetail::default())
}

/// The code and detail of a debugger error.
fn debugger_code(error: &DebuggerError) -> (ErrorCode, ErrorDetail)
{
    let path = |path: &std::path::Path| ErrorDetail {
        path: Some(path.display().to_string()),
        ..ErrorDetail::default()
    };
    let code = match error {
        DebuggerError::PermissionDenied(_) => ErrorCode::PermissionDenied,
        DebuggerError::InvalidArgument(_) | DebuggerError::FrameNotFound { .. } => ErrorCode::InvalidArgument,
        DebuggerError::NoDebugInfo { path: file, .. } => return (ErrorCode::NoDebugInfo, path(file)),
        DebuggerError::ImageMapping { path: file, .. } => return (ErrorCode::ImageMapping, path(file)),
        DebuggerError::SymbolLoad { path: file, .. } => return (ErrorCode::SymbolLoad, path(file)),
        DebuggerError::NotAttached => ErrorCode::NotAttached,
        // An edit refused during a step is a request that needs the process stopped.
        DebuggerError::NotStopped | DebuggerError::EditDuringStep => ErrorCode::NotStopped,
        DebuggerError::BreakpointIdNotFound(id) => {
            return (
                ErrorCode::BreakpointNotFound,
                ErrorDetail {
                    breakpoint_id: Some(*id),
                    ..ErrorDetail::default()
                },
            );
        }
        DebuggerError::ResourceExhausted(_) => ErrorCode::ResourceExhausted,
        DebuggerError::Io(_) => ErrorCode::IoError,
        DebuggerError::AlreadyAttached => ErrorCode::AlreadyAttached,
        DebuggerError::NotRunning => ErrorCode::NotRunning,
        DebuggerError::ThreadNotFound(thread) => {
            return (
                ErrorCode::ThreadNotFound,
                ErrorDetail {
                    thread_id: Some(*thread),
                    ..ErrorDetail::default()
                },
            );
        }
        DebuggerError::NoThreadSelected => ErrorCode::NoThreadSelected,
        DebuggerError::StaleHandle => ErrorCode::StaleHandle,
        DebuggerError::Backend(backend) => return backend_code(backend),
        DebuggerError::SourceLookup(_) => ErrorCode::SourceLookup,
        // `ControllerStopped` is an internal controller/channel failure; any future
        // `#[non_exhaustive]` variant this build does not know also maps to `InternalError`.
        _ => ErrorCode::InternalError,
    };
    (code, ErrorDetail::default())
}

impl From<&DebuggerError> for ErrorObject
{
    fn from(error: &DebuggerError) -> Self
    {
        let (code, detail) = debugger_code(error);
        Self::new(code, error.to_string()).with_detail(detail)
    }
}

impl From<DebuggerError> for ErrorObject
{
    fn from(error: DebuggerError) -> Self
    {
        Self::from(&error)
    }
}

impl From<&BackendError> for ErrorObject
{
    fn from(error: &BackendError) -> Self
    {
        let (code, detail) = backend_code(error);
        Self::new(code, error.to_string()).with_detail(detail)
    }
}

impl From<BackendError> for ErrorObject
{
    fn from(error: BackendError) -> Self
    {
        Self::from(&error)
    }
}
