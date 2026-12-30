//! arm64 prologue and epilogue analysis for the stack unwinder.
//!
//! A format's unwind hint describes a function only once its frame is built
//! ([`UnwindHint::FrameRecord`](crate::objfile::UnwindHint::FrameRecord)) or only before
//! its epilogue releases the stack ([`UnwindHint::Leaf`](crate::objfile::UnwindHint::Leaf)). Between those points
//! the unwinder decodes the instructions around the pc of the innermost frame:
//!
//! - [`epilogue`]: from the pc forward to the `ret`, executing only the instructions that
//!   move `sp` or load `x29`, `x30` and the callee-saved registers, and following
//!   unconditional `b`. Straight-line code up to a `ret` runs next, so the registers at the
//!   `ret` are the caller's.
//! - [`prologue`]: from the function's first instruction forward to the pc, recording
//!   how far `sp` moved and where registers were stored, including stores after `x29`
//!   is set to the new frame.
//!
//! Both are conservative: an instruction that is not understood ([`decode`] returns
//! `None`), a conditional or indirect branch or a call (any branch, for [`prologue`]), or an instruction that writes `sp`, `x29` or `x30` in an
//! unmodelled way ends the analysis with `None`, and the unwinder keeps its other rules.
//!
//! Recognized frame instructions include `stp`/`ldp`/`str`/`ldr` with `sp` as base (offset,
//! pre-index and post-index), `sub`/`add sp, sp, #N`, `add x29, sp, #N` (`mov x29, sp`),
//! `mov sp, x29` / `sub sp, x29, #N`, `ret`/`retaa`/`retab`, and hints such as `pacibsp`
//! and `autibsp`. Ordinary data processing and loads into `x0`-`x28` are neutral, and so
//! is `svc`, which writes only `x0` and `x1`. The low halves of V8-V15 are followed through
//! the same saves and reloads; what an instruction writes is in
//! [`arm64_vector`](super::arm64_vector).

#![forbid(unsafe_code)]

use super::{Arm64, arm64_vector};
use crate::types::PreservedVectors;

/// `x29`, the frame pointer.
const FP: u8 = 29;
/// `x30`, the link register.
const LR: u8 = 30;
/// Register field value 31: `sp` as a base or an add/sub destination, else the zero
/// register.
const SP: u8 = 31;

/// How a load or store forms its address from the base register.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Indexing
{
    /// `[sp, #offset]`: no writeback.
    Offset,
    /// `[sp, #offset]!`: the address is `sp + offset`, written back to `sp`.
    PreIndex,
    /// `[sp], #offset`: the address is `sp`; then `sp += offset`.
    PostIndex,
}

/// The effect of one instruction on a stack frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FrameOp
{
    /// Leaves `sp`, `x29`, `x30` and control flow alone; may overwrite the general
    /// registers listed (`x0`-`x28`).
    Neutral
    {
        /// Overwritten general registers.
        writes: [Option<u8>; 3],
    },
    /// A store through a general register, which may be anywhere.
    Store
    {
        /// The register holding the address.
        base: u8,
        /// Added to `base` for the first byte stored; `None` when a register is added.
        offset: Option<i64>,
        /// Bytes stored.
        length: u8,
        /// `base`, if it is written back.
        writes: Option<u8>,
    },
    /// `add`/`sub sp, sp, #imm`: `sp += delta`.
    AdjustSp(i64),
    /// `mov sp, x29`, `add`/`sub sp, x29, #imm`: `sp = x29 + delta`.
    SpFromFp(i64),
    /// `mov x29, sp`, `add`/`sub x29, sp, #imm`: `x29 = sp + delta`.
    FpFromSp(i64),
    /// A load or store with `sp` as base.
    SpAccess
    {
        /// Load (`true`) or store.
        load: bool,
        /// The general registers transferred, in memory order (`None` for the zero
        /// register or a SIMD/FP register).
        registers: [Option<u8>; 2],
        /// Registers transferred: 2 for a pair, 1 for a single register (whose second
        /// `registers` entry is unused).
        count: u8,
        /// Bytes per register.
        size: u8,
        /// Signed byte offset.
        offset: i64,
        /// Addressing mode.
        indexing: Indexing,
    },
    /// `ret` (through `x30`), `retaa`, `retab`.
    Return,
    /// `b label`: an unconditional branch by this many bytes.
    Branch(i64),
}

pub(super) fn bits(insn: u32, low: u32, count: u32) -> u32
{
    (insn >> low) & ((1 << count) - 1)
}

pub(super) fn register(insn: u32, low: u32) -> u8
{
    // A five-bit field always fits.
    u8::try_from(bits(insn, low, 5)).unwrap_or(SP)
}

pub(super) fn sign_extend(value: u32, width: u32) -> i64
{
    let shift = 64 - width;
    (i64::from(value) << shift) >> shift
}

/// `writes` for a destination register field: `None` if it is `x29`/`x30` (not neutral),
/// no write for the zero register (31).
fn neutral_write(rd: u8) -> Option<FrameOp>
{
    match rd {
        FP | LR => None,
        SP => Some(FrameOp::Neutral { writes: [None; 3] }),
        rd => Some(FrameOp::Neutral {
            writes: [Some(rd), None, None],
        }),
    }
}

/// Decode `insn` for prologue and epilogue analysis, or `None` when it is not understood
/// or affects the frame in a way the analysis does not model (branches, calls, traps,
/// other writes of `sp`, `x29` or `x30`).
#[must_use]
pub(crate) fn decode(insn: u32) -> Option<FrameOp>
{
    match bits(insn, 25, 4) {
        // Data processing, immediate.
        0b1000 | 0b1001 => decode_immediate(insn),
        // Branches, exceptions, system.
        0b1010 | 0b1011 => decode_branch_or_system(insn),
        // Loads and stores.
        0b0100 | 0b0110 | 0b1100 | 0b1110 => decode_load_store(insn),
        // Data processing, register.
        0b0101 | 0b1101 => decode_register(insn),
        // SIMD and floating point data processing, and unallocated: not modelled.
        _ => None,
    }
}

fn decode_immediate(insn: u32) -> Option<FrameOp>
{
    let rd = register(insn, 0);
    let rn = register(insn, 5);
    match bits(insn, 23, 6) {
        // Add/subtract (immediate).
        0b10_0010 => {
            let sf = bits(insn, 31, 1) == 1;
            let subtract = bits(insn, 30, 1) == 1;
            let set_flags = bits(insn, 29, 1) == 1;
            let shift = if bits(insn, 22, 1) == 1 { 12 } else { 0 };
            let imm = i64::from(bits(insn, 10, 12)) << shift;
            let delta = if subtract { -imm } else { imm };
            if set_flags {
                // `cmp`/`cmn` write the zero register.
                return neutral_write(rd);
            }
            match (rd, rn) {
                (SP, SP) if sf => Some(FrameOp::AdjustSp(delta)),
                (SP, FP) if sf => Some(FrameOp::SpFromFp(delta)),
                (FP, SP) if sf => Some(FrameOp::FpFromSp(delta)),
                (SP | FP | LR, _) => None,
                _ => neutral_write(rd),
            }
        }
        // Logical (immediate): destination 31 is `sp` unless the flags are set.
        0b10_0100 => {
            if rd == SP && bits(insn, 29, 2) != 0b11 {
                return None;
            }
            neutral_write(rd)
        }
        // Move wide, bitfield, extract.
        0b10_0101..=0b10_0111 => neutral_write(rd),
        // `adr`, `adrp`.
        0b10_0000 | 0b10_0001 => neutral_write(rd),
        _ => None,
    }
}

fn decode_branch_or_system(insn: u32) -> Option<FrameOp>
{
    // `b imm26`.
    if insn & 0xFC00_0000 == 0x1400_0000 {
        return Some(FrameOp::Branch(sign_extend(bits(insn, 0, 26), 26) * 4));
    }
    // `ret Xn`: only through x30 returns to the caller.
    if insn & 0xFFFF_FC1F == 0xD65F_0000 {
        return (register(insn, 5) == LR).then_some(FrameOp::Return);
    }
    // `retaa`, `retab`.
    if insn == 0xD65F_0BFF || insn == 0xD65F_0FFF {
        return Some(FrameOp::Return);
    }
    // `pacia1716`, `autia1716` and their `b` forms change `x17`, and `chkfeat` changes `x16`.
    if insn & 0xFFFF_FF3F == 0xD503_211F {
        return neutral_write(17);
    }
    if insn == 0xD503_251F {
        return neutral_write(16);
    }
    // Other hints: `nop`, `pacibsp`, `autibsp`, `paciasp`, `autiasp`, `bti`, ... They change
    // at most the pointer-authentication bits of `x30`, which the unwinder strips.
    if insn & 0xFFFF_F01F == 0xD503_201F {
        return Some(FrameOp::Neutral { writes: [None; 3] });
    }
    // `svc #imm`: a system call returns to the next instruction with `sp`, `x29` and
    // `x30` intact; its results come back in `x0` and `x1`. A syscall stub that is stopped
    // after its `svc` (a signal it raised at itself) has not built its frame yet.
    if insn & 0xFFE0_001F == 0xD400_0001 {
        return Some(FrameOp::Neutral {
            writes: [Some(0), Some(1), None],
        });
    }
    None
}

fn decode_register(insn: u32) -> Option<FrameOp>
{
    let rd = register(insn, 0);
    // Add/subtract (extended register) without flags writes `sp` for register 31.
    if bits(insn, 24, 5) == 0b0_1011 && bits(insn, 21, 1) == 1 && bits(insn, 29, 1) == 0 && rd == SP {
        return None;
    }
    neutral_write(rd)
}

fn decode_load_store(insn: u32) -> Option<FrameOp>
{
    match bits(insn, 27, 3) {
        0b101 if bits(insn, 25, 1) == 0 => decode_pair(insn),
        0b111 => decode_single(insn),
        // Load literal.
        0b011 if bits(insn, 24, 2) == 0 => {
            let simd = bits(insn, 26, 1) == 1;
            if simd || bits(insn, 30, 2) == 0b11 {
                // SIMD/FP destination, or `prfm`.
                Some(FrameOp::Neutral { writes: [None; 3] })
            } else {
                neutral_write(register(insn, 0))
            }
        }
        // Exclusives, atomics, SIMD structures: not modelled.
        _ => None,
    }
}

/// `stp`/`ldp`/`stnp`/`ldnp`/`ldpsw`, general or SIMD/FP.
fn decode_pair(insn: u32) -> Option<FrameOp>
{
    let simd = bits(insn, 26, 1) == 1;
    let load = bits(insn, 22, 1) == 1;
    let opc = bits(insn, 30, 2);
    let size: u8 = if simd {
        match opc {
            0 => 4,
            1 => 8,
            2 => 16,
            _ => return None,
        }
    } else {
        match opc {
            0 => 4,
            1 if load => 4,
            2 => 8,
            _ => return None,
        }
    };
    let indexing = match bits(insn, 23, 2) {
        0 | 2 => Indexing::Offset,
        1 => Indexing::PostIndex,
        _ => Indexing::PreIndex,
    };
    let offset = sign_extend(bits(insn, 15, 7), 7) * i64::from(size);
    let (rt, rt2) = (register(insn, 0), register(insn, 10));
    let registers = if simd { [None, None] } else { [Some(rt), Some(rt2)] };
    if load && !simd && rt == rt2 {
        return None;
    }
    access(load, registers, 2, size, register(insn, 5), offset, indexing)
}

/// `str`/`ldr` and their byte, half-word, signed, unscaled and SIMD/FP forms.
fn decode_single(insn: u32) -> Option<FrameOp>
{
    let simd = bits(insn, 26, 1) == 1;
    let opc = bits(insn, 22, 2);
    let size_bits = bits(insn, 30, 2);
    let (size, load) = if simd {
        let size = if size_bits == 0 && opc & 0b10 != 0 {
            16
        } else {
            1 << size_bits
        };
        (size, opc & 1 == 1)
    } else {
        match (size_bits, opc) {
            (3, 2) => return Some(FrameOp::Neutral { writes: [None; 3] }), // `prfm`
            (3, 3) => return None,
            (_, 0) => (1 << size_bits, false),
            _ => (1 << size_bits, true),
        }
    };
    let rt = register(insn, 0);
    let registers = if simd { [None, None] } else { [Some(rt), None] };
    let rn = register(insn, 5);
    if bits(insn, 24, 2) == 0b01 {
        let offset = i64::from(bits(insn, 10, 12)) * i64::from(size);
        return access(load, registers, 1, size, rn, offset, Indexing::Offset);
    }
    if bits(insn, 24, 2) != 0 {
        return None;
    }
    let offset = sign_extend(bits(insn, 12, 9), 9);
    match (bits(insn, 21, 1), bits(insn, 10, 2)) {
        (0, 0b00 | 0b10) => access(load, registers, 1, size, rn, offset, Indexing::Offset),
        (0, 0b01) => access(load, registers, 1, size, rn, offset, Indexing::PostIndex),
        (0, _) => access(load, registers, 1, size, rn, offset, Indexing::PreIndex),
        // Register offset: the address is not known.
        (1, 0b10) if rn != SP => match (load, simd) {
            (true, false) => neutral_write(rt),
            (true, true) => Some(FrameOp::Neutral { writes: [None; 3] }),
            (false, _) => Some(FrameOp::Store {
                base: rn,
                offset: None,
                length: size,
                writes: None,
            }),
        },
        _ => None,
    }
}

/// A load or store through `rn`.
fn access(
    load: bool,
    registers: [Option<u8>; 2],
    count: u8,
    size: u8,
    rn: u8,
    offset: i64,
    indexing: Indexing,
) -> Option<FrameOp>
{
    // Register 31 as a transfer register is the zero register.
    let registers = registers.map(|r| r.filter(|&r| r != SP));
    let frame_register = registers.iter().flatten().any(|&r| r == FP || r == LR);
    if rn == SP {
        if frame_register && size != 8 {
            return None;
        }
        return Some(FrameOp::SpAccess {
            load,
            registers,
            count,
            size,
            offset,
            indexing,
        });
    }
    let writeback = indexing != Indexing::Offset;
    if (writeback && (rn == FP || rn == LR)) || (load && frame_register) {
        return None;
    }
    let written_back = writeback.then_some(rn);
    if !load {
        return Some(FrameOp::Store {
            base: rn,
            offset: Some(if indexing == Indexing::PostIndex { 0 } else { offset }),
            length: size * count,
            writes: written_back,
        });
    }
    Some(FrameOp::Neutral {
        writes: [registers[0], registers[1], written_back],
    })
}

/// Registers of one frame during the analysis: `x0`-`x30`, `sp`, which of `x0`-`x30`
/// hold known values (bit `n` for `xn`), and the known low halves of V8-V15.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrameRegisters
{
    /// `x0`-`x30`.
    pub(crate) x: [u64; 31],
    /// The stack pointer.
    pub(crate) sp: u64,
    /// Bit `n` set: `x[n]` is known.
    pub(crate) known: u32,
    /// The SIMD and floating-point state a call preserves.
    pub(crate) vectors: PreservedVectors,
}

/// Most instructions [`epilogue`] reads before giving up.
pub(crate) const EPILOGUE_LIMIT: u64 = 32;
/// Most instructions [`prologue`] reads before giving up.
pub(crate) const PROLOGUE_LIMIT: u64 = 64;

fn bit(register: u8) -> u32
{
    1 << register
}

/// The bits of an address the CPU uses for user memory: the top byte may hold a tag.
const ADDRESS_BITS: u64 = (1 << 56) - 1;

/// `svc`: the kernel may write to memory it is given an address of.
fn is_system_call(insn: u32) -> bool
{
    insn & 0xFFE0_001F == 0xD400_0001
}

/// The stack as the code followed by [`epilogue`] changes it.
#[derive(Default)]
struct Stored
{
    /// First address, length, and the 64-bit value, or `None` when it is not known (another
    /// size, or a register that is not known). Oldest first.
    ranges: Vec<(u64, u64, Option<u64>)>,
    /// How many of `ranges` came before a store that may have hit any address: the words they
    /// describe, and those that nothing in `ranges` describes, may hold something else since.
    doubtful: usize,
    /// There was such a store.
    anywhere: bool,
}

/// What a reload finds.
struct Reload
{
    /// `None` when it cannot be told.
    value: Option<u64>,
    /// A store to an address that is not known may have changed it.
    doubtful: bool,
}

impl Stored
{
    fn store(&mut self, at: u64, length: u64, value: Option<u64>)
    {
        self.ranges.push((at, length, value));
    }

    /// Something is stored at an address that is not known.
    fn store_anywhere(&mut self)
    {
        self.anywhere = true;
        self.doubtful = self.doubtful.max(self.ranges.len());
    }

    /// `sp` is no longer certain, so nothing on the stack is, whatever is stored from here on.
    fn lose_stack(&mut self)
    {
        self.anywhere = true;
        self.doubtful = usize::MAX;
    }

    /// The word at `at`. `None` when memory cannot be read.
    fn reload(&self, at: u64, read_stack: impl Fn(u64) -> Option<u64>) -> Option<Reload>
    {
        let touches = |&(_, &(start, length, _)): &(usize, &(u64, u64, _))| {
            start < at.saturating_add(8) && at < start.saturating_add(length)
        };
        Some(match self.ranges.iter().enumerate().rev().find(touches) {
            Some((index, &(start, _, value))) => Reload {
                value: value.filter(|_| start == at),
                doubtful: index < self.doubtful,
            },
            None => Reload {
                value: Some(read_stack(at)?),
                doubtful: self.anywhere,
            },
        })
    }
}

/// Execute the straight-line code from `pc` to its `ret`, and return the registers at
/// that `ret`: the caller's `sp`, `x29`, the return address in `x30`, and the callee-saved
/// registers the epilogue reloads. Registers the code overwrites otherwise become unknown.
///
/// `read_code` reads one instruction word, `read_stack` one 64-bit word of the stack.
///
/// After a store to an address that is not known, the stack may hold something else than was
/// read or stored before, so `x19`-`x28` and V8-V15 reloaded from it become unknown. What the
/// code stores after that counts again. `x29` and `x30` stay known: a walk has no other source
/// for them, and a function that overwrites them cannot return. But no address is taken from
/// such an `x29`.
///
/// `None` when an instruction is not understood (see [`decode`]), memory cannot be read,
/// a needed register is unknown, or no `ret` comes within [`EPILOGUE_LIMIT`] instructions.
pub(crate) fn epilogue(
    pc: u64,
    registers: &FrameRegisters,
    read_code: impl Fn(u64) -> Option<u32>,
    read_stack: impl Fn(u64) -> Option<u64>,
) -> Option<FrameRegisters>
{
    let mut state = registers.clone();
    let mut stored = Stored::default();
    // `x29` or `x30`, reloaded from a word that may have changed.
    let mut doubtful: u32 = 0;
    let mut at = pc;
    for _ in 0..EPILOGUE_LIMIT {
        let insn = read_code(at)?;
        let mut next = at.checked_add(4)?;
        state.vectors.forget(arm64_vector::written(insn));
        match decode(insn)? {
            // Code after an unconditional branch runs next; the limit ends any loop.
            FrameOp::Branch(offset) => next = at.checked_add_signed(offset)?,
            FrameOp::Neutral { writes } => {
                if is_system_call(insn) {
                    stored.store_anywhere();
                }
                for register in writes.into_iter().flatten() {
                    state.known &= !bit(register);
                }
            }
            FrameOp::Store {
                base,
                offset,
                length,
                writes,
            } => {
                match offset {
                    Some(offset) if state.known & !doubtful & bit(base) != 0 => {
                        let at = state.x[usize::from(base)].wrapping_add_signed(offset) & ADDRESS_BITS;
                        stored.store(at, u64::from(length), None);
                    }
                    _ => stored.store_anywhere(),
                }
                if let Some(register) = writes {
                    state.known &= !bit(register);
                }
            }
            FrameOp::AdjustSp(delta) => state.sp = state.sp.checked_add_signed(delta)?,
            FrameOp::SpFromFp(delta) => {
                if state.known & bit(FP) == 0 {
                    return None;
                }
                state.sp = state.x[usize::from(FP)].checked_add_signed(delta)?;
                if doubtful & bit(FP) != 0 {
                    stored.lose_stack();
                }
            }
            FrameOp::FpFromSp(delta) => {
                state.x[usize::from(FP)] = state.sp.checked_add_signed(delta)?;
                state.known |= bit(FP);
                // The new value is as certain as `sp`.
                doubtful &= !bit(FP);
                if stored.doubtful == usize::MAX {
                    doubtful |= bit(FP);
                }
            }
            FrameOp::SpAccess {
                load,
                registers,
                count,
                size,
                offset,
                indexing,
            } => {
                let shifted = state.sp.checked_add_signed(offset)?;
                let address = if indexing == Indexing::PostIndex { state.sp } else { shifted };
                let size = u64::from(size);
                let vectors = arm64_vector::transferred(insn);
                for (slot, (register, vector)) in (0u64..).zip(registers.into_iter().zip(vectors)).take(usize::from(count)) {
                    let at = address.checked_add(slot * size)?;
                    if !load {
                        let general = |register: u8| {
                            let known = state.known & !doubtful & bit(register) != 0;
                            known.then(|| state.x[usize::from(register)])
                        };
                        let value = register
                            .and_then(general)
                            .or_else(|| vector.and_then(|vector| state.vectors.get(vector)));
                        stored.store(at, size, value.filter(|_| size == 8));
                        continue;
                    }
                    // The low half of a vector is at the lower address. `arm64_vector::written`
                    // made it unknown already.
                    if let Some(vector) = vector.filter(|&vector| size >= 8 && PreservedVectors::contains(vector)) {
                        let word = stored.reload(at, &read_stack).filter(|word| !word.doubtful);
                        state.vectors.set(vector, word.and_then(|word| word.value));
                    }
                    let Some(register) = register else {
                        continue;
                    };
                    state.known &= !bit(register);
                    doubtful &= !bit(register);
                    // A caller-saved register's value is not needed: no read.
                    if size != 8 || register < Arm64::FIRST_CALLEE_SAVED_INDEX {
                        continue;
                    }
                    let word = stored.reload(at, &read_stack)?;
                    if let Some(value) = word.value.filter(|_| !word.doubtful || register >= FP) {
                        state.x[usize::from(register)] = value;
                        state.known |= bit(register);
                        doubtful |= if word.doubtful { bit(register) } else { 0 };
                    }
                }
                if indexing != Indexing::Offset {
                    state.sp = shifted;
                }
            }
            FrameOp::Return => return Some(state),
        }
        at = next;
    }
    None
}

/// Where [`prologue`] saw the caller's registers stored, as bytes below the CFA. A slot is
/// kept only as long as nothing can have changed it.
struct Saves
{
    /// `x0`-`x30`.
    general: [Option<u64>; 31],
    /// The low halves of V0-V31.
    vectors: [Option<u64>; 32],
}

impl Saves
{
    fn retain(&mut self, keep: impl Fn(u64) -> bool)
    {
        for slot in self.general.iter_mut().chain(&mut self.vectors) {
            *slot = slot.filter(|&below| keep(below));
        }
    }

    /// `length` bytes are stored, the first one `start` bytes below the CFA.
    fn overwrite(&mut self, start: i64, length: u8)
    {
        let end = start.saturating_sub(i64::from(length));
        self.retain(|below| {
            let below = i64::try_from(below).unwrap_or(i64::MAX);
            below <= end || start <= below - 8
        });
    }

    /// Something is stored at an unknown address in the frame. `x29` and `x30` stay, as in
    /// [`epilogue`].
    fn overwrite_somewhere(&mut self)
    {
        self.general[..usize::from(FP)].fill(None);
        self.vectors.fill(None);
    }

    /// `sp` is `allocated` bytes below the CFA: what lies below it is no longer the function's.
    fn release(&mut self, allocated: u64)
    {
        self.retain(|below| below <= allocated);
    }
}

/// Which general registers may hold an address in the function's own frame. A store through
/// one of them may hit a save slot. Any other address comes from the caller, which cannot know
/// where this frame is.
#[derive(Default)]
struct FrameAddresses
{
    /// Bit `n` for `xn`.
    registers: u32,
    /// One was stored, so a load may give it back.
    stored: bool,
}

impl FrameAddresses
{
    fn holds(&self, register: u8) -> bool
    {
        register < SP && self.registers & bit(register) != 0
    }

    fn set(&mut self, register: u8, address: bool)
    {
        self.registers = self.registers & !bit(register) | if address { bit(register) } else { 0 };
    }

    /// Follow a [`FrameOp::Neutral`] instruction that writes `writes`.
    fn follow(&mut self, insn: u32, writes: [Option<u8>; 3])
    {
        let derived = match bits(insn, 25, 4) {
            0b1000 | 0b1001 | 0b0101 | 0b1101 => self.is_derived(insn),
            // The results of a system call.
            0b1010 | 0b1011 => self.reaches_system_call(),
            _ => {
                // A load; a base that is written back still holds what it did.
                let [first, second, _] = writes;
                for register in [first, second].into_iter().flatten() {
                    self.set(register, self.stored);
                }
                return;
            }
        };
        for register in writes.into_iter().flatten() {
            self.set(register, derived);
        }
    }

    /// Whether the result of a data processing instruction may be computed from such an
    /// address. Fields that are no register in some forms count as well.
    fn is_derived(&self, insn: u32) -> bool
    {
        let first = register(insn, 5);
        match bits(insn, 23, 6) {
            // Add/subtract (immediate): 31 is `sp`.
            0b10_0010 => first == SP || self.holds(first),
            // `adr`, `adrp`, `movz`, `movn`.
            0b10_0000 | 0b10_0001 => false,
            0b10_0101 if bits(insn, 29, 2) != 0b11 => false,
            // Add/subtract (extended register): 31 is `sp`.
            _ if first == SP && bits(insn, 24, 5) == 0b0_1011 && bits(insn, 21, 1) == 1 => true,
            _ => [0, 5, 10, 16].into_iter().any(|low| self.holds(register(insn, low))),
        }
    }

    /// Whether a system call may be given such an address, in `x0`-`x17` or in memory.
    fn reaches_system_call(&self) -> bool
    {
        self.stored || self.registers & ((1 << 18) - 1) != 0
    }

    /// Follow a store of the general registers that `insn` names.
    fn follow_store(&mut self, insn: u32)
    {
        let general = bits(insn, 26, 1) == 0;
        let pair = bits(insn, 27, 3) == 0b101;
        self.stored |= general && (self.holds(register(insn, 0)) || pair && self.holds(register(insn, 10)));
    }
}

/// Follow the instructions from the function's first instruction `start` up to (not
/// including) `pc`, the pc of the innermost frame, tracking the stack allocated below the
/// caller's `sp` and where registers were stored, and return the caller's registers: `sp`
/// plus the allocation, and `x29`, `x30`, `x19`-`x28` and the low halves of V8-V15.
///
/// A register comes from its save slot while the slot is sure to hold what was saved: not
/// after a store that overlaps it, a store through a register that may point into the frame
/// (except for `x29` and `x30`, as in [`epilogue`]), or once `sp` was raised above it. Without
/// a slot it is still in the register, unless something wrote that: then it is unknown.
///
/// `None` when the code is not a straight line of understood instructions (a reload of
/// `x19`-`x30`, a load that moves `sp`, a call, branch or `ret` before the pc), memory cannot
/// be read, `pc` is not within [`PROLOGUE_LIMIT`] instructions after `start`, or a store
/// lands at or above the caller's `sp`.
pub(crate) fn prologue(
    start: u64,
    pc: u64,
    registers: &FrameRegisters,
    read_code: impl Fn(u64) -> Option<u32>,
    read_stack: impl Fn(u64) -> Option<u64>,
) -> Option<FrameRegisters>
{
    let distance = pc.checked_sub(start)?;
    if distance % 4 != 0 || distance / 4 > PROLOGUE_LIMIT {
        return None;
    }
    // Bytes allocated below the caller's sp (the CFA).
    let mut allocated: u64 = 0;
    let mut saves = Saves {
        general: [None; 31],
        vectors: [None; 32],
    };
    // Registers written since the function's start.
    let mut written: u32 = 0;
    let mut written_vectors: u32 = 0;
    let mut addresses = FrameAddresses::default();
    // `x29` as bytes below the CFA, once it is set from `sp`.
    let mut frame_pointer: Option<i64> = None;
    for index in 0..distance / 4 {
        let insn = read_code(start.checked_add(index * 4)?)?;
        written_vectors |= arm64_vector::written(insn);
        match decode(insn)? {
            FrameOp::Neutral { writes } => {
                if is_system_call(insn) && addresses.reaches_system_call() {
                    saves.overwrite_somewhere();
                }
                addresses.follow(insn, writes);
                for register in writes.into_iter().flatten() {
                    written |= bit(register);
                }
            }
            FrameOp::Store {
                base,
                offset,
                length,
                writes,
            } => {
                match (offset, frame_pointer) {
                    (Some(offset), Some(at)) if base == FP => saves.overwrite(at.checked_sub(offset)?, length),
                    // With a register as offset, that one may hold the address too.
                    (None, _) if addresses.holds(base) || addresses.holds(register(insn, 16)) => {
                        saves.overwrite_somewhere();
                    }
                    _ if addresses.holds(base) => saves.overwrite_somewhere(),
                    _ => {}
                }
                addresses.follow_store(insn);
                written |= writes.map_or(0, bit);
            }
            FrameOp::AdjustSp(delta) => allocated = allocated.checked_add_signed(delta.checked_neg()?)?,
            FrameOp::FpFromSp(delta) => {
                frame_pointer = Some(i64::try_from(allocated).ok()?.checked_sub(delta)?);
                addresses.set(FP, true);
                written |= bit(FP);
            }
            FrameOp::SpAccess {
                load: true,
                registers,
                indexing: Indexing::Offset,
                ..
            } => {
                // Reloading a spilled argument is harmless; reloading a register the
                // caller needs back is not a prologue. (A reloaded SIMD register counts as
                // written: it is known only as long as its slot is.)
                for register in registers.into_iter().flatten() {
                    if register >= Arm64::FIRST_CALLEE_SAVED_INDEX {
                        return None;
                    }
                    addresses.set(register, addresses.stored);
                    written |= bit(register);
                }
            }
            FrameOp::SpFromFp(_) | FrameOp::Return | FrameOp::Branch(_) | FrameOp::SpAccess { load: true, .. } => {
                return None;
            }
            FrameOp::SpAccess {
                load: false,
                registers,
                count,
                size,
                offset,
                indexing,
            } => {
                let negated = offset.checked_neg()?;
                let shifted = allocated.checked_add_signed(negated)?;
                // The store's address as bytes below the CFA.
                let below = if indexing == Indexing::PostIndex { allocated } else { shifted };
                saves.overwrite(i64::try_from(below).ok()?, size * count);
                addresses.follow_store(insn);
                let vectors = arm64_vector::transferred(insn);
                for (slot, (register, vector)) in (0u64..).zip(registers.into_iter().zip(vectors)).take(usize::from(count)) {
                    let slot_below = below.checked_sub(slot * u64::from(size)).filter(|&b| b > 0)?;
                    if let Some(vector) = vector
                        && size >= 8
                        && written_vectors & bit(vector) == 0
                    {
                        saves.vectors[usize::from(vector)].get_or_insert(slot_below);
                    }
                    // Only callee-saved registers and x30 are saved for the caller; a
                    // spilled argument register says nothing about the caller's value.
                    if let Some(register) = register
                        && register >= Arm64::FIRST_CALLEE_SAVED_INDEX
                        && size == 8
                        && written & bit(register) == 0
                    {
                        saves.general[usize::from(register)].get_or_insert(slot_below);
                    }
                }
                if indexing != Indexing::Offset {
                    allocated = shifted;
                }
            }
        }
        saves.release(allocated);
    }
    let cfa = registers.sp.checked_add(allocated)?;
    let mut caller = registers.clone();
    caller.sp = cfa;
    caller.known &= !written;
    for (register, slot) in (0u8..).zip(saves.general) {
        if let Some(below) = slot {
            caller.x[usize::from(register)] = read_stack(cfa.checked_sub(below)?)?;
            caller.known |= bit(register);
        }
    }
    caller.vectors.forget(written_vectors);
    for (vector, slot) in (0u8..).zip(saves.vectors) {
        if let Some(below) = slot
            && PreservedVectors::contains(vector)
        {
            caller.vectors.set(vector, cfa.checked_sub(below).and_then(&read_stack));
        }
    }
    Some(caller)
}

#[cfg(test)]
mod tests;
