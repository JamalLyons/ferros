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
//! - [`breakpoint`], [`frame`], [`variable`], [`async_task`]: the other core object shapes.
//! - [`payloads`]: every other response and event payload.
//! - [`failure_report`]: the record of one test run, bounded in size.
//! - [`notice`]: the `notices` list, the warnings that go with a message.
//! - [`params`]: the structured request arguments commands take in place of their CLI
//!   argument string.
//! - [`open`]: how the client types read a value or field this build does not know.
//! - [`hex`]: address and frame-id encoding (`0x`-prefixed lowercase hex, never padded).
//! - [`dap`]: the Debug Adapter Protocol messages of `ferros dap`, a separate protocol
//!   with its own framing and field names (not contract v1).
//!
//! ## Versioning
//!
//! Every envelope carries `"version": 1`. New fields and new string values in responses and
//! events keep the version, and these types read both (see [`open`]); a removal, rename or
//! change of meaning increments [`PROTOCOL_VERSION`]. The golden JSON tests in this crate
//! pin every field name.
//!
//! ## Example
//!
//! A front end turns each [`ferros_controller::ControllerEvent`] into a contract v1
//! [`Event`] line. Here the controller drives the scripted mock backend (the
//! `ferros-controller` `test-util` feature) through a launch and a run to exit:
//!
//! ```
//! use ferros_controller::mock::{MockBackend, MockObjectFormat, MockStop};
//! use ferros_controller::{Controller, ControllerOptions, LaunchSpec, ResumeMode, Session, StopEvent, Target};
//! use ferros_protocol::{Event, EventData, Message};
//!
//! let mock = MockBackend::new();
//! mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
//! let session = Session::new(Box::new(mock), MockObjectFormat::shared());
//! let controller = Controller::spawn(session, ControllerOptions::default()).unwrap();
//! controller.start(Target::Launch(LaunchSpec::new("/bin/prog"))).unwrap();
//! controller.resume(ResumeMode::Continue).unwrap();
//!
//! let mut lines = Vec::new();
//! while let Some(event) = controller.next_event(None).unwrap() {
//!     let exited = matches!(event, ferros_controller::ControllerEvent::Exited(_));
//!     if let Some(data) = EventData::from_controller(&event) {
//!         lines.push(Message::from(Event::new(data)).to_line());
//!     }
//!     if exited {
//!         break;
//!     }
//! }
//! assert_eq!(lines, [
//!     r#"{"version":1,"kind":"event","event":"continued","data":{"all_threads":true,"thread_id":null}}"#,
//!     r#"{"version":1,"kind":"event","event":"exited","data":{"reason":"exited","exit_code":0,"signal":null}}"#,
//! ]);
//! assert!(matches!(Message::from_line(&lines[1]), Ok(Message::Event(_))));
//! ```

#![warn(missing_docs)]
// A debugger must not take its target down with it: return errors instead. Tests may
// still unwrap and panic, since a failed test is the point.
#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::panic))]
#![forbid(unsafe_code)]
#![allow(
    clippy::large_stack_arrays,
    reason = "serde's `Deserialize` derive emits a `FIELDS: &[&str]` table per struct, inside the macro expansion"
)]

pub mod agent;
pub mod async_task;
pub mod breakpoint;
pub mod dap;
pub mod disassembly;
pub mod envelope;
pub mod error;
pub mod failure_report;
pub mod frame;
pub mod hex;
pub mod notice;
pub mod open;
pub mod params;
pub mod payloads;
pub mod stop;
pub mod variable;
pub mod watchpoint;

#[cfg(test)]
mod tests;

pub use async_task::{
    AsyncBacktrace, AsyncFrame, AsyncTask, AsyncTaskChains, AsyncTaskGroup, AsyncTaskState, AsyncTasksList, CoroutineState,
    TaskFuture,
};
pub use breakpoint::{Breakpoint, BreakpointLocation, BreakpointSite, HitCondition};
pub use disassembly::{Disassembly, Instruction};
pub use envelope::{
    ErrorEnvelope, ErrorKind, Event, EventData, EventKind, Message, Request, RequestArgs, RequestId, Response, ResponseData,
    ResponseKind,
};
pub use error::{ErrorCode, ErrorDetail, ErrorObject};
pub use failure_report::{BlockedThread, ErrorFrame, ErrorPropagation, FailureReport, TestOutcome};
pub use frame::{Frame, FrameKind, FrameLocation, FrameOrigin, FrameStatus, SymbolLanguage, SymbolSource};
pub use hex::{HexAddress, HexFrameId};
pub use notice::{Notice, NoticeCode};
pub use stop::{FaultCause, FaultKind, PropagatedError, SourcePosition, Stop, StopBundle, StopReason};
pub use variable::{Variable, VariableScope};
pub use watchpoint::{Watchpoint, WatchpointDeleted, WatchpointHit, WatchpointsList};

/// The JSON contract version every envelope carries in its `version` field.
pub const PROTOCOL_VERSION: u32 = 1;
