//! # ferros-core
//!
//! Low-level debugging primitives and process control for Ferros.
//!
//! This crate provides the foundational debugging capabilities, including:
//! - Process attachment and control
//! - Register inspection and manipulation
//! - Memory reading and writing
//! - Software breakpoint management
//!
//! ## Platform Support
//!
//! ferros-core holds no OS-specific code and no `unsafe`: it does not depend on any
//! operating-system API. It defines the portable interface ([`backend::Backend`]), the
//! portable engine ([`session::Session`]) and the OS-independent pieces (types, symbols,
//! breakpoint bookkeeping, CPU knowledge). Each operating system is implemented in its
//! own crate:
//!
//! - **macOS**: the `ferros-macos` crate (`MacOSBackend`, using Mach APIs)
//! - **Linux**: Will use `ptrace` (future)
//! - **Windows**: Will use Windows Debug API (future)
//!
//! ## Backend boundary
//!
//! [`backend::Backend`] is the portable interface every operating system implements:
//! process control, register and memory access, and stop reporting (mechanism only).
//! [`arch::Arch`] holds CPU knowledge (trap bytes, pc/sp/fp/link register, pointer
//! authentication) independent of the OS. Neither module contains OS-specific code.
//!
//! ## Session engine
//!
//! [`session::Session`] is the portable engine: it owns a `Box<dyn Backend>` and holds
//! the policy (state machine, software breakpoint table, stack traces and
//! symbolication) that works the same with every backend.
//!
//! ## Controller
//!
//! Front ends do not hold a [`session::Session`]. The `ferros-controller` crate, built on
//! this one, runs a worker thread that owns the session, serves launch, attach, resume,
//! step, interrupt, kill and detach requests, and publishes stops as events. The capture
//! traits it reads a launched program's output through ([`backend::StdioCapture`]) live
//! in [`backend`], so a platform crate implements them without depending on it.
//!
//! ## Object-file boundary
//!
//! [`objfile::ObjectFormat`] is the format-neutral question set the session asks about
//! the images mapped in a target (symbol tables, unlisted images). Each platform crate
//! implements it for its own format and pairs it with its backend; `ferros-core` holds no
//! object-file format's parser for those questions. DWARF is read here.
//!
//! ## Runtime boundary
//!
//! [`runtime::TargetRuntime`] answers what the platform's system code does in every
//! process: through which libraries and entry points a thread leaves frames without
//! returning (unwinder resumes, `longjmp`), and how a signal trampoline's saved register
//! state is found. A platform crate implements it; `ferros-core` names no system library.
//!
//! ## Example
//!
//! A session workflow over the scripted `backend::mock::MockBackend` (built with the
//! `test-util` feature; a platform crate supplies the real backend, such as
//! `ferros_macos::new_session` on macOS): launch, plant a breakpoint, run to it, read
//! registers, and run to the exit.
//!
//! ```
//! use ferros_core::backend::mock::{MockBackend, MockStop, arm64_registers};
//! use ferros_core::objfile::mock::MockObjectFormat;
//! use ferros_core::{
//!     Address, BreakpointLocation, LaunchSpec, Session, SessionState, StopEvent, ThreadId,
//! };
//!
//! let thread = ThreadId::new(1);
//! let code = Address::new(0x1_0000_0000);
//! let mut registers = arm64_registers();
//! registers.pc = code;
//! let mock = MockBackend::new()
//!     .with_thread(thread, registers)
//!     .with_region(code, "r-x", vec![0; 0x40]);
//! let mut session = Session::new(Box::new(mock.clone()), MockObjectFormat::shared());
//!
//! session.launch(&LaunchSpec::new("/bin/prog")).unwrap();
//! assert_eq!(session.state(), SessionState::Stopped);
//!
//! let site = code + 8;
//! session
//!     .set_breakpoint(BreakpointLocation::Address(site))
//!     .unwrap();
//! let hit = StopEvent::Breakpoint { thread, pc: site };
//! mock.script(MockStop::new(hit.clone()).set_pc(thread, site));
//! session.resume().unwrap();
//! assert_eq!(session.wait(None).unwrap(), Some(hit));
//! assert_eq!(session.read_registers().unwrap().pc, site);
//!
//! mock.script(MockStop::new(StopEvent::Exited { code: 0 }));
//! session.resume().unwrap();
//! assert_eq!(
//!     session.wait(None).unwrap(),
//!     Some(StopEvent::Exited { code: 0 })
//! );
//! assert_eq!(session.state(), SessionState::Exited);
//! ```

#![warn(missing_docs)]
// A debugger must not take its target down with it: return errors instead. Tests may
// still unwrap and panic, since a failed test is the point.
#![cfg_attr(not(test), warn(clippy::unwrap_used, clippy::panic))]
#![forbid(unsafe_code)]
// Target data is untrusted: no silent narrowing casts, and no byte-index string
// slicing that panics off a char boundary (production code only).
#![warn(clippy::cast_possible_truncation, missing_debug_implementations)]
#![cfg_attr(not(test), warn(clippy::string_slice))]

pub mod arch;
pub mod async_rt;
pub mod backend;
pub mod breakpoints;
pub mod error;
pub mod objfile;
pub mod report;
pub mod runtime;
pub mod session;
pub mod symbols;
pub mod types;
pub mod values;

/// Engine internals that tests in other workspace crates drive directly: the DWARF type
/// table, the value formatter and its printer trait, the release window, and the stack
/// unwinder over a synthetic image. Built only with the `test-util` feature; front ends use
/// [`session::Session`] (through `ferros-controller`) instead.
#[cfg(any(test, feature = "test-util"))]
pub mod test_util
{
    pub use crate::symbols::unwind::StackUnwinder;
    pub use crate::values::format::{ValueFormatter, ValueView};
    pub use crate::values::pretty::PrettyPrinter;
    pub use crate::values::release::{NEWEST_VERIFIED, OLDEST_SUPPORTED, RustRelease, older_release_note};
    pub use crate::values::tree::Children;
    pub use crate::values::types::{
        ArrayType, BaseEncoding, Composite, DieOffset, Discriminant, DiscriminantRange, Enumeration, Enumerator,
        FunctionType, Member, PointerKind, PointerType, Qualifier, RustEnum, TemplateParam, Type, TypeId, TypeKind,
        TypeTable, Variant, display_type_name, rust_type_name, rust_type_names,
    };
}

/// The traits a platform crate implements, apart from the API an embedder calls.
///
/// A platform crate (`ferros-macos` today) supplies a [`Backend`](spi::Backend) for process
/// control, an [`ObjectFormat`](spi::ObjectFormat) for its object files, a
/// [`TargetRuntime`](spi::TargetRuntime) for its system code, and the CPU's
/// [`Arch`](spi::Arch); a launch's output comes through a [`StdioCapture`](spi::StdioCapture).
/// The data types these traits pass stay in their modules ([`backend`], [`objfile`],
/// [`runtime`], [`arch`]). A front end never implements them: it holds a
/// [`Session`] (through `ferros-controller`) that a platform crate built.
pub mod spi
{
    pub use crate::arch::Arch;
    pub use crate::backend::{Backend, StdioCapture, StreamProbe};
    pub use crate::objfile::{LinkerNames, MappedSymbols, ObjectFormat, SymbolIndex, TargetMemory, UnwindHints};
    pub use crate::runtime::{MemoryAccess, TargetRuntime};
}

pub use async_rt::{AsyncRuntime, AsyncTask, AsyncTaskState, AsyncTasks, TaskFuture};
pub use backend::{
    BackendError, BackendResult, CaptureEndpoints, CapturedInput, CapturedStream, DetachMode, Environment, FaultCause,
    FaultKind, HardwareWatchpoint, ImageLoadNotifier, ImageRole, LaunchSpec, LoadedImage, ProcessGroup, ResumeRequest,
    StdioSpec, StopEvent, ThreadAction, WatchAccess,
};
pub use breakpoints::{BreakpointId, BreakpointInfo, BreakpointKind, BreakpointState};
// Re-export commonly used types
pub use error::{DebuggerError, Result};
pub use report::{
    CheckStatus, DiagnosticReport, FerrosInfo, NEW_ISSUE_URL, REPORT_SCHEMA_VERSION, REPORT_TYPE, ReportCheck, SystemInfo,
    TargetInfo, ToolsInfo,
};
pub use session::{
    AsyncFrame, AsyncFrameVariables, BreakpointHit, BreakpointLocation, BreakpointSite, DROP_STOP_TIMEOUT,
    DisassembledInstruction, ErrorCatchMode, ErrorCatchStatus, ErrorChain, ErrorChainFrame, ErrorLocal, ErrorPropagation,
    ErrorRecording, FrameKey, FrameScopeId, HitCondition, LogCollect, LogRun, LogSample, LogSeries, LogicalBreakpoint,
    LogicalBreakpointId, LogpointMessage, LogpointReport, MAX_COLLECT_DISTINCT, MAX_COLLECT_RUNS, MAX_COLLECT_SAMPLES,
    MAX_DISASSEMBLY, MAX_ERROR_CHAIN_FRAMES, MAX_ERROR_HITS, MAX_ERROR_LOCALS, MAX_ERROR_SITES, NoVariableInfo, OwnCode,
    ProcessOwnership, ResolvedLocation, SIGKILL, Session, SessionState, SourcePosition, ThreadStopReason,
    UnverifiedCompiler, Watchpoint, WatchpointHit, WatchpointId,
};
pub use symbols::{
    FunctionSymbol, MissingSource, SourceFile, SourceMap, SourceMapFinder, SourcePrefix, SymbolCache, SymbolFrame,
    Symbolication,
};
pub use types::{
    Address, Architecture, BuildId, BuildIdentity, FloatingPointState, FrameId, FrameKind, FrameOrigin, FrameRegisters,
    FrameStatus, MemoryPermissions, MemoryRegion, MemoryRegionId, ProcessId, RegisterId, Registers, SourceLocation,
    StackFrame, StackTrace, StepFilter, SymbolLanguage, SymbolName, SymbolSource, ThreadId, VectorRegisterValue,
};
pub use values::{
    ChildKind, CompareOp, CoroutineState, FormatOptions, FormattedValue, LogMessage, MAX_PAGE, Path, PathError, Static,
    Unavailable, ValueChildren, ValueCondition, ValueHandle, ValueLocation, ValueNode, Variable, VariableKind,
    VariableValue, format_rust_type_name, format_rust_type_names,
};
