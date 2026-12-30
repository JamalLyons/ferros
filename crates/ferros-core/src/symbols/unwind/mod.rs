//! # Stack Unwinding
//!
//! Walks a stopped thread's stack from its registers, innermost frame first.
//!
//! ## Unwind sources and their order
//!
//! An image's [`ObjectFormat`](crate::objfile::ObjectFormat) can supply a per-function
//! unwind table ([`UnwindHints`](crate::objfile::UnwindHints)) besides the image's call
//! frame information. On an arm64 Rust binary the platform's table has an entry for every
//! function, and most say "use the FDE at this `eh_frame` offset"; leaves without an FDE
//! (such as `__rust_alloc`) and C shims with a plain frame record (such as the C `main`
//! shim) have hints of their own and no FDE. Those FDE rows describe the prologue exactly,
//! including the first instruction (`CFA=sp`, return address still in `x30`). Frameless
//! leaves do not set up `x29`: there `fp` is still the caller's, so following the
//! frame-pointer chain from such a leaf skips its caller.
//!
//! Each step looks up the hint of the function containing the lookup address (the pc of
//! the innermost frame, the call instruction of a caller) and uses:
//!
//! 1. **[`UnwindHint::Cfi`]**: the FDE at the hinted offset in `eh_frame`, evaluated
//!    directly (no search: the main `ferros` binary has about 34,000 FDEs). If it cannot
//!    be evaluated, the frame-pointer chain.
//! 2. **[`UnwindHint::Leaf`]**: in the innermost frame, the caller is the link register
//!    and its `sp` is `sp + stack_size` (`sp` itself on the first instruction, before the
//!    allocation). Elsewhere the instructions are analysed first (see *Prologues and
//!    epilogues* below), so a stop after the epilogue released the allocation gets the
//!    caller's `sp` right. If analysis fails, registers that the leaf may save are
//!    unknown because the stores may not have executed. So are those that the leaf's
//!    instructions write, since a hint cannot say that a leaf keeps one in another
//!    register, and all but `fp` when the instructions are not known. A frameless leaf
//!    makes no calls, so it cannot be a caller frame; there the walk stops instead of
//!    guessing.
//! 3. **[`UnwindHint::FrameRecord`]**: the frame-pointer chain: the record at `fp` holds
//!    the caller's `fp` and the return address. The hint describes general register
//!    saves below that record and gives a CFA of `fp + 16` after the frame is built.
//!    On the function's first instruction (innermost frame only), the caller is the link
//!    register. A table may give one entry to a run of adjacent functions with the same
//!    hint, so a first instruction is recognized from the entry or from the DWARF function
//!    index. Elsewhere in the innermost frame the instructions are analysed first (see
//!    *Prologues and epilogues*), which covers the rest of the prologue, the epilogue after
//!    `x29`/`x30` are reloaded, and a shrink-wrapped path before the record is built. If
//!    analysis fails in the innermost frame, the bare chain advances the trace with CFA
//!    and general register saves unavailable.
//! 4. **No hint** (no table, no entry, or an entry without information): `.eh_frame_hdr`
//!    lookup, else a linear scan of `eh_frame` (FDE ranges as runtime addresses), then of
//!    `.debug_frame` (FDE ranges as file addresses, since it may live in an unslid
//!    companion file); then, in the innermost frame on the first instruction of a
//!    function known to DWARF, the link register; then the frame-pointer chain.
//!
//! ## Prologues and epilogues
//!
//! A hint cannot describe the instructions of a frame-record function before `x29` is set
//! to its frame record or after the epilogue reloads `x29`/`x30`, nor a leaf after its
//! epilogue released the stack. For an innermost frame with those hints, past the first
//! instruction, the unwinder decodes the instructions around the pc, read with
//! [`MemoryAccess::read_u32`]:
//!
//! 1. **Epilogue**: from the pc forward, the straight-line code to the `ret` (`ret`,
//!    `retaa`, `retab`) is executed on the instructions that move `sp` or reload
//!    registers from the stack. The registers at the `ret` are the caller's: the return
//!    address in `x30`, `sp`, `x29` and the reloaded `x19`-`x28`.
//! 2. **Prologue**: otherwise, from the function's start up to the pc. The start is the
//!    later of the hint's start and the nearest DWARF function start (a table may merge
//!    entries). The caller's `sp` is `sp` plus what the code allocated, and `x29`, `x30`,
//!    `x19`-`x28` come from where it stored them,
//!    else they still hold the caller's values. A slot that something else may have been
//!    stored to since, or that is no longer in the function's stack, does not count: the value
//!    is then unknown if the function has also written the register.
//! 3. If neither is understood (a branch or call on the way, an instruction that is not
//!    decoded, an unreadable word), the hint's rule above applies unchanged.
//!
//! Recognized instructions include `stp`/`ldp`/`str`/`ldr` through `sp` (offset,
//! pre-index, post-index), `sub`/`add sp, sp, #N`, `add x29, sp, #N` and `mov x29, sp`,
//! `mov sp, x29`, and hints such as `pacibsp`/`autibsp`; ordinary data processing is
//! neutral. The session's [`MemoryAccess`] hides enabled software breakpoints behind
//! their original bytes, so a stop at a breakpoint inside a prologue or epilogue still
//! decodes the real instructions.
//!
//! Images whose files could not be loaded (for example system libraries the loader maps
//! from a shared region rather than from a file) have none of this, and use the
//! frame-pointer chain (after instruction analysis in the innermost frame, see *Code
//! outside loaded images*). A bare frame record can advance the walk but cannot establish
//! that the function's CFA is exactly above that record.
//!
//! ## Code outside loaded images
//!
//! Code in no loaded image (a system library the loader maps from a shared region) has
//! no hints and no call frame information. When the innermost frame (or a frame a signal
//! interrupted) is there and the session found its function's start in a mapped symbol
//! table ([`with_functions`](StackUnwinder::with_functions)), the
//! instructions are analysed as in *Prologues and epilogues*; on the first instruction
//! the caller is the link register. A system call stub stopped after its `svc` (a
//! signal the thread raised at itself) has not built its frame yet, so the caller is
//! still in the link register; the frame pointer is the caller's, and the chain would
//! skip it. If analysis fails, the frame-pointer chain.
//!
//! Before any of these, a caller frame is checked for a signal trampoline (see
//! [Signal handler frames](#signal-handler-frames)).
//!
//! The link register only holds a return address for the innermost frame (its value is
//! known only there); a caller frame never uses it. There is no stack-scan heuristic: a
//! frame is either derived from unwind information or not produced.
//!
//! ## A pc outside code
//!
//! An innermost frame at an address that is not executable, or that is in an image but in no
//! function known there (constants can share the executable part of an image with its code),
//! may have got there by a call to a bad address, with nothing run since. When the
//! instructions prove it (`bad_call`), the caller is the link register, with `sp` and `fp`
//! unchanged; the frame-pointer chain would skip it. Without the proof, the other rules.
//!
//! ## Certainty
//!
//! The bare frame-pointer chain leaves out the caller of a function that has no frame record.
//! So each step is recorded as certain or not, and [`Session::certain_frames`] gives the
//! frames up to the first step that is not. A step is certain when:
//!
//! - a call frame information row covers the address;
//! - an unwind hint covers it: a frame record in a caller, which has built it to make its
//!   call, or a leaf without a stack allocation, which never changes the link register;
//! - it is a function's first instruction, or the straight line of instructions from there to
//!   the pc or from the pc to the `ret` was followed (*Prologues and epilogues*);
//! - the kernel saved the registers (*Signal handler frames*);
//! - the instructions show the call to an address without code (*A pc outside code*); or
//! - every path through the function to the address agrees (`proof`): it has no frame, so the
//!   caller is the link register (`memcpy`, which branches before it copies), or its frame
//!   record is built, so the chain is right.
//!
//! This trusts two things that hand-written assembly can break: that code describes itself
//! correctly, and that it keeps to the procedure call standard, with one frame layout for each
//! instruction (`arch/arm64_flow.rs`). `bad_call` has one more limit.
//!
//! What starts at a function's first instruction needs that instruction to be known from debug
//! information or the image's list of function starts. A symbol or an entry of an unwind table
//! can stand for several functions. For a caller with only the chain, the session looks for
//! the proof when a front end needs it, not for every backtrace.
//!
//! [`Session::certain_frames`]: crate::Session::certain_frames
//!
//! ## Registers in caller frames
//!
//! A caller frame keeps the known callee-saved registers selected by its
//! [`Arch`] plus registers its CFI restores for subsequent unwind steps. Rules that
//! use an unknown register fail. The frame register view exposes only callee-saved
//! general registers for ordinary callers and records the CFA of the frame whose
//! CFI computed it. Inline frames share their physical frame's register view.
//!
//! Of the SIMD and floating-point registers an arm64 call preserves only the low 64 bits of
//! V8-V15, so a caller frame has at most those ([`PreservedVectors`]). They come from the same
//! places as the general registers: a CFI rule, a hint's save slots, the followed
//! instructions, or the callee's own registers when nothing says that it saved them. The bare
//! frame-pointer chain says nothing about them, so they are unknown past it.
//!
//! ## Signal handler frames
//!
//! A kernel delivers a signal by saving the interrupted register state on the thread's
//! stack (or on an alternate signal stack) and starting the thread in a trampoline that
//! calls the handler. The trampoline's own frame record usually holds the interrupted
//! `fp` and link register, so following it gives the interrupted function's caller (or a
//! stale link register), and the interrupted function is skipped.
//!
//! How a trampoline frame is recognized and where the saved state lies belong to the
//! platform: the unwinder asks the session's
//! [`TargetRuntime::signal_context`]
//! about every caller frame (arm64 only) before any other rule. A
//! [`StackUnwinder::new`] without [`with_runtime`](StackUnwinder::with_runtime) finds
//! none. When the runtime returns a [`SignalContext`], the trampoline's caller is the
//! interrupted frame, with every register restored from it (all known, `x30` included; V0-V31
//! when the runtime could read them),
//! and it is treated like an innermost frame: its pc is the interrupted instruction, not
//! a return address, so it is looked up at `pc` rather than `pc - 4`, and the
//! innermost-frame rules (link register, first instruction, frameless leaf) apply to it.
//! Its status is [`FrameStatus::Complete`]: the whole register state is known.
//!
//! The interrupted `sp` must lie at or above the end of the saved state (the signal was
//! taken on the thread's own stack) or below the trampoline's `sp` (an alternate signal
//! stack, possibly at lower addresses); anywhere in between it would be among the
//! handler's own frames and the context is rejected. The alternate-stack step alone is
//! exempt from the rule that `sp` never moves down (see [Termination](#termination)):
//! the interrupted `sp` must instead be non-zero and 16-byte aligned, and the
//! interrupted pc executable. Every later step is checked against the interrupted `sp`
//! again.
//!
//! ## Termination
//!
//! The walk stops cleanly, without an error, when the return address is zero, when no
//! source applies, when the frame-pointer chain ends (`fp == 0`) or is not strictly
//! increasing, when the stack pointer would move down (except into the frame a signal
//! on an alternate signal stack interrupted), when memory cannot be read, or when
//! the next pc is not in executable memory ([`MemoryAccess::is_executable`]). This is how
//! the thread base (the thread entry point, or the loader's entry point on the main
//! thread) ends a trace.
//!
//! ## Pointer authentication
//!
//! Every recovered return address (from memory or from the link register) goes through
//! [`Arch::strip_pointer_auth`]. How many address bits it keeps is the target's choice,
//! made by the [`Arch`] the unwinder is given (the session passes the one its backend
//! configured).
//!
//! ## Caller frames
//!
//! A caller frame's pc is the return address, the instruction after the call. Its function
//! and source line are looked up at the call instruction (`pc - 4` on arm64), and its
//! unwind row too, so the reported line is the call site and a call that is the last
//! instruction of a function still finds that function.
//!
//! ## References
//!
//! - [DWARF 5, section 6.4 Call Frame Information](https://dwarfstd.org/doc/DWARF5.pdf)
//! - [gimli crate documentation](https://docs.rs/gimli/latest/gimli/)

mod bad_call;
mod cfi;
mod proof;
mod walk;

use std::collections::HashMap;

use gimli::{AArch64, Register};

use self::walk::hinted;
use crate::arch::{Arch, Arm64};
use crate::error::Result;
use crate::objfile::UnwindHint;
#[cfg(doc)]
use crate::runtime::SignalContext;
use crate::runtime::{MemoryAccess, NoRuntime, TargetRuntime};
use crate::symbols::{BinaryImage, SymbolCache, SymbolFrame, Symbolication};
use crate::types::{
    Address, Architecture, CallerProof, FrameId, FrameKind, FrameRegisters, FrameStatus, PreservedVectors, Registers,
    StackFrame, StackTrace, ThreadId,
};

// ---- StackUnwinder ----
/// Stack unwinder over CFI and the frame-pointer chain (see the module documentation).
pub struct StackUnwinder<'a, M>
{
    arch: &'a dyn Arch,
    symbols: &'a SymbolCache,
    memory: &'a M,
    runtime: &'a dyn TargetRuntime,
    /// Functions of pcs without debug information, by pc.
    functions: Option<&'a FunctionRanges>,
}

impl<M> std::fmt::Debug for StackUnwinder<'_, M>
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.debug_struct("StackUnwinder")
            .field("functions", &self.functions.map(HashMap::len))
            .finish_non_exhaustive()
    }
}

/// The runtime of an unwinder that was given none.
static NO_RUNTIME: NoRuntime = NoRuntime;

// ---- Cursor and state ----
/// Register state of one physical frame while walking.
#[derive(Clone)]
struct Cursor
{
    regs: Registers,
    /// Bit `n` set means general register slot `n` holds this frame's value. All are
    /// known in the innermost frame. For callers, the unwind step determines which
    /// values are known using the target ABI and any register recovery rules.
    known: u32,
    /// The known low halves of V8-V15. `regs` has all of V0-V31 in a frame stopped at an
    /// instruction, and none of them in a caller.
    vectors: PreservedVectors,
    /// Whether this frame's pc is a return address (every frame but the innermost).
    is_caller: bool,
}

const ALL_GENERAL: u32 = (1 << Arm64::GENERAL_REGISTER_COUNT) - 1;
const FRAME_POINTER: u32 = 1 << Arm64::FRAME_POINTER_INDEX;
const LINK_REGISTER: u32 = 1 << Arm64::LINK_REGISTER_INDEX;

/// One unwind step: the caller's registers and how they were found.
struct UnwindStep
{
    next: Registers,
    known: u32,
    /// As in [`Cursor`].
    vectors: PreservedVectors,
    status: FrameStatus,
    /// Whether the callee's own unwind information or instructions say so. The bare
    /// frame-pointer chain does not: a callee without a frame record leaves its caller out.
    certain: bool,
}

/// The function containing an address.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FunctionRange
{
    pub(crate) start: Address,
    /// The start of the next function, or the end of this one, if known.
    pub(crate) end: Option<Address>,
    /// The function start before it in the image's list of function starts.
    pub(crate) before: Option<Address>,
    /// `start` is a symbol that the list does not have, after the function start `before`: a
    /// label inside a function, or a function whose list entry stands for data before it.
    pub(crate) label: bool,
    /// Whether debug information or the image's list of function starts gives `start`. A name
    /// alone does not: the function that contains the address may have none.
    pub(crate) confirmed: bool,
}

/// The functions of some pcs, from symbol tables.
pub(crate) type FunctionRanges = HashMap<Address, FunctionRange>;

/// What an image's unwind hints say about the function containing an address.
enum Hinted
{
    /// No table, or no entry for the address.
    Absent,
    /// The function's hint, whether the address is its first instruction, and the
    /// runtime address of the entry's first function.
    Hint
    {
        hint: UnwindHint,
        at_entry: bool,
        start: Address,
    },
}

// ---- StackUnwinder methods ----
impl<'a, M: MemoryAccess> StackUnwinder<'a, M>
{
    /// Create a stack unwinder.
    ///
    /// - `arch`: target architecture knowledge (registers, pointer authentication)
    /// - `symbols`: loaded images, for CFI and symbolication
    /// - `memory`: reads the target's stack
    ///
    /// It finds no signal handler frames until it is given the platform's runtime
    /// ([`with_runtime`](Self::with_runtime)).
    pub fn new(arch: &'a dyn Arch, symbols: &'a SymbolCache, memory: &'a M) -> Self
    {
        Self {
            arch,
            symbols,
            memory,
            runtime: &NO_RUNTIME,
            functions: None,
        }
    }

    /// This unwinder recognizing the signal trampolines of `runtime` (see
    /// "Signal handler frames" in the module documentation).
    #[must_use]
    pub fn with_runtime(mut self, runtime: &'a dyn TargetRuntime) -> Self
    {
        self.runtime = runtime;
        self
    }

    /// This unwinder knowing where the functions of some pcs start and end, for code without
    /// debug information (see "Code outside loaded images" in the module documentation).
    /// Keyed by the pc of an innermost or signal-interrupted frame.
    #[must_use]
    pub(crate) fn with_functions(mut self, functions: &'a FunctionRanges) -> Self
    {
        self.functions = Some(functions);
        self
    }

    /// Unwind at most `max_frames` logical frames (inlined frames included), innermost
    /// first.
    ///
    /// # Errors
    ///
    /// None in practice: every failure to find the next frame ends the trace instead. The
    /// `Result` is kept for implementations of [`MemoryAccess`] whose failures must stop
    /// the walk with an error in the future.
    #[cfg(any(test, feature = "test-util"))]
    pub fn unwind(&self, thread: ThreadId, regs: &Registers, max_frames: usize) -> Result<Vec<StackFrame>>
    {
        Ok(self.unwind_stack(thread, regs, max_frames)?.frames)
    }

    /// Like [`unwind`](Self::unwind), also returning lookup addresses and registers.
    ///
    /// # Errors
    ///
    /// As [`unwind`](Self::unwind).
    pub(crate) fn unwind_stack(&self, thread: ThreadId, regs: &Registers, max_frames: usize) -> Result<StackTrace>
    {
        let mut trace = StackTrace::default();
        let mut cursor = Cursor {
            regs: regs.clone(),
            known: ALL_GENERAL,
            vectors: match self.arch.architecture() {
                Architecture::Arm64 => PreservedVectors::of(&regs.vector),
                _ => PreservedVectors::default(),
            },
            is_caller: false,
        };
        let mut status = FrameStatus::Complete;
        let mut depth: u32 = 0;
        // At most one step may move `sp` down: the step out of a signal frame on an
        // alternate signal stack. A second one would let a corrupt context loop back
        // into frames already walked, so it is not taken.
        let mut moved_down = false;

        // A thread can be stopped at address 0 (a call through a null pointer); as a return
        // address it ends the walk, in `accept`.
        while trace.frames.len() < max_frames {
            let lookup = self.lookup_address(&cursor);
            let symbolication = self.symbols.symbolicate(lookup);
            let signal = self
                .signal_frame_step(&cursor)
                .filter(|step| !(moved_down && step.next.sp < cursor.regs.sp));
            let mut cfa = None;
            let (next, interrupted) = match signal {
                Some(step) => {
                    moved_down |= step.next.sp < cursor.regs.sp;
                    (Some(step), true)
                }
                None => (self.step(&cursor, lookup, &mut cfa), false),
            };
            let return_address = next.as_ref().map(|step| step.next.pc);
            append_logical_frames(
                &mut trace.frames,
                max_frames,
                thread,
                depth,
                &cursor.regs,
                symbolication.as_ref(),
                status,
                return_address,
            );
            let caller = match &next {
                Some(step) if step.certain => CallerProof::Certain,
                Some(_) if cursor.is_caller => CallerProof::Chain,
                _ => CallerProof::None,
            };
            trace.record_physical_frame(lookup, self.frame_registers(&cursor, cfa), caller);

            let Some(step) = next else {
                break;
            };
            status = step.status;
            let mut regs = step.next;
            // Unknown registers read as zero rather than as a callee's stale value.
            for (index, slot) in regs.general.iter_mut().enumerate().take(Arm64::GENERAL_REGISTER_COUNT) {
                if step.known & (1 << index) == 0 {
                    *slot = 0;
                }
            }
            if !interrupted {
                regs.vector.clear();
            }
            cursor = Cursor {
                regs,
                known: step.known,
                vectors: step.vectors,
                // The frame a signal interrupted is stopped at an instruction, not at a
                // return address.
                is_caller: !interrupted,
            };
            depth += 1;
        }

        Ok(trace)
    }

    /// The address used for symbolication and unwind lookup: the call instruction for a
    /// caller frame, the pc itself for the innermost frame and for a frame a signal
    /// interrupted.
    fn lookup_address(&self, cursor: &Cursor) -> Address
    {
        if cursor.is_caller {
            let back = match self.arch.architecture() {
                Architecture::Arm64 => 4,
                _ => 1,
            };
            Address::new(cursor.regs.pc.value().saturating_sub(back))
        } else {
            cursor.regs.pc
        }
    }

    /// Find the caller of `cursor`'s frame, or `None` at the end of the stack. The order
    /// of sources is described in the module documentation.
    fn step(&self, cursor: &Cursor, lookup: Address, cfa: &mut Option<Address>) -> Option<UnwindStep>
    {
        let step = match self.symbols.image_for_address(lookup) {
            // Constants can share the executable part of an image with its code.
            Some(image) => match self.symbols.symbolicate(lookup) {
                None if !cursor.is_caller => self.bad_call_step(cursor),
                _ => None,
            }
            .or_else(|| self.image_step(&image, cursor, lookup, cfa)),
            None if self.is_outside_code(cursor) => self.bad_call_step(cursor).or_else(|| self.frame_pointer_step(cursor)),
            None => self.symbol_table_step(cursor).or_else(|| self.frame_pointer_step(cursor)),
        };
        // The bare chain is right only when the function has built its frame record. When
        // what is proven leads nowhere (a damaged link register), the chain may still list
        // something useful, as frames that are not certain.
        match step {
            Some(step) if step.certain || cursor.is_caller => self.accept(cursor, step),
            unproven => {
                let proven = self.proven_step(cursor).and_then(|step| self.accept(cursor, step));
                match (unproven, proven) {
                    // The proof only confirms what was found.
                    (Some(step), Some(proof)) if step.next.pc == proof.next.pc && step.next.sp == proof.next.sp => {
                        self.accept(cursor, UnwindStep { certain: true, ..step })
                    }
                    (_, Some(proof)) => Some(proof),
                    (unproven, None) => self.accept(cursor, unproven?),
                }
            }
        }
    }

    /// Steps 1-4 of the module documentation for a pc inside a loaded image.
    fn image_step(
        &self,
        image: &BinaryImage,
        cursor: &Cursor,
        lookup: Address,
        cfa: &mut Option<Address>,
    ) -> Option<UnwindStep>
    {
        match hinted(image, lookup) {
            Hinted::Hint {
                hint: UnwindHint::Cfi { eh_frame_offset },
                ..
            } => self
                .eh_frame_fde_step(image, cursor, lookup, eh_frame_offset, cfa)
                .or_else(|| self.frame_pointer_step(cursor)),
            Hinted::Hint {
                hint: UnwindHint::Leaf { stack_size, saved },
                at_entry,
                start,
            } => {
                // On the first instruction the leaf has not allocated its stack yet.
                if at_entry || self.is_dwarf_function_start(image, cursor) {
                    return self.entry_step(cursor);
                }
                self.code_step(cursor, self.function_start(image, cursor, start))
                    .or_else(|| self.frameless_step(cursor, stack_size, saved))
            }
            Hinted::Hint {
                hint: UnwindHint::FrameRecord { saved },
                at_entry,
                start,
            } => {
                // A table may give one entry to a run of adjacent functions with the same
                // hint, so only the first of them is recognized from the entry; the others
                // are recognized from the DWARF function index.
                let step = if cursor.is_caller {
                    self.frame_record_step(cursor, saved)?
                } else if at_entry || self.is_dwarf_function_start(image, cursor) {
                    self.entry_step(cursor)?
                } else if let Some(step) = self.code_step(cursor, self.function_start(image, cursor, start)) {
                    step
                } else {
                    // An unverified FP can still point to the caller's frame record.
                    return self.frame_pointer_step(cursor);
                };
                *cfa = Some(step.next.sp);
                Some(step)
            }
            Hinted::Absent => self
                .scan_cfi_step(image, cursor, lookup, cfa)
                .or_else(|| self.dwarf_entry_step(image, cursor))
                .or_else(|| self.frame_pointer_step(cursor)),
        }
    }

    /// Sanity checks every step must pass; failing one ends the trace.
    fn accept(&self, cursor: &Cursor, step: UnwindStep) -> Option<UnwindStep>
    {
        let next = &step.next;
        if next.pc == Address::ZERO || next.sp == Address::ZERO {
            return None;
        }
        // The stack grows down: a caller's frame is never below its callee's. Equal is
        // allowed only for the innermost frame (before its prologue, or frameless).
        if next.sp < cursor.regs.sp || (next.sp == cursor.regs.sp && cursor.is_caller) {
            return None;
        }
        if !self.memory.is_executable(next.pc) {
            return None;
        }
        Some(step)
    }

    fn register_value(&self, cursor: &Cursor, register: Register) -> Option<u64>
    {
        if let Some(bit) = general_bit(register)
            && self.arch.architecture() == Architecture::Arm64
            && cursor.known & bit == 0
        {
            return None;
        }
        read_register_value(self.arch.architecture(), &cursor.regs, register)
    }

    fn frame_registers(&self, cursor: &Cursor, cfa: Option<Address>) -> FrameRegisters
    {
        let architecture = self.arch.architecture();
        let known = if cursor.is_caller {
            cursor.known & self.arch.callee_saved_register_mask()
        } else {
            cursor.known
        };
        let registers = FrameRegisters::new(cfa, |number| {
            let register = Register(number);
            if architecture != Architecture::Arm64 || general_bit(register).is_some_and(|bit| known & bit == 0) {
                return None;
            }
            if register == AArch64::PC {
                return Some(cursor.regs.pc.value());
            }
            read_register_value(architecture, &cursor.regs, register)
        });
        match architecture {
            Architecture::Arm64 if cursor.is_caller => registers.with_preserved_vectors(cursor.vectors),
            Architecture::Arm64 => registers.with_vectors(cursor.regs.vector.clone()),
            _ => registers,
        }
    }

    fn set_register_value(&self, regs: &mut Registers, register: Register, value: u64)
    {
        if self.arch.architecture() != Architecture::Arm64 {
            return;
        }
        match usize::from(register.0) {
            Arm64::FRAME_POINTER_INDEX => self.arch.set_fp(regs, Address::new(value)),
            Arm64::STACK_POINTER_DWARF_REGISTER => regs.sp = Address::new(value),
            n @ 0..Arm64::GENERAL_REGISTER_COUNT => {
                if let Some(slot) = regs.general.get_mut(n) {
                    *slot = value;
                }
            }
            _ => {}
        }
    }
}

// ---- Frame and register helpers ----
/// The `known` bit of an arm64 DWARF register number `x0`-`x30`.
fn general_bit(register: Register) -> Option<u32>
{
    (usize::from(register.0) < Arm64::GENERAL_REGISTER_COUNT).then(|| 1 << register.0)
}

/// Push one physical frame and the frames inlined into it.
///
/// `symbolication.frames` is ordered innermost first: the inlined callees,
/// then the function that owns the code. Each inlined function is its own logical frame
/// (kind [`FrameKind::Inlined`]) before the physical frame.
#[allow(
    clippy::too_many_arguments,
    reason = "one frame needs the walk state, the unit, and the symbolication together"
)]
fn append_logical_frames(
    frames: &mut Vec<StackFrame>,
    max_frames: usize,
    thread: ThreadId,
    depth: u32,
    regs: &Registers,
    symbolication: Option<&Symbolication>,
    status: FrameStatus,
    return_address: Option<Address>,
)
{
    let physical_id = FrameId::from_parts(thread, depth, 0, regs.pc, regs.sp);
    let symbol_frames: &[SymbolFrame] = symbolication.map_or(&[], |symbols| symbols.frames.as_slice());
    let frame = |kind, symbol_frame: Option<&SymbolFrame>, id, index| StackFrame {
        id,
        thread,
        index,
        kind,
        pc: regs.pc,
        sp: regs.sp,
        fp: regs.fp,
        return_address,
        symbol: symbol_frame.map(|f| f.symbol.clone()),
        location: symbol_frame.and_then(|f| f.location.clone()),
        parameters: symbol_frame.map(|f| f.parameters.clone()).unwrap_or_default(),
        status,
    };

    let (physical, inlined) = match symbol_frames.split_last() {
        Some((physical, inlined)) => (Some(physical), inlined),
        None => (None, &[][..]),
    };
    for (inline_depth, symbol_frame) in inlined.iter().enumerate() {
        if frames.len() >= max_frames {
            return;
        }
        let inline_depth = u8::try_from(inline_depth).unwrap_or(u8::MAX);
        let id = FrameId::from_parts(thread, depth, inline_depth.saturating_add(1), regs.pc, regs.sp);
        let kind = FrameKind::Inlined {
            physical: physical_id,
            depth: inline_depth,
        };
        frames.push(frame(kind, Some(symbol_frame), id, frames.len()));
    }
    if frames.len() < max_frames {
        frames.push(frame(FrameKind::Physical, physical, physical_id, frames.len()));
    }
}

fn read_register_value(architecture: Architecture, regs: &Registers, register: Register) -> Option<u64>
{
    let reg_num = usize::from(register.0);
    match architecture {
        Architecture::Arm64 => match reg_num {
            Arm64::STACK_POINTER_DWARF_REGISTER => Some(regs.sp.value()),
            Arm64::FRAME_POINTER_INDEX => Some(regs.fp.value()),
            0..Arm64::GENERAL_REGISTER_COUNT => regs.general.get(reg_num).copied(),
            _ => None,
        },
        Architecture::X86_64 => match reg_num {
            7 => Some(regs.sp.value()),
            16 => Some(regs.pc.value()),
            6 => Some(regs.fp.value()),
            0..=15 => {
                let mapping = [0, 2, 1, 3, 6, 7, 5, 4, 8, 9, 10, 11, 12, 13, 14, 15];
                mapping.get(reg_num).and_then(|&idx| regs.general.get(idx).copied())
            }
            _ => None,
        },
        Architecture::Unknown(_) => None,
    }
}

#[allow(clippy::cast_possible_truncation, reason = "the arm64 link register index is 30")]
fn return_register(architecture: Architecture) -> Register
{
    match architecture {
        Architecture::X86_64 => Register(16),
        _ => Register(Arm64::LINK_REGISTER_INDEX as u16),
    }
}

#[cfg(test)]
mod test_support
{
    use std::collections::HashMap;

    use super::*;
    use crate::backend::mock::arm64_registers;
    use crate::error::DebuggerError;
    use crate::runtime::mock::MockRuntime;

    /// Code of the mock signal trampoline the tests' runtime recognizes.
    pub(super) static RUNTIME: std::sync::LazyLock<MockRuntime> =
        std::sync::LazyLock::new(|| MockRuntime::new().with_signal_trampoline(0x5000_0000..0x5000_0100));

    /// Little-endian words at addresses; anything else is unreadable.
    #[derive(Default)]
    pub(super) struct FakeMemory
    {
        pub(super) words: HashMap<u64, u64>,
        pub(super) code: Option<(u64, u64)>,
    }

    impl MemoryAccess for FakeMemory
    {
        fn read_u64(&self, address: Address) -> Result<u64>
        {
            self.words
                .get(&address.value())
                .copied()
                .ok_or_else(|| DebuggerError::InvalidArgument(format!("unreadable {address}")))
        }

        fn is_executable(&self, address: Address) -> bool
        {
            self.code.is_none_or(|(start, end)| (start..end).contains(&address.value()))
        }
    }

    pub(super) static ARCH: Arm64 = Arm64::new();

    pub(super) fn regs(pc: u64, sp: u64, fp: u64, lr: u64) -> Registers
    {
        let mut regs = arm64_registers();
        regs.pc = Address::new(pc);
        regs.sp = Address::new(sp);
        ARCH.set_fp(&mut regs, Address::new(fp));
        ARCH.set_link_register(&mut regs, Address::new(lr)).expect("lr");
        regs
    }

    pub(super) fn innermost(regs: Registers) -> Cursor
    {
        Cursor {
            vectors: PreservedVectors::of(&regs.vector),
            regs,
            known: ALL_GENERAL,
            is_caller: false,
        }
    }
}
