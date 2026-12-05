//! # Types
//!
//! Platform-agnostic types used throughout the debugger.
//!
//! These types abstract away platform-specific details, allowing the rest of
//! the debugger to work with concepts like "process ID" and "registers" without
//! knowing whether we're on macOS, Linux, or Windows.

mod address;
pub(crate) mod build_id;
mod process;
mod registers;
mod stack;
mod symbols;

// Re-export all public types
pub use address::Address;
pub(crate) use build_id::same_build;
pub use build_id::{BuildId, BuildIdentity};
pub use process::{Architecture, MemoryRegion, MemoryRegionId, ProcessId, ThreadId};
pub use registers::{Arm64Register, FloatingPointState, RegisterId, Registers, VectorRegisterValue, X86_64Register};
pub use stack::{FrameId, FrameKind, FrameRegisters, FrameStatus, StackFrame, StackTrace};
pub use symbols::{FunctionParameter, SourceLocation, SymbolLanguage, SymbolName, SymbolSource};
