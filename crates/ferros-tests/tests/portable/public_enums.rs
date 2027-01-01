//! The public error and protocol enums are `#[non_exhaustive]` (#653), so a variant added
//! later is not a breaking change for a crate that matches on them.
//!
//! Each test matches every current variant and then `_`. Outside the defining crate that
//! wildcard is required for a `#[non_exhaustive]` enum and unreachable for an exhaustive
//! one, so `deny(unreachable_patterns)` fails this file to compile if the attribute is
//! dropped. The same match also fails to compile if a removed duplicate variant
//! (`DebuggerError::ProcessNotFound`, `NoBreakpoint`, `Os`) comes back, because it does
//! not name it.
//!
//! Launches nothing and uses only the public API, so it needs no `harness::run`, no
//! fixture, no entitlement, and no macOS gate.

#![deny(unreachable_patterns)]
#![allow(
    clippy::match_like_matches_macro,
    reason = "the written-out `_` arm is what the unreachable_patterns check needs"
)]

use ferros_core::symbols::SourceLookupError;
use ferros_core::{BackendError, DebuggerError};
use ferros_protocol::{ErrorCode, ErrorObject, EventData, ResponseData, StopReason};

fn debugger_name(error: &DebuggerError) -> &'static str
{
    match error {
        DebuggerError::PermissionDenied(_) => "permission_denied",
        DebuggerError::InvalidArgument(_) => "invalid_argument",
        DebuggerError::NoDebugInfo { .. } => "no_debug_info",
        DebuggerError::ImageMapping { .. } => "image_mapping",
        DebuggerError::SymbolLoad { .. } => "symbol_load",
        DebuggerError::NotAttached => "not_attached",
        DebuggerError::NotStopped => "not_stopped",
        DebuggerError::BreakpointIdNotFound(_) => "breakpoint_id_not_found",
        DebuggerError::ResourceExhausted(_) => "resource_exhausted",
        DebuggerError::Io(_) => "io",
        DebuggerError::AlreadyAttached => "already_attached",
        DebuggerError::NotRunning => "not_running",
        DebuggerError::ThreadNotFound(_) => "thread_not_found",
        DebuggerError::NoThreadSelected => "no_thread_selected",
        DebuggerError::StaleHandle => "stale_handle",
        DebuggerError::FrameNotFound { .. } => "frame_not_found",
        DebuggerError::ControllerStopped => "controller_stopped",
        DebuggerError::Backend(_) => "backend",
        DebuggerError::SourceLookup(_) => "source_lookup",
        _ => "unknown",
    }
}

fn backend_name(error: &BackendError) -> &'static str
{
    match error {
        BackendError::NotFound(_) => "not_found",
        BackendError::PermissionDenied(_) => "permission_denied",
        BackendError::InvalidState(_) => "invalid_state",
        BackendError::StopPending => "stop_pending",
        BackendError::Unsupported(_) => "unsupported",
        BackendError::DetachCleanup(_) => "detach_cleanup",
        BackendError::KillCleanup(_) => "kill_cleanup",
        BackendError::Os { .. } => "os",
        _ => "unknown",
    }
}

fn lookup_name(error: &SourceLookupError) -> &'static str
{
    match error {
        SourceLookupError::InvalidLine { .. } => "invalid_line",
        SourceLookupError::UnknownFile { .. } => "unknown_file",
        SourceLookupError::AmbiguousFile { .. } => "ambiguous_file",
        SourceLookupError::NoCodeAtOrAfterLine { .. } => "no_code_at_or_after_line",
        SourceLookupError::NoCodeInEnclosingFunction { .. } => "no_code_in_enclosing_function",
        SourceLookupError::InvalidFunctionName { .. } => "invalid_function_name",
        SourceLookupError::UnknownFunction { .. } => "unknown_function",
        SourceLookupError::AmbiguousFunction { .. } => "ambiguous_function",
        SourceLookupError::DebugInfo(_) => "debug_info",
        _ => "unknown",
    }
}

fn stop_reason_name(reason: &StopReason) -> &'static str
{
    match reason {
        StopReason::Breakpoint => "breakpoint",
        StopReason::Panic => "panic",
        StopReason::SingleStep => "single_step",
        StopReason::Signal => "signal",
        StopReason::Fault => "fault",
        StopReason::Interrupted => "interrupted",
        StopReason::Exec => "exec",
        StopReason::ErrorPropagated => "error_propagated",
        StopReason::Exited => "exited",
        StopReason::Killed => "killed",
        StopReason::Other => "other",
        _ => "unknown",
    }
}

fn error_code_known(code: &ErrorCode) -> bool
{
    match code {
        ErrorCode::ParseError
        | ErrorCode::InvalidRequest
        | ErrorCode::UnknownCommand
        | ErrorCode::InvalidArgument
        | ErrorCode::UnsupportedVersion
        | ErrorCode::NotAttached
        | ErrorCode::NotStopped
        | ErrorCode::AlreadyAttached
        | ErrorCode::NotRunning
        | ErrorCode::ProcessNotFound
        | ErrorCode::NotFound
        | ErrorCode::ThreadNotFound
        | ErrorCode::NoThreadSelected
        | ErrorCode::BreakpointNotFound
        | ErrorCode::PermissionDenied
        | ErrorCode::SourceLookup
        | ErrorCode::NoDebugInfo
        | ErrorCode::ImageMapping
        | ErrorCode::SymbolLoad
        | ErrorCode::ResourceExhausted
        | ErrorCode::BackendUnsupported
        | ErrorCode::StopPending
        | ErrorCode::CleanupFailed
        | ErrorCode::OsError
        | ErrorCode::IoError
        | ErrorCode::InvalidState
        | ErrorCode::StaleHandle
        | ErrorCode::InternalError => true,
        _ => false,
    }
}

fn response_known(data: &ResponseData) -> bool
{
    match data {
        ResponseData::Stop(_)
        | ResponseData::Launched(_)
        | ResponseData::Status(_)
        | ResponseData::Quit(_)
        | ResponseData::Breakpoint(_)
        | ResponseData::BreakpointDeleted(_)
        | ResponseData::BreakpointToggled(_)
        | ResponseData::BreakpointsList(_)
        | ResponseData::Catch(_)
        | ResponseData::StepFilter(_)
        | ResponseData::Signals(_)
        | ResponseData::Registers(_)
        | ResponseData::Memory(_)
        | ResponseData::ThreadsList(_)
        | ResponseData::ThreadSelected(_)
        | ResponseData::Backtrace(_)
        | ResponseData::FrameSelected(_)
        | ResponseData::ImagesList(_)
        | ResponseData::Help(_)
        | ResponseData::Locals(_)
        | ResponseData::Print(_)
        | ResponseData::Globals(_)
        | ResponseData::ValueChildren(_) => true,
        _ => false,
    }
}

fn event_known(data: &EventData) -> bool
{
    match data {
        EventData::Launched(_)
        | EventData::Attached(_)
        | EventData::Stopped(_)
        | EventData::Continued(_)
        | EventData::Exited(_)
        | EventData::Output(_)
        | EventData::OutputDropped(_)
        | EventData::Breakpoint(_)
        | EventData::Log(_) => true,
        _ => false,
    }
}

#[test]
fn public_enums_need_a_wildcard_arm()
{
    assert_eq!(debugger_name(&DebuggerError::NotAttached), "not_attached");
    assert_eq!(backend_name(&BackendError::StopPending), "stop_pending");
    assert_eq!(lookup_name(&SourceLookupError::InvalidLine { line: 0 }), "invalid_line");
    assert_eq!(stop_reason_name(&StopReason::Killed), "killed");
    assert!(ErrorCode::ALL.iter().all(error_code_known));
    // Referenced so the two payload matches are compiled and checked.
    let _: [fn(&ResponseData) -> bool; 1] = [response_known];
    let _: [fn(&EventData) -> bool; 1] = [event_known];
}

/// The removed duplicates have one home each: a missing process and any other OS failure
/// are backend errors, and they keep their wire codes.
#[test]
fn backend_errors_carry_the_former_duplicates()
{
    let missing = DebuggerError::from(BackendError::NotFound("Process not found: PID 5".into()));
    assert!(matches!(missing, DebuggerError::Backend(BackendError::NotFound(_))));
    assert_eq!(ErrorObject::from(&missing).code, ErrorCode::NotFound);

    let os = DebuggerError::from(BackendError::Os {
        code: 5,
        message: "eio".into(),
    });
    let object = ErrorObject::from(&os);
    assert_eq!(object.code, ErrorCode::OsError);
    assert_eq!(object.detail.and_then(|detail| detail.os_code), Some(5));
}
