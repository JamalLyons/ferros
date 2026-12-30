//! # What the target's runtime does, without naming an operating system
//!
//! Some engine behaviour depends on code the operating system and its system libraries
//! put in every process, not on the object-file format and not on process control:
//!
//! - **Non-local exits.** A thread can leave frames without returning from them: the
//!   system unwinder resumes it at a landing pad (a panic caught further out), or a
//!   `longjmp` restores a saved context. The session traps the code through which that
//!   happens ([`session::exits`](crate::session)) so step-out sees the frame leave. Which
//!   library holds that code, and which of its symbols are the entries, is the platform's
//!   knowledge: [`TargetRuntime::exit_sources`].
//! - **Signal handler frames.** The kernel delivers a signal by saving the interrupted
//!   register state on the stack and starting the thread in a trampoline that calls the
//!   handler. How that trampoline is recognized and where the saved state lies is the
//!   platform's knowledge: [`TargetRuntime::signal_context`]. The unwinder keeps the
//!   architecture's part, restoring the registers and checking the result
//!   (`symbols/unwind/`).
//! - **System locks.** A language runtime may keep a lock in the operating system's own
//!   lock object, whose layout is private to the system library. Whether such a lock is
//!   held is the platform's knowledge: [`TargetRuntime::system_mutex_state`].
//! - **Panic entry.** When break-on-panic is enabled, the session traps the language
//!   runtime's panic entry symbol. Which raw symbol table names are panic entries (with
//!   any platform symbol decoration kept) is the platform's knowledge:
//!   [`TargetRuntime::is_panic_entry`].
//!
//! [`TargetRuntime`] is that question set. Each platform crate implements it and the
//! session is given one ([`Session::with_runtime`](crate::Session::with_runtime)). It is
//! not part of [`Backend`](crate::backend::Backend), which stays process control, nor of
//! [`ObjectFormat`](crate::objfile::ObjectFormat), which stays container parsing (ADR
//! 0001). A session without one ([`NoRuntime`]) traps no exits and finds no signal
//! frames; everything else works unchanged.

#[cfg(any(test, feature = "test-util"))]
pub mod mock;

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use crate::error::Result;
use crate::types::{Address, Architecture, Registers, VectorRegisterValue};

// Defined here, below `symbols`, so the unwinder and `TargetRuntime` share it without
// `runtime` naming `symbols` (#549).
/// Minimal memory accessor required for stack unwinding.
///
/// Implementations return an error for unreadable addresses rather than panicking.
pub trait MemoryAccess
{
    /// Read a 64-bit little-endian value from the given address.
    ///
    /// # Errors
    ///
    /// An error if the address is invalid or unreadable.
    fn read_u64(&self, address: Address) -> Result<u64>;

    /// Read a 32-bit little-endian value (an arm64 instruction) from a 4-byte aligned
    /// address. The default reads the aligned 64-bit word containing it, which never
    /// crosses a page.
    ///
    /// # Errors
    ///
    /// An error if the address is invalid or unreadable.
    fn read_u32(&self, address: Address) -> Result<u32>
    {
        let value = address.value();
        let word = self.read_u64(Address::new(value & !7))?;
        let shift = (value & 4) * 8;
        Ok(u32::try_from((word >> shift) & 0xFFFF_FFFF).unwrap_or_default())
    }

    /// Whether `address` lies in executable memory. The unwinder stops before a frame
    /// whose pc is not. The default accepts every address.
    fn is_executable(&self, _address: Address) -> bool
    {
        true
    }
}

/// The platform's answers about code its runtime puts in every process.
///
/// See the [module documentation](self). An implementor holds no per-process state and is
/// shared by the session (`Arc<dyn TargetRuntime>`).
///
/// # Stability
///
/// This interface is unstable in v0.1: its methods and the types they use may change in any release, so pin an exact
/// `ferros-core` version if you implement it.
pub trait TargetRuntime: Send + Sync
{
    /// Images through which a thread leaves frames without returning from them, and their
    /// entry symbols. The default is none: no exit is trapped.
    fn exit_sources(&self) -> &[ExitSource]
    {
        &[]
    }

    /// The register state a signal interrupted, when `frame` is a caller frame in this
    /// platform's signal trampoline. `None` (the default) for any other frame, or when the
    /// saved state cannot be read or does not look like one.
    ///
    /// The unwinder calls it for every arm64 caller frame before any other unwind rule,
    /// so a frame that is not a trampoline must be rejected cheaply and reliably. A
    /// context with fewer than 29 general registers is ignored.
    fn signal_context(&self, memory: &dyn MemoryAccess, frame: &TrampolineFrame) -> Option<SignalContext>
    {
        let _ = (memory, frame);
        None
    }

    /// Whether the system mutex whose bytes, read from `address` without calling into the
    /// process, are `bytes` is held. The value formatter asks this about the mutex a
    /// standard-library `Mutex` keeps in a separate allocation. `None` (the default) when
    /// the platform does not know the layout or the bytes do not look like one.
    fn system_mutex_state(&self, address: Address, bytes: &[u8]) -> Option<LockState>
    {
        let _ = (address, bytes);
        None
    }

    /// Signals that say nothing is wrong and that programs get all the time (a child
    /// exited, the terminal was resized): a session passes them on without a stop until
    /// [`Session::set_signal_pass`](crate::Session::set_signal_pass) says otherwise. The
    /// default is none: every signal stops the program.
    fn passed_signals(&self) -> &[i32]
    {
        &[]
    }

    /// Whether this runtime names any panic entry symbols. The default is `false`, so a
    /// runtime with no panic entries (such as [`NoRuntime`]) skips scanning image symbol
    /// tables.
    fn has_panic_entries(&self) -> bool
    {
        false
    }

    /// Whether `raw`, a symbol table name with any platform decoration kept, is a panic
    /// entry that the session should trap when break-on-panic is enabled. The default is
    /// `false`: no panic entry is trapped.
    fn is_panic_entry(&self, raw: &str) -> bool
    {
        let _ = raw;
        false
    }

    /// Whether a stop at the dynamic loader's persistent image-load notifier with
    /// `registers` represents images being added (as opposed to removed or metadata-only
    /// updates). The default is `true`, so runtimes that do not inspect the notifier's
    /// arguments refresh the image list on every notification.
    fn is_image_load_event(&self, registers: &Registers) -> bool
    {
        let _ = registers;
        true
    }

    /// Whether the image file `path` is the dynamic loader, whose code runs before any of the
    /// program's: a launched program is first stopped in it. The default is `false`.
    fn is_dynamic_loader(&self, path: &Path) -> bool
    {
        let _ = path;
        false
    }
}

/// Whether a lock is held, as [`TargetRuntime::system_mutex_state`] reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LockState
{
    /// No thread holds the lock.
    Unlocked,
    /// A thread holds the lock, or it is being handed to a waiting thread.
    Locked,
}

/// The runtime of a session with no platform knowledge: no exit sources and no signal
/// frames.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoRuntime;

impl NoRuntime
{
    /// This runtime as a session holds it.
    #[must_use]
    pub fn shared() -> Arc<dyn TargetRuntime>
    {
        Arc::new(Self)
    }
}

impl TargetRuntime for NoRuntime {}

/// Whether a raw symbol table name (any decoration the format adds kept) is an entry of an
/// [`ExitSource`].
pub(crate) type EntryMatcher = Arc<dyn Fn(&str) -> bool + Send + Sync>;

/// An image whose code a thread passes through to leave frames without returning, and how
/// to recognize its entries.
///
/// A thread that reaches an entry is single-stepped until it leaves the image above the
/// stack it entered with: it has then landed where the exit goes.
#[derive(Clone)]
pub struct ExitSource
{
    image: String,
    entry: EntryMatcher,
}

impl ExitSource
{
    /// The image whose file name is `image`; a symbol is an entry when `entry` accepts its
    /// raw name.
    pub fn new(image: impl Into<String>, entry: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self
    {
        Self {
            image: image.into(),
            entry: Arc::new(entry),
        }
    }

    /// The image whose file name is `image`, with the entries whose raw names are exactly
    /// `names`.
    #[must_use]
    pub fn named(image: impl Into<String>, names: &[&str]) -> Self
    {
        let names: Vec<String> = names.iter().map(|&name| name.to_owned()).collect();
        Self::new(image, move |raw| names.iter().any(|name| name == raw))
    }

    /// The file name of the image (its last path component).
    #[must_use]
    pub fn image(&self) -> &str
    {
        &self.image
    }

    /// Whether the raw symbol table name `raw` is an entry to trap.
    #[must_use]
    pub fn is_entry(&self, raw: &str) -> bool
    {
        (self.entry)(raw)
    }
}

impl fmt::Debug for ExitSource
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.debug_struct("ExitSource")
            .field("image", &self.image)
            .finish_non_exhaustive()
    }
}

/// A caller frame the unwinder asks [`TargetRuntime::signal_context`] about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrampolineFrame
{
    /// The target's architecture.
    pub architecture: Architecture,
    /// The frame's pc: the return address into it.
    pub pc: Address,
    /// The frame's stack pointer.
    pub sp: Address,
    /// The frame pointer, when this frame's value of it is known.
    pub fp: Option<Address>,
}

/// The register state a signal interrupted, read from where the kernel saved it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalContext
{
    /// The general registers in the architecture's order. On arm64, `x0`-`x28`; the frame
    /// pointer and link register are [`fp`](Self::fp) and [`lr`](Self::lr).
    pub general: Vec<u64>,
    /// The interrupted frame pointer.
    pub fp: u64,
    /// The interrupted link register.
    pub lr: u64,
    /// The interrupted stack pointer.
    pub sp: u64,
    /// The interrupted pc, as saved (pointer authentication bits may be set).
    pub pc: u64,
    /// All SIMD and floating-point registers in the architecture's order (V0-V31 on arm64), or
    /// empty when they were not saved or cannot be read.
    pub vector: Vec<VectorRegisterValue>,
    /// The first address above the saved state (the end of what the kernel pushed). An
    /// interrupted `sp` at or above it was on the same stack; one below the trampoline's
    /// `sp` was on another (an alternate signal stack); any other is rejected.
    pub frame_end: Address,
}
