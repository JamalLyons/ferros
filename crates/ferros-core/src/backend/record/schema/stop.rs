//! Serializable stop-event and backend-error types for backend traces.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::backend::{BackendError, FaultCause, FaultKind, StopEvent};
use crate::types::{Address, ThreadId};

/// Serializable representation of [`FaultKind`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceFaultKind
{
    /// Invalid or unpermitted memory access.
    MemoryAccess,
    /// Illegal instruction.
    IllegalInstruction,
    /// Arithmetic trap.
    Arithmetic,
    /// Unclassified synchronous fault.
    Other,
}

impl From<FaultKind> for TraceFaultKind
{
    fn from(kind: FaultKind) -> Self
    {
        match kind {
            FaultKind::MemoryAccess => Self::MemoryAccess,
            FaultKind::IllegalInstruction => Self::IllegalInstruction,
            FaultKind::Arithmetic => Self::Arithmetic,
            FaultKind::Other => Self::Other,
        }
    }
}

/// Serializable representation of [`FaultCause`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TraceFaultCause
{
    /// No memory at the address.
    Unmapped,
    /// Memory that does not allow the access.
    NotPermitted,
    /// An address that is not aligned as the instruction needs.
    Misaligned,
}

impl From<FaultCause> for TraceFaultCause
{
    fn from(cause: FaultCause) -> Self
    {
        match cause {
            FaultCause::Unmapped => Self::Unmapped,
            FaultCause::NotPermitted => Self::NotPermitted,
            FaultCause::Misaligned => Self::Misaligned,
        }
    }
}

impl From<TraceFaultCause> for FaultCause
{
    fn from(cause: TraceFaultCause) -> Self
    {
        match cause {
            TraceFaultCause::Unmapped => Self::Unmapped,
            TraceFaultCause::NotPermitted => Self::NotPermitted,
            TraceFaultCause::Misaligned => Self::Misaligned,
        }
    }
}

impl From<TraceFaultKind> for FaultKind
{
    fn from(kind: TraceFaultKind) -> Self
    {
        match kind {
            TraceFaultKind::MemoryAccess => Self::MemoryAccess,
            TraceFaultKind::IllegalInstruction => Self::IllegalInstruction,
            TraceFaultKind::Arithmetic => Self::Arithmetic,
            TraceFaultKind::Other => Self::Other,
        }
    }
}

/// Serializable representation of [`StopEvent`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum TraceStopEvent
{
    /// Software breakpoint trap.
    Breakpoint
    {
        /// Thread that hit the trap.
        thread: u64,
        /// Raw program counter reported by the backend.
        pc: u64,
    },
    /// Panic entry trap.
    Panic
    {
        /// Thread that panicked.
        thread: u64,
        /// Trap address at the panic entry.
        pc: u64,
        /// Decoded panic message, if available.
        message: Option<String>,
    },
    /// An error passed up with `?`.
    ErrorPropagated
    {
        /// Thread that passed it up.
        thread: u64,
        /// Address it stopped at.
        pc: u64,
        /// The error as text, if available.
        error: Option<String>,
    },
    /// Single-step completed.
    SingleStep
    {
        /// Thread that completed the step.
        thread: u64,
    },
    /// Hardware watchpoint hit.
    Watchpoint
    {
        /// Thread that made the access.
        thread: u64,
        /// Data address of the access.
        address: u64,
    },
    /// Held signal stop.
    Signal
    {
        /// Thread receiving the signal.
        thread: u64,
        /// Signal number.
        signal: i32,
    },
    /// Synchronous fault.
    Fault
    {
        /// Thread that faulted.
        thread: u64,
        /// Portable fault category.
        kind: TraceFaultKind,
        /// Raw diagnostic detail.
        detail: String,
        /// Address the program tried to use, if the hardware reported one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        address: Option<u64>,
        /// Why the access failed, if known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<TraceFaultCause>,
        /// The thread ran out of stack.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        stack_overflow: bool,
    },
    /// Stop caused by `interrupt`.
    Interrupted
    {
        /// Thread chosen to report the stop, if any.
        thread: Option<u64>,
    },
    /// The process replaced its program.
    Exec
    {
        /// The new program's only thread.
        thread: u64,
        /// Path of the new program, if known.
        program: Option<PathBuf>,
    },
    /// Process exited normally.
    Exited
    {
        /// Exit status code.
        code: i32,
    },
    /// Process terminated by a signal.
    Killed
    {
        /// Terminating signal number.
        signal: i32,
        /// What the platform knows beyond the signal, if anything.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// Any other stop reason.
    Other
    {
        /// Related thread, if any.
        thread: Option<u64>,
        /// Raw stop reason text.
        reason: String,
    },
}

impl From<&StopEvent> for TraceStopEvent
{
    fn from(event: &StopEvent) -> Self
    {
        match event {
            StopEvent::Breakpoint { thread, pc } => Self::Breakpoint {
                thread: thread.raw(),
                pc: pc.value(),
            },
            StopEvent::Panic { thread, pc, message } => Self::Panic {
                thread: thread.raw(),
                pc: pc.value(),
                message: message.clone(),
            },
            StopEvent::ErrorPropagated { thread, pc, error } => Self::ErrorPropagated {
                thread: thread.raw(),
                pc: pc.value(),
                error: error.clone(),
            },
            StopEvent::SingleStep { thread } => Self::SingleStep { thread: thread.raw() },
            StopEvent::Watchpoint { thread, address } => Self::Watchpoint {
                thread: thread.raw(),
                address: address.value(),
            },
            StopEvent::Signal { thread, signal } => Self::Signal {
                thread: thread.raw(),
                signal: *signal,
            },
            StopEvent::Fault {
                thread,
                kind,
                detail,
                address,
                cause,
                stack_overflow,
            } => Self::Fault {
                thread: thread.raw(),
                kind: (*kind).into(),
                detail: detail.clone(),
                address: address.map(|address| address.value()),
                cause: cause.map(Into::into),
                stack_overflow: *stack_overflow,
            },
            StopEvent::Interrupted { thread } => Self::Interrupted {
                thread: thread.map(|id| id.raw()),
            },
            StopEvent::Exec { thread, program } => Self::Exec {
                thread: thread.raw(),
                program: program.clone(),
            },
            StopEvent::Exited { code } => Self::Exited { code: *code },
            StopEvent::Killed { signal, detail } => Self::Killed {
                signal: *signal,
                detail: detail.clone(),
            },
            StopEvent::Other { thread, reason } => Self::Other {
                thread: thread.map(|id| id.raw()),
                reason: reason.clone(),
            },
        }
    }
}

impl From<TraceStopEvent> for StopEvent
{
    fn from(event: TraceStopEvent) -> Self
    {
        match event {
            TraceStopEvent::Breakpoint { thread, pc } => Self::Breakpoint {
                thread: ThreadId::new(thread),
                pc: Address::new(pc),
            },
            TraceStopEvent::Panic { thread, pc, message } => Self::Panic {
                thread: ThreadId::new(thread),
                pc: Address::new(pc),
                message,
            },
            TraceStopEvent::ErrorPropagated { thread, pc, error } => Self::ErrorPropagated {
                thread: ThreadId::new(thread),
                pc: Address::new(pc),
                error,
            },
            TraceStopEvent::SingleStep { thread } => Self::SingleStep {
                thread: ThreadId::new(thread),
            },
            TraceStopEvent::Watchpoint { thread, address } => Self::Watchpoint {
                thread: ThreadId::new(thread),
                address: Address::new(address),
            },
            TraceStopEvent::Signal { thread, signal } => Self::Signal {
                thread: ThreadId::new(thread),
                signal,
            },
            TraceStopEvent::Fault {
                thread,
                kind,
                detail,
                address,
                cause,
                stack_overflow,
            } => Self::Fault {
                thread: ThreadId::new(thread),
                kind: kind.into(),
                detail,
                address: address.map(Address::new),
                cause: cause.map(Into::into),
                stack_overflow,
            },
            TraceStopEvent::Interrupted { thread } => Self::Interrupted {
                thread: thread.map(ThreadId::new),
            },
            TraceStopEvent::Exec { thread, program } => Self::Exec {
                thread: ThreadId::new(thread),
                program,
            },
            TraceStopEvent::Exited { code } => Self::Exited { code },
            TraceStopEvent::Killed { signal, detail } => Self::Killed { signal, detail },
            TraceStopEvent::Other { thread, reason } => Self::Other {
                thread: thread.map(ThreadId::new),
                reason,
            },
        }
    }
}

/// Serializable representation of [`BackendError`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TraceBackendError
{
    /// [`BackendError::NotFound`].
    NotFound
    {
        /// Error detail.
        message: String,
    },
    /// [`BackendError::PermissionDenied`].
    PermissionDenied
    {
        /// Error detail.
        message: String,
    },
    /// [`BackendError::InvalidState`].
    InvalidState
    {
        /// Error detail.
        message: String,
    },
    /// [`BackendError::StopPending`].
    StopPending,
    /// [`BackendError::Unsupported`].
    Unsupported
    {
        /// Error detail.
        message: String,
    },
    /// [`BackendError::DetachCleanup`].
    DetachCleanup
    {
        /// Error detail.
        message: String,
    },
    /// [`BackendError::KillCleanup`].
    KillCleanup
    {
        /// Error detail.
        message: String,
    },
    /// [`BackendError::Os`].
    Os
    {
        /// Raw OS error code.
        code: i64,
        /// Human-readable message.
        message: String,
    },
}

impl From<&BackendError> for TraceBackendError
{
    fn from(err: &BackendError) -> Self
    {
        match err {
            BackendError::NotFound(message) => Self::NotFound {
                message: message.clone(),
            },
            BackendError::PermissionDenied(message) => Self::PermissionDenied {
                message: message.clone(),
            },
            BackendError::InvalidState(message) => Self::InvalidState {
                message: message.clone(),
            },
            BackendError::StopPending => Self::StopPending,
            BackendError::Unsupported(message) => Self::Unsupported {
                message: message.clone(),
            },
            BackendError::DetachCleanup(message) => Self::DetachCleanup {
                message: message.clone(),
            },
            BackendError::KillCleanup(message) => Self::KillCleanup {
                message: message.clone(),
            },
            BackendError::Os { code, message } => Self::Os {
                code: *code,
                message: message.clone(),
            },
        }
    }
}

impl From<TraceBackendError> for BackendError
{
    fn from(err: TraceBackendError) -> Self
    {
        match err {
            TraceBackendError::NotFound { message } => Self::NotFound(message),
            TraceBackendError::PermissionDenied { message } => Self::PermissionDenied(message),
            TraceBackendError::InvalidState { message } => Self::InvalidState(message),
            TraceBackendError::StopPending => Self::StopPending,
            TraceBackendError::Unsupported { message } => Self::Unsupported(message),
            TraceBackendError::DetachCleanup { message } => Self::DetachCleanup(message),
            TraceBackendError::KillCleanup { message } => Self::KillCleanup(message),
            TraceBackendError::Os { code, message } => Self::Os { code, message },
        }
    }
}
