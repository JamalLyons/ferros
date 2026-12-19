//! Debug Adapter Protocol (DAP) types for `ferros dap`, written by hand (no external DAP
//! crate; owner decision 2 of `docs/design/interface-layer.md`).
//!
//! DAP is a separate protocol from JSON contract v1: messages are framed with a
//! `Content-Length` header (the framing lives in the `ferros` binary), carry a `seq`
//! number, and use DAP's own camelCase field names. These types cover what the server
//! speaks today; later tasks add the argument and body types of their requests next to
//! these.
//!
//! - [`message`]: the three message kinds ([`ProtocolMessage`]: [`Request`], [`Response`],
//!   [`Event`]).
//! - [`requests`]: arguments of the requests the server handles, and [`Capabilities`].
//! - [`events`]: event bodies, including the `StopEvent` to `stopped` mapping.
//! - [`breakpoints`]: breakpoint and execution-control arguments, their response bodies
//!   and the `breakpoint` event body; `exceptionInfo`.
//! - [`inspect`]: `stackTrace`, `scopes`, `variables` and `evaluate` arguments and
//!   response bodies.
//! - [`disassemble`]: `disassemble` arguments and response body.
//!
//! Only fields the server reads or writes are modelled. Unknown fields in a client's
//! arguments are ignored, as DAP requires (clients send their own launch configuration
//! keys, such as `type`, `request` and `name`).

pub mod breakpoints;
pub mod disassemble;
pub mod events;
pub mod inspect;
pub mod message;
pub mod requests;

#[cfg(test)]
mod tests;

pub use breakpoints::{
    Breakpoint, BreakpointEventBody, BreakpointEventReason, BreakpointMode, ContinueResponseBody, ExceptionBreakMode,
    ExceptionInfoArguments, ExceptionInfoResponseBody, FunctionBreakpoint, HARDWARE_BREAKPOINT_MODE, RUST_PANIC_FILTER,
    SetBreakpointsArguments, SetBreakpointsResponseBody, SetExceptionBreakpointsArguments, SetFunctionBreakpointsArguments,
    Source, SourceBreakpoint, ThreadArguments,
};
pub use disassemble::{
    DisassembleArguments, DisassembleResponseBody, DisassembledInstruction, DisassembledInstructionPresentationHint,
};
pub use events::{
    ContinuedEventBody, ExitedEventBody, OutputCategory, OutputEventBody, StoppedEventBody, StoppedReason, Thread,
    ThreadsResponseBody,
};
pub use inspect::{
    EvaluateArguments, EvaluateResponseBody, Scope, ScopesArguments, ScopesResponseBody, StackFrame,
    StackFramePresentationHint, StackTraceArguments, StackTraceResponseBody, Variable, VariablesArguments, VariablesFilter,
    VariablesResponseBody,
};
pub use message::{Event, ProtocolMessage, Request, Response};
pub use requests::{
    AttachArguments, Capabilities, DisconnectArguments, ExceptionBreakpointsFilter, InitializeArguments, LaunchArguments,
    TerminateArguments,
};
