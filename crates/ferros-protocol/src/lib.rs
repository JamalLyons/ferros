//! # ferros-protocol
//!
//! JSON contract v1 between the Ferros engine and machine front ends (`--json` lines, the
//! JSON-RPC loop, and the types the DAP server builds on). The contract is specified in
//! `docs/design/interface-layer.md` ("JSON Contract v1"); this crate is its serde form.
//!
//! Every type here is OS-neutral and format-neutral: it is built from `ferros-core` types
//! (`StopEvent`, `LogicalBreakpoint`, `StackFrame`, `DebuggerError`, controller events) and
//! holds only plain data, so any front end on any platform serializes the same JSON.
//!
//! ## Layout
//!
//! - [`envelope`]: the line-level messages ([`Request`], [`Response`], [`Event`],
//!   [`ErrorEnvelope`], [`Message`]), each tagged with [`PROTOCOL_VERSION`].
//! - [`stop`]: the `stop` object built from a `StopEvent`.
//! - [`error`]: the `error` object and its stable [`ErrorCode`]s.
//! - [`breakpoint`], [`frame`], [`variable`]: the other core object shapes.
//! - [`payloads`]: every other response and event payload.
//! - [`hex`]: address and frame-id encoding (`0x`-prefixed lowercase hex, never padded).
//! - [`dap`]: the Debug Adapter Protocol messages of `ferros dap`, a separate protocol
//!   with its own framing and field names (not contract v1).
//!
//! ## Versioning
//!
//! Every envelope carries `"version": 1`. Additive optional fields keep the version;
//! a removal, rename or change of meaning increments [`PROTOCOL_VERSION`]. The golden JSON
//! tests in this crate pin every field name.

#![warn(missing_docs)]
#![forbid(unsafe_code)]
// serde's `Deserialize` derive emits a `FIELDS: &[&str]` table per struct; a struct of
// four or more fields trips this lint inside the macro expansion, not in code here.
#![allow(clippy::large_stack_arrays)]

pub mod breakpoint;
pub mod dap;
pub mod envelope;
pub mod error;
pub mod frame;
pub mod hex;
pub mod payloads;
pub mod stop;
pub mod variable;

#[cfg(test)]
mod tests;

pub use breakpoint::{Breakpoint, BreakpointLocation, BreakpointSite, HitCondition};
pub use envelope::{
    ErrorEnvelope, ErrorKind, Event, EventData, EventKind, Message, Request, RequestArgs, RequestId, Response, ResponseData,
    ResponseKind,
};
pub use error::{ErrorCode, ErrorDetail, ErrorObject};
pub use frame::{Frame, FrameKind, FrameLocation, FrameStatus, SymbolLanguage, SymbolSource};
pub use hex::{HexAddress, HexFrameId};
pub use stop::{FaultKind, SourcePosition, Stop, StopReason};
pub use variable::{Variable, VariableScope};

/// The JSON contract version every envelope carries in its `version` field.
pub const PROTOCOL_VERSION: u32 = 1;
