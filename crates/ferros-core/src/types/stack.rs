//! Stack frame types.

use std::collections::hash_map::DefaultHasher;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::ops::Range;

use gimli::AArch64;

use super::origin::FrameOrigin;
use super::registers::VectorRegisterValue;
use super::symbols::{FunctionParameter, SourceLocation, SymbolName};
use super::{Address, ThreadId};

const FRAME_REGISTER_COUNT: usize = AArch64::PC.0 as usize + 1;

/// The low 64 bits of V8-V15, the part of the SIMD and floating-point registers that a call
/// preserves (AAPCS64, "SIMD and Floating-Point registers"). A register is known only when its
/// value was recovered; numbers outside V8-V15 are never known.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PreservedVectors
{
    /// Least significant byte first; zero when not known.
    values: [[u8; 8]; Self::COUNT],
    known: u8,
}

impl PreservedVectors
{
    /// V8.
    pub(crate) const FIRST: u8 = 8;
    const COUNT: usize = 8;

    /// The low halves of a complete register set, V0 first.
    pub(crate) fn of(vectors: &[VectorRegisterValue]) -> Self
    {
        let mut preserved = Self::default();
        for (register, value) in (0u8..=31).zip(vectors) {
            preserved.set(register, value.bytes().first_chunk().map(|low| u64::from_le_bytes(*low)));
        }
        preserved
    }

    /// Whether a call preserves the low half of V`register`.
    pub(crate) fn contains(register: u8) -> bool
    {
        Self::slot(register).is_some()
    }

    fn slot(register: u8) -> Option<usize>
    {
        let slot = usize::from(register.checked_sub(Self::FIRST)?);
        (slot < Self::COUNT).then_some(slot)
    }

    /// The low bytes of V`register`, least significant first.
    pub(crate) fn bytes(&self, register: u8) -> Option<&[u8; 8]>
    {
        let slot = Self::slot(register)?;
        (self.known & (1 << slot) != 0).then(|| &self.values[slot])
    }

    pub(crate) fn get(&self, register: u8) -> Option<u64>
    {
        self.bytes(register).map(|bytes| u64::from_le_bytes(*bytes))
    }

    /// Record the low half of V`register`, or that it is not known. Does nothing for a
    /// register that a call does not preserve.
    pub(crate) fn set(&mut self, register: u8, value: Option<u64>)
    {
        let Some(slot) = Self::slot(register) else {
            return;
        };
        self.values[slot] = value.unwrap_or_default().to_le_bytes();
        if value.is_some() {
            self.known |= 1 << slot;
        } else {
            self.known &= !(1 << slot);
        }
    }

    /// These registers with those in `mask` (bit `n` for V`n`) not known.
    pub(crate) fn without(mut self, mask: u32) -> Self
    {
        self.forget(mask);
        self
    }

    /// Forget the registers in `mask` (bit `n` for V`n`).
    pub(crate) fn forget(&mut self, mask: u32)
    {
        for register in (Self::FIRST..).take(Self::COUNT) {
            if mask & (1 << register) != 0 {
                self.set(register, None);
            }
        }
    }
}

/// Registers known for one physical stack frame. Inline frames share this state.
///
/// Values are indexed by AArch64 DWARF register number. Ordinary caller frames expose
/// recovered callee-saved registers, SP and PC. A frame restored from a signal context
/// can also expose the registers that would be volatile across an ordinary call.
///
/// The SIMD and floating-point registers are read with
/// [`dwarf_vector_register`](Self::dwarf_vector_register), which says how much of one is known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameRegisters
{
    values: [u64; FRAME_REGISTER_COUNT],
    known: u64,
    cfa: Option<Address>,
    /// V0-V31 of a frame stopped at an instruction, all bits known. Empty for a caller.
    vectors: Vec<VectorRegisterValue>,
    /// What an ordinary caller has instead.
    preserved_vectors: PreservedVectors,
}

impl FrameRegisters
{
    pub(crate) fn new(cfa: Option<Address>, read: impl Fn(u16) -> Option<u64>) -> Self
    {
        let mut values = [0; FRAME_REGISTER_COUNT];
        let mut known = 0;
        for (register, slot) in (0..).zip(&mut values) {
            if let Some(value) = read(register) {
                *slot = value;
                known |= 1 << register;
            }
        }
        Self {
            values,
            known,
            cfa,
            vectors: Vec::new(),
            preserved_vectors: PreservedVectors::default(),
        }
    }

    /// These registers with all of V0-V31, for a frame stopped at an instruction.
    pub(crate) fn with_vectors(mut self, vectors: Vec<VectorRegisterValue>) -> Self
    {
        self.vectors = vectors;
        self
    }

    /// These registers with the SIMD state that survived a call, for a caller frame.
    pub(crate) fn with_preserved_vectors(mut self, preserved: PreservedVectors) -> Self
    {
        self.preserved_vectors = preserved;
        self
    }

    /// The value of AArch64 DWARF register `number` (`0`–`30` for X0–X30, `31` for SP,
    /// `32` for PC). Returns `None` for unavailable or unsupported registers.
    ///
    /// An ordinary caller's PC holds the return address. Use
    /// [`StackTrace::lookup_address`] for the call instruction when consulting DWARF
    /// location lists. An innermost or signal-interrupted frame uses its stopped PC.
    pub fn dwarf_register(&self, number: u16) -> Option<u64>
    {
        let value = self.values.get(usize::from(number))?;
        (self.known & (1 << number) != 0).then_some(*value)
    }

    /// The known low bytes of AArch64 DWARF register `number` (`64`-`95` for V0-V31), least
    /// significant byte first. An `f32` in the register is the first 4 bytes, an `f64` the
    /// first 8.
    ///
    /// The slice has 16 bytes in an innermost or signal-interrupted frame. An ordinary caller
    /// has at most the 8 low bytes of V8-V15, because a call preserves no more than that; the
    /// high half is not known there. Returns `None` for an unavailable register and for any
    /// other number.
    pub fn dwarf_vector_register(&self, number: u16) -> Option<&[u8]>
    {
        let register = vector_register(number)?;
        match self.vectors.get(usize::from(register)) {
            Some(value) => Some(value.bytes()),
            None => self.preserved_vectors.bytes(register).map(<[u8; 8]>::as_slice),
        }
    }

    /// The canonical frame address from CFI or a function's frame-record hint, if available.
    pub fn cfa(&self) -> Option<Address>
    {
        self.cfa
    }
}

/// `n` for the AArch64 DWARF number of V`n`.
pub(crate) fn vector_register(number: u16) -> Option<u8>
{
    let register = u8::try_from(number.checked_sub(AArch64::V0.0)?).ok()?;
    (register < 32).then_some(register)
}

/// Logical and physical frame data from one unwind of a stopped thread.
#[derive(Debug, Clone, Default)]
pub struct StackTrace
{
    pub(crate) frames: Vec<StackFrame>,
    pub(crate) lookups: Vec<Address>,
    physical_frames: Vec<PhysicalFrame>,
}

#[derive(Debug, Clone)]
struct PhysicalFrame
{
    /// Exclusive end of the logical frames produced for this physical frame.
    logical_end: usize,
    registers: FrameRegisters,
    caller: CallerProof,
}

/// Why the frame after a physical frame is believed to be its caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallerProof
{
    /// The frame's unwind information or instructions say so.
    Certain,
    /// Only the frame-pointer chain says so, which is right if the function had a frame record
    /// when it made the call. The session checks that when it needs to know.
    Chain,
    /// Nothing does, or there is no caller.
    None,
}

impl StackTrace
{
    /// Logical frames, including inline frames, innermost first.
    pub fn frames(&self) -> &[StackFrame]
    {
        &self.frames
    }

    /// The registers for logical frame `index`, shared with other frames inlined into
    /// the same physical frame.
    pub fn frame_registers(&self, index: usize) -> Option<&FrameRegisters>
    {
        let physical = self.physical_frames.partition_point(|frame| frame.logical_end <= index);
        self.physical_frames.get(physical).map(|frame| &frame.registers)
    }

    /// The address used for symbol and DWARF lookups for logical frame `index`.
    /// This is the call instruction for an ordinary caller, and the stopped PC for
    /// an innermost or signal-interrupted frame. Inline frames use their owner's address.
    pub fn lookup_address(&self, index: usize) -> Option<Address>
    {
        self.lookups.get(index).copied()
    }

    /// Each physical frame's logical frames, lookup address and proof of its caller, innermost
    /// first.
    pub(crate) fn caller_proofs(&self) -> impl Iterator<Item = (Range<usize>, Address, CallerProof)> + '_
    {
        let mut start = 0;
        self.physical_frames.iter().map_while(move |physical| {
            let frames = start..physical.logical_end;
            let lookup = *self.lookups.get(start)?;
            start = physical.logical_end;
            Some((frames, lookup, physical.caller))
        })
    }

    pub(crate) fn record_physical_frame(&mut self, lookup: Address, registers: FrameRegisters, caller: CallerProof)
    {
        self.lookups.resize(self.frames.len(), lookup);
        self.physical_frames.push(PhysicalFrame {
            logical_end: self.frames.len(),
            registers,
            caller,
        });
    }

    pub(crate) fn truncate(&mut self, max_frames: usize)
    {
        if self.frames.len() <= max_frames {
            return;
        }
        self.frames.truncate(max_frames);
        self.lookups.truncate(max_frames);
        if max_frames == 0 {
            self.physical_frames.clear();
            return;
        }
        let keep = self.physical_frames.partition_point(|frame| frame.logical_end <= max_frames);
        if keep < self.physical_frames.len() && (keep == 0 || self.physical_frames[keep - 1].logical_end < max_frames) {
            self.physical_frames[keep].logical_end = max_frames;
            self.physical_frames.truncate(keep + 1);
        } else {
            self.physical_frames.truncate(keep);
        }
    }
}

/// Stable identifier for a logical stack frame.
///
/// A `FrameId` uniquely identifies a stack frame within a thread's call stack.
/// It's computed from the thread ID, stack depth, inline depth, program counter,
/// and stack pointer to ensure uniqueness and stability across debugger operations.
///
/// ## Stability
///
/// Frame IDs are stable across multiple unwinding operations as long as the frame's
/// key characteristics (thread, depth, PC, SP) remain unchanged. This allows
/// frontends to track frame selections and maintain UI state.
///
/// ## Example
///
/// ```rust
/// use ferros_core::types::{Address, FrameId, ThreadId};
///
/// let thread = ThreadId::from(12345);
/// let pc = Address::from(0x1000);
/// let sp = Address::from(0x7fff00000000);
/// let frame_id = FrameId::from_parts(thread, 0, 0, pc, sp);
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct FrameId(u128);

impl FrameId
{
    /// Create a frame identifier from a raw `u128`.
    #[must_use]
    pub const fn new(raw: u128) -> Self
    {
        Self(raw)
    }

    /// Build an identifier from thread, depth, inline depth, and key addresses.
    ///
    /// Creates a stable frame identifier by hashing the thread ID, stack depth,
    /// inline depth, program counter, and stack pointer. The resulting 128-bit
    /// value uniquely identifies the frame.
    ///
    /// ## Parameters
    ///
    /// - `thread`: The thread that owns this frame
    /// - `depth`: The stack depth (0 = topmost frame, 1 = caller, etc.)
    /// - `inline_depth`: The inline depth within the physical frame (0 = innermost)
    /// - `pc`: The program counter address for this frame
    /// - `sp`: The stack pointer address for this frame
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::{Address, FrameId, ThreadId};
    ///
    /// let thread = ThreadId::from(12345);
    /// let frame_id = FrameId::from_parts(
    ///     thread,
    ///     0,
    ///     0,
    ///     Address::from(0x1000),
    ///     Address::from(0x7fff00000000),
    /// );
    /// ```
    pub fn from_parts(thread: ThreadId, depth: u32, inline_depth: u8, pc: Address, sp: Address) -> Self
    {
        let mut hasher_a = DefaultHasher::new();
        thread.hash(&mut hasher_a);
        depth.hash(&mut hasher_a);
        let upper = hasher_a.finish() as u128;

        let mut hasher_b = DefaultHasher::new();
        inline_depth.hash(&mut hasher_b);
        pc.hash(&mut hasher_b);
        sp.hash(&mut hasher_b);
        let lower = hasher_b.finish() as u128;

        Self((upper << 64) | lower)
    }

    /// Get the raw `u128` representation suitable for serialization.
    ///
    /// Returns the underlying 128-bit value that can be serialized to JSON,
    /// binary formats, or stored in databases.
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::{Address, FrameId, ThreadId};
    ///
    /// let frame_id = FrameId::from_parts(
    ///     ThreadId::from(12345),
    ///     0,
    ///     0,
    ///     Address::from(0x1000),
    ///     Address::from(0x7fff00000000),
    /// );
    /// let raw_value = frame_id.raw();
    /// // Can be serialized: serde_json::to_string(&raw_value)
    /// ```
    #[must_use]
    pub const fn raw(self) -> u128
    {
        self.0
    }
}

impl fmt::Display for FrameId
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{:#x}", self.0)
    }
}

impl From<u128> for FrameId
{
    fn from(raw: u128) -> Self
    {
        Self::new(raw)
    }
}

impl From<FrameId> for u128
{
    fn from(id: FrameId) -> Self
    {
        id.raw()
    }
}

/// Differentiates physical vs. synthesized inline frames.
///
/// Stack frames can be either "physical" (actual function calls that consume
/// stack memory) or "inlined" (synthesized from DWARF debug information to show
/// inline function calls that were optimized away by the compiler).
///
/// ## Physical Frames
///
/// Physical frames represent actual function calls that have their own stack
/// frame with local variables, saved registers, and return addresses.
///
/// ## Inlined Frames
///
/// Inlined frames are synthesized from DWARF debug information to show inline
/// function calls that were optimized away. They don't have their own stack
/// frame but share storage with their parent physical frame.
///
/// ## Example
///
/// ```rust
/// use ferros_core::types::{Address, FrameId, FrameKind, ThreadId};
///
/// // A physical frame
/// let physical_id = FrameId::from_parts(
///     ThreadId::from(12345),
///     0,
///     0,
///     Address::from(0x1000),
///     Address::from(0x7fff00000000),
/// );
/// let physical = FrameKind::Physical;
///
/// // An inlined frame within the physical frame
/// let inlined = FrameKind::Inlined {
///     physical: physical_id,
///     depth: 0, // Innermost inline call
/// };
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameKind
{
    /// Actual stack frame that consumed stack memory.
    ///
    /// This represents a real function call with its own stack frame, local
    /// variables, saved registers, and return address.
    Physical,
    /// DWARF inline instance that shares storage with the `physical` frame id.
    ///
    /// This represents an inline function call that was optimized away by the
    /// compiler but is shown in the stack trace for debugging purposes. The
    /// inline frame shares the same stack storage as its parent physical frame.
    Inlined
    {
        /// Parent physical frame that contains this inline frame.
        physical: FrameId,
        /// Depth inside the inline chain (0 = innermost inline call).
        ///
        /// When multiple functions are inlined, this indicates the nesting level.
        /// A depth of 0 means this is the innermost inline call.
        depth: u8,
    },
}

impl FrameKind
{
    /// Returns `true` if this represents an inline-only frame.
    ///
    /// Inline frames are synthesized from DWARF debug information and don't
    /// have their own stack storage. Physical frames return `false`.
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::{Address, FrameId, FrameKind, ThreadId};
    ///
    /// let physical = FrameKind::Physical;
    /// assert!(!physical.is_inlined());
    ///
    /// let inlined = FrameKind::Inlined {
    ///     physical: FrameId::from_parts(
    ///         ThreadId::from(12345),
    ///         0,
    ///         0,
    ///         Address::from(0x1000),
    ///         Address::from(0x7fff00000000),
    ///     ),
    ///     depth: 0,
    /// };
    /// assert!(inlined.is_inlined());
    /// ```
    pub const fn is_inlined(self) -> bool
    {
        matches!(self, FrameKind::Inlined { .. })
    }
}

/// Which unwind source produced a frame's registers.
///
/// Every frame comes from unwind information; there is no stack-scan heuristic (see
/// `symbols/unwind/`).
///
/// ## Example
///
/// ```rust
/// use ferros_core::types::FrameStatus;
///
/// let frame_status = FrameStatus::Complete;
/// match frame_status {
///     FrameStatus::Complete => println!("recovered with DWARF CFI"),
///     FrameStatus::CfiFallback => println!("recovered from unwind hints, FP or LR"),
///     FrameStatus::InstructionAnalysis => println!("recovered by decoding instructions"),
/// }
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameStatus
{
    /// The innermost frame, or a frame recovered with DWARF CFI (`eh_frame` or
    /// `.debug_frame`).
    Complete,
    /// Recovered from an unwind hint, the frame-pointer chain, or the link register.
    CfiFallback,
    /// Recovered by analysing the callee's prologue or epilogue instructions.
    InstructionAnalysis,
}

/// Logical stack frame (physical or inline).
///
/// A `StackFrame` represents a single frame in a thread's call stack. It can be
/// either a physical frame (actual function call) or an inline frame (synthesized
/// from DWARF debug information).
///
/// ## Frame Information
///
/// Each frame contains:
/// - **Addresses**: Program counter (PC), stack pointer (SP), frame pointer (FP)
/// - **Symbol Information**: Function name and source location (if available)
/// - **Metadata**: Frame ID, thread, index, kind, and reliability status
///
/// ## Physical vs. Inline Frames
///
/// - **Physical frames**: Real function calls with their own stack storage
/// - **Inline frames**: Synthesized from DWARF to show optimized-away inline calls
///
/// ## Example
///
/// ```rust
/// use ferros_core::types::{Address, FrameId, FrameKind, FrameStatus, StackFrame, ThreadId};
///
/// let frame = StackFrame {
///     id: FrameId::from_parts(
///         ThreadId::from(12345),
///         0,
///         0,
///         Address::from(0x1000),
///         Address::from(0x7fff00000000),
///     ),
///     thread: ThreadId::from(12345),
///     index: 0,
///     kind: FrameKind::Physical,
///     pc: Address::from(0x1000),
///     sp: Address::from(0x7fff00000000),
///     fp: Address::from(0x7fff00001000),
///     return_address: Some(Address::from(0x2000)),
///     symbol: None,
///     location: None,
///     parameters: Vec::new(),
///     status: FrameStatus::Complete,
/// };
/// ```
#[derive(Debug, Clone)]
pub struct StackFrame
{
    /// Stable identifier for frontends to diff selections.
    ///
    /// This ID is stable across multiple unwinding operations and can be used
    /// by frontends to track frame selections and maintain UI state.
    pub id: FrameId,
    /// Owning thread that this frame belongs to.
    pub thread: ThreadId,
    /// Ordered index within the stack trace (includes inline frames).
    ///
    /// The topmost frame (most recent call) has index 0, the caller has index 1,
    /// and so on. Inline frames are included in this ordering: the functions inlined at a
    /// pc come before the physical frame that owns the code.
    pub index: usize,
    /// Whether this is a physical or inline frame.
    pub kind: FrameKind,
    /// Program counter corresponding to this frame.
    ///
    /// For the innermost frame, the instruction about to execute. For a caller frame,
    /// the return address (the instruction after the call), with pointer-authentication
    /// bits stripped; its `symbol` and `location` are those of the call instruction.
    pub pc: Address,
    /// Stack pointer snapshot at this frame.
    ///
    /// This is the value of the stack pointer (SP) when this frame was active.
    pub sp: Address,
    /// Frame/base pointer snapshot if available.
    ///
    /// This is the value of the frame pointer (FP/RBP) when this frame was active.
    /// May be zero if frame pointers are not available or not used.
    pub fp: Address,
    /// Return address that unwinding will jump to (if known).
    ///
    /// The pc of the caller frame; `None` for the outermost frame of the trace.
    pub return_address: Option<Address>,
    /// Best-effort symbol for the frame.
    ///
    /// Contains the function name (demangled if available) if symbol information
    /// is available. May be `None` if symbols are not available or the address
    /// doesn't correspond to a known symbol.
    pub symbol: Option<SymbolName>,
    /// Best-effort source location.
    ///
    /// Contains the source file, line number, and column if debug information
    /// is available. May be `None` if source information is not available.
    pub location: Option<SourceLocation>,
    /// Function parameters (if available from DWARF).
    ///
    /// Contains the function's parameters with their names and types if debug
    /// information is available. May be empty if parameter information is not available.
    pub parameters: Vec<FunctionParameter>,
    /// Which unwind source recovered this frame's registers.
    pub status: FrameStatus,
}

impl StackFrame
{
    /// Convenience helper to test if this is an inline frame.
    ///
    /// Returns `true` if this frame is an inline frame (synthesized from DWARF),
    /// or `false` if it's a physical frame (actual function call).
    ///
    /// ## Example
    ///
    /// ```rust
    /// use ferros_core::types::{Address, FrameId, FrameKind, StackFrame, ThreadId};
    ///
    /// let frame = StackFrame {
    ///     id: FrameId::from_parts(
    ///         ThreadId::from(12345),
    ///         0,
    ///         0,
    ///         Address::from(0x1000),
    ///         Address::from(0x7fff00000000),
    ///     ),
    ///     thread: ThreadId::from(12345),
    ///     index: 0,
    ///     kind: FrameKind::Physical,
    ///     pc: Address::from(0x1000),
    ///     sp: Address::from(0x7fff00000000),
    ///     fp: Address::ZERO,
    ///     return_address: None,
    ///     symbol: None,
    ///     location: None,
    ///     parameters: Vec::new(),
    ///     status: ferros_core::types::FrameStatus::Complete,
    /// };
    ///
    /// assert!(!frame.is_inlined());
    /// ```
    pub fn is_inlined(&self) -> bool
    {
        self.kind.is_inlined()
    }

    /// Whose code this frame runs, from its function's display name and its source file
    /// ([`FrameOrigin::classify`]): a standard-library name or `/rustc/` path is
    /// [`Std`](FrameOrigin::Std), a Cargo registry or git checkout path is
    /// [`Dependency`](FrameOrigin::Dependency), another source file is
    /// [`User`](FrameOrigin::User), and a frame with neither is
    /// [`Unknown`](FrameOrigin::Unknown).
    pub fn origin(&self) -> FrameOrigin
    {
        FrameOrigin::classify(
            self.symbol.as_ref().map(SymbolName::display_name),
            self.location.as_ref().map(|location| location.file.as_str()),
        )
    }
}
