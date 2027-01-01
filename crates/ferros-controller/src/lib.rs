//! # Controller: one thread that owns the [`Session`]
//!
//! A front end (the command loop, and later a TUI, JSON or DAP server) does not hold a
//! [`Session`]. It holds a [`Controller`], a handle to a worker thread that owns the
//! session and is the only thread that ever calls it, as the
//! [backend threading rules](ferros_core::backend#threading) require. The handle sends
//! [`Request`]s and gets one [`Response`] for each; the worker publishes what the
//! target does on its own as [`ControllerEvent`]s.
//!
//! ```text
//!  front end                         worker thread ("ferros-controller")
//!  ---------                         -----------------------------------
//!  Controller::resume  --Request-->  Session::resume ... publishes Continued
//!                      <-Response--
//!  Controller::next_event <-------   Session::wait(slice), slice after slice;
//!  Interrupter::interrupt --Req-->     requests are served between slices
//!                                    publishes Stopped or Exited
//! ```
//!
//! Concurrency is plain [`std::thread`] and [`std::sync::mpsc`]; there is no async runtime.
//!
//! ## Policy kept here
//!
//! - **Target**: how the process was obtained ([`Target`]); [`Request::Relaunch`] starts a
//!   launched program again.
//! - **At entry**: whether a launched process is at its initial stop and has never run
//!   ([`Status::at_entry`]); never for an attached one.
//! - **Signals on continue**: [`ResumeMode::Continue`] passes a held signal back to the
//!   program, except the ones in [`ControllerOptions::suppress_on_continue`]. The
//!   numbers are data from the platform; this crate names none. A signal the session
//!   passes on without a stop ([`Request::SetSignalPass`]) never gets here: no event is
//!   published for it.
//! - **Inspection**: front ends read and edit the stopped program only through typed
//!   requests (breakpoints, threads, frames, registers, memory, images, values, async
//!   tasks, stop details), so the worker can check what each does and a wire protocol can build each
//!   from a message. The payloads are in `controller/inspect.rs`.
//! - **Selected frame at a stop**: before it publishes a [`ControllerEvent::Stopped`], the
//!   worker selects the frame of the function that stop's position names (the position
//!   [`Request::StopDetails`] answers), with
//!   [`Session::select_frame_at`](ferros_core::session::Session::select_frame_at). In
//!   optimized code frame `0` is often an inlined callee; the front end's stop banner and
//!   its `locals` and `print` then read the same frame. [`Status::selected_frame`] is that
//!   index; backtraces still list every frame from `0`.
//! - **Waiting**: while the program runs, the worker waits in slices of
//!   [`ControllerOptions::wait_slice`] and serves requests between them, so an
//!   [`Interrupter`] on any thread can stop the program.
//! - **Deadlines**: a run can have a time limit ([`Request::ResumeWithDeadline`],
//!   [`Controller::run_until_stop_or_deadline`]). The worker interrupts a program that still
//!   runs when it passes, once, and publishes that stop as [`ControllerEvent::TimedOut`]. Any
//!   other stop or exit, and an interrupt a caller asked for, is published as without a
//!   limit. The worker keeps the limit itself, between its waits, so there is no timer thread,
//!   and the limit goes with the run: it cannot stop a later one. Any [`ResumeMode`] can have
//!   one: a step over a call that blocks hangs as a continue does. [`Request::RunTo`] has none
//!   (set a breakpoint and continue instead), nor do the requests that answer once they are
//!   done, such as launching, attaching and killing.
//! - **Breakpoint edits while running**: adding, removing, enabling or disabling a
//!   breakpoint, or what is done at a panic or an error, interrupts a running continue, applies the change and resumes;
//!   [`Request::EditBreakpoints`] applies several under one interrupt. That
//!   internal stop and its resume are not published. A real stop or exit that arrives
//!   instead is published, and the program is not resumed. An interrupt already
//!   outstanding is not issued again. An edit during a source step or an instruction
//!   step does not interrupt: it is applied when that step's stop arrives, before the
//!   stop is published. Queued edits are applied only as a contiguous run at the front
//!   of the queue, so a later edit is not served ahead of an earlier request.
//! - **Errors passed up with `?`**: [`Requester::set_error_catch`] stops at each one or records
//!   it, and is applied as a breakpoint edit is. A recording is the session's;
//!   [`Requester::error_chains`] copies a page of it, in any state. It outlives the program,
//!   until the next one runs or is launched.
//! - **Notices**: warnings that go with a message instead of failing it ([`Notice`]): about
//!   the process ([`Requester::process_notices`]), a stop ([`StopDetails::notices`]) or a
//!   frame's variables ([`Requester::frame_notices`]).
//!
//! ## Events
//!
//! [`Controller::start`](Requester::start) and [`Controller::relaunch`](Requester::relaunch) publish nothing: when they return,
//! the process is stopped (a launch at entry, [`Status::at_entry`]) and the event queue holds no
//! [`ControllerEvent::Stopped`] for that stop. A front end sets its breakpoints and
//! resumes; it does not wait for an event first, which would never come. Every
//! successful resume publishes [`ControllerEvent::Continued`]. The worker then
//! publishes one of [`ControllerEvent::Stopped`], [`ControllerEvent::Exited`],
//! [`ControllerEvent::TimedOut`] (only for a run with a deadline),
//! [`ControllerEvent::WaitStopped`] or [`ControllerEvent::WaitFailed`] for that run,
//! unless a [`Request::Kill`] ends it first.
//! A [`Request::Kill`] always publishes its own [`ControllerEvent::Exited`]. Events stay queued until the handle reads them; a front end
//! that only cares about the next run can [`drain_events`](Controller::drain_events)
//! before it resumes. Queued [`ControllerEvent::Output`] memory is bounded by
//! [`ControllerOptions::max_queued_output_bytes`] (default [`DEFAULT_MAX_QUEUED_OUTPUT_BYTES`],
//! approximate total memory counting [`OUTPUT_EVENT_OVERHEAD`] per queued `Output` event
//! plus its text bytes): consecutive chunks on the same stream are coalesced, and when new
//! output would exceed the bound, the oldest queued output is dropped and replaced in-place
//! by a [`ControllerEvent::OutputDropped`] marker (merged with any adjacent marker), while
//! [`Controller::dropped_output_bytes`] tracks total dropped text bytes. Lifecycle events
//! ([`ControllerEvent::Continued`], [`ControllerEvent::Stopped`],
//! [`ControllerEvent::Exited`], [`ControllerEvent::WaitFailed`],
//! [`ControllerEvent::WaitStopped`]) and drop markers are never
//! dropped and keep their relative order.
//!
//! ## Captured output
//!
//! A controller made with [`Controller::spawn_capturing`] publishes what a launched
//! program writes to stdout and stderr as [`ControllerEvent::Output`], on the same
//! channel. It drains both streams before it publishes that process's
//! [`ControllerEvent::Exited`], and settles the streams the platform can probe before a
//! [`ControllerEvent::Stopped`], so output written before a stop or exit arrives before
//! it unless it was dropped by the queue bound, in which case a
//! [`ControllerEvent::OutputDropped`] marker sits where it was;
//! each wait is bounded by [`ControllerOptions::output_drain_timeout`]. The platform
//! makes the OS endpoints; `stdio.rs` has the details.
//!
//! When the platform connects the program to a terminal ([`CapturedInput`], a
//! pseudo-terminal), [`Requester::write_input`] writes what the program reads from its
//! stdin, without blocking.
//!
//! ## Shutdown
//!
//! Dropping the [`Controller`] releases the process as [`Request::Release`] does (a
//! launched process is killed, a stopped attached one is detached; a running attached
//! one is left to the session's drop, which interrupts and detaches it), then ends and
//! joins the worker. [`Interrupter`]s that outlive the handle report an error.
//! [`Requester::shutdown`] does the same from another thread (a signal watcher) while the
//! thread that holds the [`Controller`] is blocked.
//!
//! ## Example
//!
//! ```
//! use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
//! use ferros_core::backend::mock::MockBackend;
//! use ferros_core::objfile::mock::MockObjectFormat;
//! use ferros_core::{LaunchSpec, Session, StopEvent};
//!
//! let mock = MockBackend::new();
//! mock.script(ferros_core::backend::mock::MockStop::new(
//!     StopEvent::Exited { code: 0 },
//! ));
//! let session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
//! let controller = Controller::spawn(session, ControllerOptions::default()).unwrap();
//! controller
//!     .start(Target::Launch(LaunchSpec::new("/bin/prog")))
//!     .unwrap();
//! controller.resume(ResumeMode::Continue).unwrap();
//! assert!(matches!(
//!     controller.next_event(None),
//!     Ok(Some(ControllerEvent::Continued { thread: None }))
//! ));
//! assert!(matches!(
//!     controller.next_event(None),
//!     Ok(Some(ControllerEvent::Exited(StopEvent::Exited { code: 0 })))
//! ));
//! ```
//!
//! ### Using only this crate (no manual event loop)
//!
//! Every type the API names is importable from `ferros_controller`. With the `test-util`
//! feature, the `mock` module adds a scripted backend, so an embedder's tests need no direct
//! `ferros_core` import either. [`Controller::continue_and_wait`] (and its step helpers)
//! drive a script without hand-rolling an event loop:
//!
//! ```
//! use ferros_controller::mock::{MockBackend, MockObjectFormat, MockStop, arm64_registers};
//! use ferros_controller::{
//!     Address, BreakpointLocation, Controller, ControllerOptions, LaunchSpec, Session, StopEvent,
//!     Target, ThreadId,
//! };
//!
//! let code = Address::new(0x1_0000_0000);
//! let mut registers = arm64_registers();
//! registers.pc = code;
//! let bp_addr = code + 8;
//! let mock = MockBackend::new()
//!     .with_thread(ThreadId::new(1), registers)
//!     .with_region(code, "r-x", vec![0; 0x40]);
//! mock.script(MockStop::new(StopEvent::Breakpoint {
//!     thread: ThreadId::new(1),
//!     pc: bp_addr,
//! }));
//! let session = Session::new(Box::new(mock), MockObjectFormat::shared());
//! let controller = Controller::spawn(session, ControllerOptions::default()).unwrap();
//! controller
//!     .start(Target::Launch(LaunchSpec::new("/bin/prog")))
//!     .unwrap();
//!
//! let breakpoint = controller
//!     .set_breakpoint(BreakpointLocation::Address(bp_addr))
//!     .unwrap();
//! assert_eq!(breakpoint.sites[0].address, bp_addr);
//!
//! let stop = controller.continue_and_wait(None).unwrap();
//! assert_eq!(
//!     stop,
//!     Some(StopEvent::Breakpoint {
//!         thread: ThreadId::new(1),
//!         pc: bp_addr,
//!     })
//! );
//! // The mock image has no debug information, so the frame has no variables.
//! assert_eq!(controller.locals().unwrap(), Vec::new());
//! ```
//!
//! ## Core types in this API
//!
//! The controller's requests, responses and events carry `ferros-core` types. They are
//! re-exported at this crate's root, so a front end can name them from
//! `ferros_controller` without depending on `ferros_core`. These are the ones its API exposes, by
//! where they appear (each list is matched by a test in `ferros-tests`, which keeps the
//! CLI's `ferros_core` imports within it):
//!
//! <!-- core-types:start -->
//! - Spawning and errors: `Session`, `RecordingBackend`, `DebuggerError`, `Result`, `BackendError`.
//! - Targets ([`Target::Launch`]): `LaunchSpec`, `StdioSpec`, `Environment`,
//!   `ProcessGroup`, `ProcessId`, `DetachMode`.
//! - Status and stops: `SessionState`, `ProcessOwnership`, `StopEvent`, `FaultKind`, `FaultCause`,
//!   `ThreadId`, `SourcePosition`.
//! - Breakpoints: `BreakpointLocation`, `BreakpointSite`, `BreakpointHit`, `HitCondition`,
//!   `LogicalBreakpoint`, `LogicalBreakpointId`, `LogpointMessage`, `LogCollect`,
//!   `LogpointReport`, `LogSeries`, `LogRun`, `LogSample`, `MAX_COLLECT_DISTINCT`,
//!   `MAX_COLLECT_RUNS`, `MAX_COLLECT_SAMPLES`, `ResolvedLocation`, `ValueCondition`,
//!   `CompareOp`, `LogMessage`.
//! - Errors passed up with `?` ([`Request::SetErrorCatch`], [`Request::ErrorChains`],
//!   [`StopDetails::error`]): `ErrorCatchMode`, `ErrorCatchStatus`, `ErrorRecording`, `OwnCode`,
//!   `ErrorPropagation`, `ErrorChain`,
//!   `ErrorChainFrame`, `ErrorLocal`, `FrameKey`, `FrameScopeId`, `MAX_ERROR_SITES`, `MAX_ERROR_HITS`,
//!   `MAX_ERROR_CHAIN_FRAMES`, `MAX_ERROR_LOCALS`.
//! - Frames, registers and memory: `StackFrame`, `StackTrace`, `FrameId`, `FrameKind`, `FrameOrigin`,
//!   `FrameRegisters`, `Registers`, `Architecture`, `Address`, `MemoryPermissions`,
//!   `MemoryRegion`, `MemoryRegionId`.
//! - Disassembly ([`Request::Disassemble`]): `DisassembledInstruction`, and
//!   `MAX_DISASSEMBLY` (the most instructions one request decodes).
//! - Stepping: `StepFilter` ([`Request::SetStepFilter`]).
//! - Source paths ([`ControllerOptions::source_maps`]): `SourceMap`, `SourcePrefix`,
//!   `SourceMapFinder`.
//! - Symbols ([`Request::Symbolicate`]): `Symbolication`, `SymbolFrame`; source files and
//!   functions ([`Request::SourceFiles`], [`Request::Functions`]): `SourceFile`,
//!   `FunctionSymbol`.
//! - Images: `LoadedImage`, `ImageRole`, `BuildIdentity`.
//! - Watchpoints ([`Request::SetWatchpoint`]): `Watchpoint`, `WatchpointId`, `WatchpointHit`,
//!   `WatchAccess`, `FormattedValue`.
//! - Values: `Path`, `PathError`, `ValueHandle`, `ValueNode`, `ValueChildren`, `ChildKind`,
//!   `FormatOptions`, and `MAX_PAGE` (the most children one [`Request::ExpandValue`]
//!   returns); `Query` and `QueryValue` ([`ReadRequest::Query`]).
//! - Async tasks ([`Request::AsyncTasks`], [`Request::AsyncBacktrace`],
//!   [`Request::AsyncFrameVariables`]): `AsyncTasks`, `AsyncTask`, `AsyncTaskState`,
//!   `TaskFuture`, `AsyncFrame`, `AsyncFrameVariables`, `CoroutineState`, `SourceLocation`.
//! - Diagnostics (`ferros report`): `DiagnosticReport`, `FerrosInfo`, `SystemInfo`,
//!   `ToolsInfo`, `TargetInfo`, `ReportCheck`, `CheckStatus`, `REPORT_TYPE`,
//!   `REPORT_SCHEMA_VERSION`, `NEW_ISSUE_URL`.
//!
//! All of these but `RecordingBackend` (behind `ferros-core`'s `record` feature) are
//! re-exported here.
//! <!-- core-types:end -->
//!
//! ## Crate layout
//!
//! - `types.rs`: options, targets, requests, responses and events (the data a front end
//!   exchanges with the worker).
//! - `handle.rs`: [`Controller`], [`Interrupter`] and [`Requester`], which send requests.
//! - `worker.rs`: the worker thread that owns the session. `breakpoints.rs` applies
//!   breakpoint edits while running, `deadline.rs` keeps the time limit of a run, `inspect.rs` holds inspection payloads, `notices.rs`
//!   the warnings that go with a message, `events.rs` is the bounded event channel and
//!   `stdio.rs` reads captured output.
//!
//! The capture traits a platform implements ([`StdioCapture`], [`StreamProbe`],
//! [`OutputHandoff`], [`CapturedStream`], [`CapturedInput`], [`CaptureEndpoints`]) live in `ferros_core::backend`, so a platform
//! crate never depends on this one; they are re-exported here.

#![warn(missing_docs)]
// A debugger must not take its target down with it: return errors instead. Tests may
// still unwrap and panic, since a failed test is the point.
#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::panic))]
#![forbid(unsafe_code)]
#![allow(
    clippy::large_stack_arrays,
    reason = "the derived `Debug` of a struct with many fields (`Status`) builds its field table on the stack, inside the \
              macro expansion"
)]

mod breakpoints;
mod deadline;
mod events;
mod handle;
mod inspect;
#[cfg(any(test, feature = "test-util"))]
pub mod mock;
mod notices;
mod observe;
mod stdio;
mod types;
mod worker;

pub use ferros_core::backend::{CaptureEndpoints, CapturedInput, CapturedStream, OutputHandoff, StdioCapture, StreamProbe};
// The `ferros-core` types this crate's requests, responses and events carry, so an
// embedder needs no direct `ferros_core` import (#651). Kept in step with the "Core types
// in this API" list above.
pub use ferros_core::values::{Query, QueryValue};
pub use ferros_core::{
    Address, Architecture, AsyncFrame, AsyncFrameVariables, AsyncTask, AsyncTaskState, AsyncTasks, BackendError,
    BreakpointHit, BreakpointLocation, BreakpointSite, BuildIdentity, CheckStatus, ChildKind, CompareOp, CoroutineState,
    DebuggerError, DetachMode, DiagnosticReport, DisassembledInstruction, Environment, ErrorCatchMode, ErrorCatchStatus,
    ErrorChain, ErrorChainFrame, ErrorLocal, ErrorPropagation, ErrorRecording, FaultCause, FaultKind, FerrosInfo,
    FormatOptions, FormattedValue, FrameId, FrameKey, FrameKind, FrameOrigin, FrameRegisters, FrameScopeId, FunctionSymbol,
    HitCondition, ImageRole, LaunchSpec, LoadedImage, LogCollect, LogMessage, LogRun, LogSample, LogSeries,
    LogicalBreakpoint, LogicalBreakpointId, LogpointMessage, LogpointReport, MAX_COLLECT_DISTINCT, MAX_COLLECT_RUNS,
    MAX_COLLECT_SAMPLES, MAX_DISASSEMBLY, MAX_ERROR_CHAIN_FRAMES, MAX_ERROR_HITS, MAX_ERROR_LOCALS, MAX_ERROR_SITES,
    MAX_PAGE, MemoryPermissions, MemoryRegion, MemoryRegionId, NEW_ISSUE_URL, OwnCode, Path, PathError, ProcessGroup,
    ProcessId, ProcessOwnership, REPORT_SCHEMA_VERSION, REPORT_TYPE, Registers, ReportCheck, ResolvedLocation, Result,
    Session, SessionState, SourceFile, SourceLocation, SourceMap, SourceMapFinder, SourcePosition, SourcePrefix, StackFrame,
    StackTrace, StdioSpec, StepFilter, StopEvent, SymbolFrame, Symbolication, SystemInfo, TargetInfo, TaskFuture, ThreadId,
    ToolsInfo, ValueChildren, ValueCondition, ValueHandle, ValueNode, WatchAccess, Watchpoint, WatchpointHit, WatchpointId,
};

pub use self::events::OUTPUT_EVENT_OVERHEAD;
use self::handle::Message;
pub use self::handle::{Controller, Interrupter, Requester};
pub use self::inspect::{Evaluation, NodeEvaluation, RenderedValue, StopDetails, ValueOrigin};
#[cfg(any(test, feature = "test-util"))]
pub use self::notices::NoticePlace;
pub use self::notices::{Notice, NoticeCode};
pub use self::observe::{
    DEFAULT_DELTA_CACHE_CAPACITY, DeltaChange, DeltaFallback, DeltaObservation, DeltaOutcome, MAX_DIFF_FIELDS, Pin, PinId,
    PinnedValue, StopDelta,
};
pub use self::stdio::{OUTPUT_DRAIN_TIMEOUT, Output, OutputStream};
#[cfg(any(test, feature = "test-util"))]
pub use self::types::SessionTask;
pub use self::types::{
    BreakpointEdits, BreakpointSpec, ControllerEvent, ControllerOptions, DEFAULT_DEADLINE_STOP_TIMEOUT,
    DEFAULT_MAX_QUEUED_OUTPUT_BYTES, DEFAULT_WAIT_SLICE, NamedThread, ReadRequest, Released, Request, Response, ResumeMode,
    RunOutcome, Stamped, Status, StepEditPolicy, Target, ThreadInfo,
};
