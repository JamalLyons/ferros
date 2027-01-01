//! What an arm64 function has done to its caller's frame when it reaches an instruction.
//!
//! [`arm64_frame`](super::arm64_frame) follows straight-line code only. A function such as
//! `memcpy` branches before it touches memory and never builds a frame, so where its caller is
//! follows only from every path to the instruction. [`explore`] walks the function from its
//! first instruction along both sides of each branch, keeping on each path how far `sp` moved
//! and whether `x29` and `x30` still hold the caller's values ([`State`]). The states of all
//! paths that reach an instruction are returned; a caller of this module trusts them only when
//! they agree.
//!
//! The walk assumes what the procedure call standard says: a function starts with the return
//! address in `x30`, and one it calls leaves `sp`, `x19`-`x29` as they were. A reload of `x29` or
//! `x30` gives the caller's value back only from the slot it was saved to. An instruction that is not known to leave
//! these registers alone makes them unknown, never the other way round. A branch out of the
//! function is a tail call and ends its path.

use std::collections::HashMap;

use super::arm64_branch::{Branch, branch};
use super::arm64_frame::{FrameOp, Indexing, bits, decode, register, sign_extend};
use super::{Arm64, arm64_vector};

const FP: u8 = 29;
const LR: u8 = 30;
const SP: u8 = 31;

/// Most instructions one walk reads.
const INSTRUCTION_LIMIT: usize = 4096;
/// Most different states kept for one instruction.
const STATE_LIMIT: usize = 8;

/// What `x29` holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FramePointer
{
    /// The caller's value.
    Caller,
    /// The address of this function's frame record, at `sp` plus this when `sp` was at its
    /// value on entry.
    Record(i64),
    /// Not known.
    Unknown,
}

/// A function's effect on its caller's frame, on one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct State
{
    /// `sp` minus its value on entry; `None` when it is not known.
    pub(crate) sp: Option<i64>,
    pub(crate) fp: FramePointer,
    /// `x30` still holds, or holds again, the return address.
    pub(crate) lr: bool,
    /// Where the caller's `x29` is saved, as [`sp`](Self::sp) counts.
    saved_fp: Option<i64>,
    /// Where the return address is saved.
    saved_lr: Option<i64>,
}

impl State
{
    /// On a function's first instruction.
    const ENTRY: Self = Self {
        sp: Some(0),
        fp: FramePointer::Caller,
        lr: true,
        saved_fp: None,
        saved_lr: None,
    };

    /// Whether `x29` points to a frame record: the caller's `x29` and the return address, saved
    /// next to each other.
    pub(crate) fn has_frame_record(self) -> bool
    {
        match self.fp {
            FramePointer::Record(at) => self.saved_fp == Some(at) && self.saved_lr == at.checked_add(8),
            FramePointer::Caller | FramePointer::Unknown => false,
        }
    }

    /// The registers as a load or store of `register` at `slot` leaves them.
    fn transfer(&mut self, load: bool, register: u8, slot: Option<i64>)
    {
        match (register, load) {
            (FP, true) => {
                let restored = slot.is_some() && slot == self.saved_fp;
                self.fp = if restored {
                    FramePointer::Caller
                } else {
                    FramePointer::Unknown
                };
            }
            (LR, true) => self.lr = slot.is_some() && slot == self.saved_lr,
            (FP, false) if self.fp == FramePointer::Caller => self.saved_fp = slot,
            (LR, false) if self.lr => self.saved_lr = slot,
            _ => {}
        }
    }

    /// Forget the slots that `sp` has moved past: what is below it is no longer the function's.
    fn drop_released_slots(&mut self)
    {
        let kept = |slot: &i64| self.sp.is_some_and(|sp| *slot >= sp);
        (self.saved_fp, self.saved_lr) = (self.saved_fp.filter(kept), self.saved_lr.filter(kept));
    }

    /// Whether everything is as it was on entry: before the frame is built, or after it was
    /// given up.
    pub(crate) fn has_no_frame(self) -> bool
    {
        self == Self::ENTRY
    }
}

/// The result of [`explore`].
#[derive(Debug, Default)]
pub(crate) struct Flow
{
    states: HashMap<u64, Vec<State>>,
    /// Every `br xN` reached: its address and register.
    pub(crate) jumps: Vec<(u64, u8)>,
    /// Where control leaves the function with its frame still there: by running past its end or
    /// by a branch. After a call at its end it does not, as that call does not return.
    pub(crate) runs_into: Vec<u64>,
    /// Bit `n` set: some instruction may have changed `x<n>`.
    pub(crate) written: u32,
    /// Bit `n` set: some instruction may have changed V`n`.
    pub(crate) written_vectors: u32,
}

impl Flow
{
    /// The states in which `address` is reached; empty when no path was found.
    pub(crate) fn at(&self, address: u64) -> &[State]
    {
        self.states.get(&address).map_or(&[], Vec::as_slice)
    }
}

/// Where control goes after an instruction.
enum Next
{
    Following,
    Jump(i64),
    Either(i64),
    Register(u8),
    End,
}

/// Walk the function from `start` to `end`, the start of the next function if known. `None`
/// when it is too large or too varied, memory cannot be read, it gives up stack that it did not
/// take (`start` is then no function's start, but code that others jump to with their frame),
/// or it has a jump through a register whose targets are not certain.
///
/// A jump through a register is a tail call when the function has no frame. With one it goes
/// through a table to some place in the function, so the places not reached otherwise are
/// reached in the state of the jump: when the function's end is known and all its jumps are
/// made in one state.
///
/// This assumes that such a jump never brings another state to an instruction that is also
/// reached directly. Compilers give each instruction one frame layout, so it holds for their
/// code, but assembly can be written that breaks it. The targets are not known, and adding the
/// state of the jump to every instruction would leave no function with a jump table a proof.
pub(crate) fn explore(start: u64, end: Option<u64>, read_code: impl Fn(u64) -> Option<u32>) -> Option<Flow>
{
    let inside = |address: u64| address >= start && end.is_none_or(|end| address < end);
    let mut flow = Flow::default();
    let mut pending = vec![(start, State::ENTRY)];
    loop {
        while let Some((at, state)) = pending.pop() {
            if !inside(at) {
                let after_call = end == Some(at)
                    && at
                        .checked_sub(4)
                        .and_then(&read_code)
                        .is_some_and(|insn| matches!(branch(insn), Some(Branch::Call(_) | Branch::CallRegister(_))));
                if !state.has_no_frame() && !after_call {
                    flow.runs_into.push(at);
                }
                continue;
            }
            if flow.at(at).contains(&state) {
                continue;
            }
            let states = flow.states.entry(at).or_default();
            if states.len() == STATE_LIMIT {
                return None;
            }
            states.push(state);
            if flow.states.len() > INSTRUCTION_LIMIT {
                return None;
            }
            let insn = read_code(at)?;
            flow.written_vectors |= arm64_vector::written(insn);
            let (state, next) = execute(insn, state, &mut flow.written);
            if state.sp.is_some_and(|sp| sp > 0) {
                return None;
            }
            let mut go = |target: Option<u64>| pending.extend(target.map(|target| (target, state)));
            match next {
                Next::Following => go(at.checked_add(4)),
                Next::Jump(offset) => go(at.checked_add_signed(offset)),
                Next::Either(offset) => {
                    go(at.checked_add_signed(offset));
                    go(at.checked_add(4));
                }
                Next::Register(register) => {
                    if !flow.jumps.contains(&(at, register)) {
                        flow.jumps.push((at, register));
                    }
                }
                Next::End => {}
            }
        }
        let mut states = flow.jumps.iter().flat_map(|&(at, _)| flow.at(at));
        let Some(&state) = states.next() else {
            return Some(flow);
        };
        if states.any(|&other| other != state) {
            return None;
        }
        if state.has_no_frame() {
            return Some(flow);
        }
        let end = end?;
        if (end - start) / 4 > INSTRUCTION_LIMIT as u64 {
            return None;
        }
        let unreached = (start..end).step_by(4).filter(|&target| flow.at(target).is_empty());
        pending.extend(unreached.map(|target| (target, state)));
        if pending.is_empty() {
            return Some(flow);
        }
    }
}

/// The state after `insn`, and where control goes. Registers it may write are added to
/// `written`.
fn execute(insn: u32, state: State, written: &mut u32) -> (State, Next)
{
    if let Some(next) = control(insn) {
        return (state, next);
    }
    match branch(insn) {
        Some(Branch::JumpRegister(register)) => return (state, Next::Register(register)),
        // The call returns with `sp` and `x29` as they are.
        Some(_) => return (State { lr: false, ..state }, Next::Following),
        None => {}
    }
    let mut state = state;
    let change = |writes: &[u8], state: &mut State, written: &mut u32| {
        for &register in writes {
            match register {
                FP => state.fp = FramePointer::Unknown,
                LR => state.lr = false,
                SP => state.sp = None,
                register => *written |= 1 << register,
            }
        }
    };
    match decode(insn) {
        Some(FrameOp::AdjustSp(delta)) => state.sp = state.sp.and_then(|sp| sp.checked_add(delta)),
        Some(FrameOp::SpFromFp(delta)) => {
            state.sp = match state.fp {
                FramePointer::Record(at) => at.checked_add(delta),
                _ => None,
            };
        }
        Some(FrameOp::FpFromSp(delta)) => {
            state.fp = match state.sp.and_then(|sp| sp.checked_add(delta)) {
                Some(at) => FramePointer::Record(at),
                None => FramePointer::Unknown,
            };
        }
        Some(FrameOp::SpAccess {
            load,
            registers,
            count,
            size,
            offset,
            indexing,
        }) => {
            let moved = state.sp.and_then(|sp| sp.checked_add(offset));
            let at = if indexing == Indexing::PostIndex { state.sp } else { moved };
            for (index, register) in (0i64..).zip(registers).take(usize::from(count)) {
                let slot = at.and_then(|at| at.checked_add(index * i64::from(size)));
                if !load {
                    // A store over a saved value loses it.
                    let kept = |saved: &i64| slot.is_some_and(|slot| slot + i64::from(size) <= *saved || *saved + 8 <= slot);
                    state.saved_fp = state.saved_fp.filter(kept);
                    state.saved_lr = state.saved_lr.filter(kept);
                }
                if let Some(register) = register {
                    state.transfer(load, register, slot);
                    if load && register < FP {
                        *written |= 1 << register;
                    }
                }
            }
            if indexing != Indexing::Offset {
                state.sp = moved;
            }
        }
        Some(FrameOp::Neutral { writes }) => {
            for register in writes.into_iter().flatten() {
                *written |= 1 << register;
            }
        }
        Some(FrameOp::Store { writes, .. }) => *written |= writes.map_or(0, |register| 1 << register),
        Some(FrameOp::Return | FrameOp::Branch(_)) => {}
        None => change(&may_write(insn), &mut state, written),
    }
    state.drop_released_slots();
    (state, Next::Following)
}

/// The direct branches, returns and traps. `None` for an instruction that runs on to the next
/// one, a call, and a jump through a register.
fn control(insn: u32) -> Option<Next>
{
    let near = |low, width| sign_extend(bits(insn, low, width), width) * 4;
    // `b`, `b.cond`, `cbz`/`cbnz`, `tbz`/`tbnz`.
    if bits(insn, 26, 6) == 0b00_0101 {
        return Some(Next::Jump(near(0, 26)));
    }
    if bits(insn, 24, 8) == 0b0101_0100 || bits(insn, 25, 6) == 0b01_1010 {
        return Some(Next::Either(near(5, 19)));
    }
    if bits(insn, 25, 6) == 0b01_1011 {
        return Some(Next::Either(near(5, 14)));
    }
    // `ret` and its authenticating forms.
    if insn & 0xfeff_f000 == 0xd65f_0000 {
        return Some(Next::End);
    }
    // `brk`, `hlt` and the like, but not `svc`.
    if bits(insn, 24, 8) == 0b1101_0100 && insn & 0xffe0_001f != 0xd400_0001 {
        return Some(Next::End);
    }
    // `udf`, and encodings that are no instruction, such as constants next to the code.
    match bits(insn, 25, 4) {
        0b0000 if bits(insn, 31, 1) == 0 => return Some(Next::End),
        0b0001 | 0b0011 => return Some(Next::End),
        _ => {}
    }
    None
}

/// The registers an instruction that [`decode`] does not model may write, 31 standing for
/// `sp`. All of `sp`, `x29` and `x30` for an instruction of an unknown kind.
fn may_write(insn: u32) -> Vec<u8>
{
    let (rd, rn) = (register(insn, 0), register(insn, 5));
    let not_zero = |register: u8| if register == SP { None } else { Some(register) };
    match bits(insn, 25, 4) {
        // SIMD and floating point: only some moves and conversions write a general register.
        0b0111 | 0b1111 => {
            let conversion = insn & 0x5f00_0000 == 0x1e00_0000 && (bits(insn, 21, 1) == 0 || bits(insn, 10, 6) == 0);
            let element_move = insn & 0x9fe0_8400 == 0x0e00_0400 && matches!(bits(insn, 11, 4), 0b0101 | 0b0111);
            if conversion || element_move {
                not_zero(rd).into_iter().collect()
            } else {
                Vec::new()
            }
        }
        // Loads and stores: exclusive, atomic, SIMD structures, tags, memory copy and set.
        // The base may be written back; `x31` is `sp` there and the zero register elsewhere.
        0b0100 | 0b0110 | 0b1100 | 0b1110 => {
            let others = [rd, register(insn, 10), register(insn, 16)];
            let base = if keeps_base(insn) { None } else { Some(rn) };
            others.into_iter().filter_map(not_zero).chain(base).collect()
        }
        // System instructions: `mrs` and `sysl` write a register, the others none.
        0b1010 if bits(insn, 22, 10) == 0b11_0101_0100 => {
            if bits(insn, 21, 1) == 1 {
                not_zero(rd).into_iter().collect()
            } else {
                Vec::new()
            }
        }
        _ => vec![FP, LR, SP],
    }
}

/// Whether a load or store is certain not to write its base register: exclusives, ordered
/// accesses, and SIMD structures without post-index.
fn keeps_base(insn: u32) -> bool
{
    let simd = bits(insn, 26, 1) == 1;
    match bits(insn, 27, 3) {
        0b001 => !simd || bits(insn, 23, 1) == 0,
        0b101 => bits(insn, 23, 1) == 0,
        // Atomics, and a register as the offset.
        0b111 => bits(insn, 21, 1) == 1 && matches!(bits(insn, 10, 2), 0b00 | 0b10),
        _ => false,
    }
}

/// Whether control never runs on from `insn` to the instruction after it: a branch, a return or
/// a trap. A call counts, as a function can end in one that does not return.
pub(crate) fn ends_flow(insn: u32) -> bool
{
    matches!(control(insn), Some(Next::Jump(_) | Next::End)) || branch(insn).is_some()
}

/// Where control can go after `insn` at `at`: nowhere after a return or a trap. `None` for a
/// jump through a register. A call goes on behind itself.
pub(crate) fn successors(at: u64, insn: u32) -> Option<Vec<u64>>
{
    let next = at.checked_add(4)?;
    match control(insn) {
        Some(Next::Jump(offset)) => Some(vec![at.checked_add_signed(offset)?]),
        Some(Next::Either(offset)) => Some(vec![at.checked_add_signed(offset)?, next]),
        Some(Next::End) => Some(Vec::new()),
        Some(Next::Register(_)) => None,
        Some(Next::Following) | None => match branch(insn) {
            Some(Branch::JumpRegister(_)) => None,
            _ => Some(vec![next]),
        },
    }
}

/// The registers that some instruction from `start` to `end` may write, reached or not: bit `n`
/// for `x<n>` and for V`n`. `None` when there are too many to read, or one cannot be read.
pub(crate) fn written_between(start: u64, end: u64, read_code: impl Fn(u64) -> Option<u32>) -> Option<(u32, u32)>
{
    if end.checked_sub(start)? / 4 > INSTRUCTION_LIMIT as u64 {
        return None;
    }
    let (mut general, mut vectors) = (0, 0);
    for at in (start..end).step_by(4) {
        let insn = read_code(at)?;
        execute(insn, State::ENTRY, &mut general);
        vectors |= arm64_vector::written(insn);
    }
    Some((general, vectors))
}

/// Where the call `insn` at `at` goes, unless through a register.
pub(crate) fn called(at: u64, insn: u32) -> Option<u64>
{
    match branch(insn)? {
        Branch::Call(offset) => at.checked_add_signed(offset),
        Branch::CallRegister(_) | Branch::JumpRegister(_) => None,
    }
}

/// The place of the address that `code` at `at` jumps to, when it is what a linker makes for a
/// function of another library: `adrp x16, page`, `ldr x16, [x16, #offset]`, `br x16`.
pub(crate) fn jump_table(at: u64, code: &[u8]) -> Option<u64>
{
    let (words, _) = code.as_chunks();
    let [page, load, jump] = words else { return None };
    let [page, load, jump] = [page, load, jump].map(|word| u32::from_le_bytes(*word));
    let is_page = page & 0x9f00_001f == 0x9000_0010;
    let is_load = load & 0xffc0_03ff == 0xf940_0210;
    if !is_page || !is_load || jump != 0xd61f_0200 {
        return None;
    }
    let pages = sign_extend(bits(page, 5, 19) << 2 | bits(page, 29, 2), 21) * 0x1000;
    (at & !0xfff)
        .checked_add_signed(pages)?
        .checked_add(u64::from(bits(load, 10, 12)) * 8)
}

/// The general registers `insn` may write, 31 standing for `sp`.
pub(super) fn writes(insn: u32) -> Vec<u8>
{
    match decode(insn) {
        Some(FrameOp::Neutral { writes }) => writes.into_iter().flatten().collect(),
        Some(FrameOp::Store { writes, .. }) => writes.into_iter().collect(),
        Some(FrameOp::AdjustSp(_) | FrameOp::SpFromFp(_)) => vec![SP],
        Some(FrameOp::FpFromSp(_)) => vec![FP],
        Some(FrameOp::SpAccess {
            load,
            registers,
            indexing,
            ..
        }) => {
            let loaded = registers.into_iter().flatten().filter(|_| load);
            loaded.chain((indexing != Indexing::Offset).then_some(SP)).collect()
        }
        Some(FrameOp::Return | FrameOp::Branch(_)) => Vec::new(),
        None => may_write(insn),
    }
}

/// The registers a function leaves alone for its caller, as far as `written` shows.
pub(crate) fn preserved(written: u32) -> u32
{
    let callee_saved = (Arm64::FIRST_CALLEE_SAVED_INDEX..FP).fold(0, |mask, register| mask | 1 << register);
    callee_saved & !written | 1 << FP
}

#[cfg(test)]
mod tests
{
    use super::*;

    const START: u64 = 0x1000;
    const STP_PUSH: u32 = 0xa9bf_7bfd; // stp x29, x30, [sp, #-16]!
    const MOV_FP_SP: u32 = 0x9100_03fd; // mov x29, sp
    const LDP_POP: u32 = 0xa8c1_7bfd; // ldp x29, x30, [sp], #16
    const LOAD: u32 = 0xf940_0020; // ldr x0, [x1]
    const RET: u32 = 0xd65f_03c0;
    const BR_X2: u32 = 0xd61f_0040;
    const BLR_X8: u32 = 0xd63f_0100;
    const NOP: u32 = 0xd503_201f;

    fn run(code: &[u32]) -> Option<Flow>
    {
        let end = START + code.len() as u64 * 4;
        explore(START, Some(end), |at| {
            code.get(usize::try_from(at - START).ok()? / 4).copied()
        })
    }

    fn states(code: &[u32], index: u64) -> Vec<State>
    {
        run(code).expect("explored").at(START + index * 4).to_vec()
    }

    #[test]
    fn successors_are_those_of_each_kind_of_branch()
    {
        let pc = 0x1_0000_4000_u64;
        let at = |offset: i64| pc.checked_add_signed(offset).unwrap();
        for (name, word, expected) in [
            ("nop", 0xd503_201f_u32, Some(vec![at(4)])),
            ("mov x0, x1", 0xaa01_03e0, Some(vec![at(4)])),
            ("svc #0x80", 0xd400_1001, Some(vec![at(4)])),
            ("bl +0x100", 0x9400_0040, Some(vec![at(4)])),
            ("blr x8", 0xd63f_0100, Some(vec![at(4)])),
            ("b +0x100", 0x1400_0040, Some(vec![at(0x100)])),
            ("b -8", 0x17ff_fffe, Some(vec![at(-8)])),
            ("b.ne +0x10", 0x5400_0081, Some(vec![at(0x10), at(4)])),
            ("cbz w0, +0x10", 0x3400_0080, Some(vec![at(0x10), at(4)])),
            ("tbnz w0, #0, +0x10", 0x3700_0080, Some(vec![at(0x10), at(4)])),
            ("ret", 0xd65f_03c0, Some(vec![])),
            ("brk #1", 0xd420_0020, Some(vec![])),
            ("udf #0", 0, Some(vec![])),
            ("br x8", 0xd61f_0100, None),
        ] {
            assert_eq!(successors(pc, word), expected, "{name}");
        }
    }

    #[test]
    fn a_call_goes_to_its_offset_or_through_the_linkers_table()
    {
        assert_eq!(called(START, 0x9400_0040), Some(START + 0x100)); // bl +0x100
        assert_eq!(called(START, 0x97ff_fffc), Some(START - 0x10)); // bl -0x10
        assert_eq!(called(START, BLR_X8), None);
        assert_eq!(called(START, 0x1400_0040), None); // b +0x100

        let table = |words: [u32; 3]| jump_table(0x1_0000_4abc, words.map(u32::to_le_bytes).as_flattened());
        // adrp x16, +0x5000; ldr x16, [x16, #0x18]; br x16
        let stub = [0xb000_0030, 0xf940_0e10, 0xd61f_0200];
        assert_eq!(table(stub), Some(0x1_0000_9018));
        assert_eq!(table([NOP, stub[1], stub[2]]), None);
        assert_eq!(table([stub[0], LOAD, stub[2]]), None);
        assert_eq!(table([stub[0], stub[1], BR_X2]), None);
        assert_eq!(jump_table(START, &stub[0].to_le_bytes()), None);
    }

    #[test]
    fn an_instruction_writes_its_destination_and_a_base_it_moves()
    {
        for (insn, registers) in [
            (STP_PUSH, vec![31]),
            (0xf841_07e3, vec![3, 31]), // ldr x3, [sp], #0x10
            (0xa941_10a3, vec![3, 4]),  // ldp x3, x4, [x5, #0x10]
            (0x8b02_0026, vec![6]),     // add x6, x1, x2
            (MOV_FP_SP, vec![29]),
            (0xd101_03ff, vec![31]), // sub sp, sp, #0x40
        ] {
            let mut written = writes(insn);
            written.sort_unstable();
            assert!(
                registers.iter().all(|register| written.contains(register)),
                "{insn:#x}: {written:?}"
            );
        }
        assert_eq!(writes(RET), Vec::<u8>::new());
    }

    #[test]
    fn a_branch_before_the_access_leaves_the_link_register_alone()
    {
        // cbz x2, +16 / ldp q0, q1, [x1], #32 / cmp x2, #8 / b.hs -8 / ldr x0, [x1] / ret
        let code = [0xb400_0082, 0xacc1_0420, 0xf100_205f, 0x54ff_ffc2, LOAD, RET];
        assert_eq!(states(&code, 4), [State::ENTRY]);
        assert_eq!(run(&code).unwrap().written & (1 << 1), 1 << 1);
    }

    #[test]
    fn the_frame_is_followed_from_push_to_pop()
    {
        let code = [STP_PUSH, MOV_FP_SP, BLR_X8, LOAD, LDP_POP, BR_X2];
        assert_eq!(states(&code, 0), [State::ENTRY]);
        assert!(!states(&code, 1)[0].has_no_frame());
        let built = states(&code, 3);
        assert_eq!((built.len(), built[0].fp, built[0].lr), (1, FramePointer::Record(-16), false));
        assert!(built[0].has_frame_record());
        assert_eq!(states(&code, 5), [State::ENTRY], "given up before the tail call");
        assert_eq!(run(&code).unwrap().jumps, [(START + 20, 2)]);
    }

    #[test]
    fn paths_that_disagree_are_all_kept()
    {
        // cbz x2, +8 / stp x29, x30, [sp, #-16]! / ldr x0, [x1]
        assert_eq!(states(&[0xb400_0042, STP_PUSH, LOAD, RET], 2).len(), 2);
    }

    #[test]
    fn a_jump_with_a_live_frame_can_go_anywhere()
    {
        let code = [STP_PUSH, MOV_FP_SP, BR_X2, LOAD, LDP_POP, RET];
        assert_eq!(states(&code, 3)[0].fp, FramePointer::Record(-16));
        // The same after `br x3` without a frame: which jump goes there is not known.
        let mixed = [0xb400_0042, 0xd61f_0060, STP_PUSH, MOV_FP_SP, BR_X2, LOAD, LDP_POP, RET];
        assert!(run(&mixed).is_none());
        let unknown_end = explore(START, None, |at| code.get(usize::try_from(at - START).ok()? / 4).copied());
        assert!(unknown_end.is_none());
    }

    #[test]
    fn only_the_saved_values_restore_the_caller()
    {
        // stp x29, x30, [sp, #-32]! / ldr x30, [sp, #16] or [sp, #8]
        let from = |load| states(&[0xa9be_7bfd, load, RET], 2)[0].lr;
        assert!(!from(0xf940_0bfe));
        assert!(from(0xf940_07fe));
        // The same slot after `str x0, [sp, #8]`.
        assert!(!states(&[0xa9be_7bfd, 0xf900_07e0, 0xf940_07fe, RET], 3)[0].lr);
        // A frame that is saved but not pointed to (no `mov x29, sp`), and one without x30.
        assert!(!states(&[STP_PUSH, BLR_X8, RET], 1)[0].has_frame_record());
        assert!(!states(&[0xf81f_0ffd, MOV_FP_SP, RET], 2)[0].has_frame_record()); // str x29, [sp, #-16]!
    }

    #[test]
    fn code_that_gives_up_a_frame_it_did_not_build_is_no_function()
    {
        assert!(run(&[LOAD, LDP_POP, RET]).is_none());
    }

    /// #1407: on any path, also where the general registers are left alone.
    #[test]
    fn written_vector_registers_are_those_of_every_path()
    {
        const FADD_D8: u32 = 0x1e68_2928; // fadd d8, d9, d8
        const LDR_D9: u32 = 0xfd40_0009; // ldr d9, [x0]
        const CBZ_2: u32 = 0xb400_0040; // cbz x0, #8
        let flow = run(&[CBZ_2, FADD_D8, LDR_D9, RET]).expect("flow");
        assert_eq!(flow.written_vectors, 0b11 << 8);
        assert_eq!(flow.written, 0);
    }

    /// Also what no path leads to, but nothing outside the range.
    #[test]
    fn written_registers_of_a_range_are_those_of_every_instruction()
    {
        const MOV_X19_1: u32 = 0xd280_0033;
        const MOV_X20_1: u32 = 0xd280_0034;
        const FADD_D8: u32 = 0x1e68_2928;
        const LDR_D9: u32 = 0xfd40_0009; // ldr d9, [x0]
        let code = [MOV_X20_1, RET, MOV_X19_1, FADD_D8, LDR_D9, MOV_X20_1];
        let read = |address: u64| code.get(usize::try_from((address - START) / 4).ok()?).copied();
        let between = |from: u64, to: u64| written_between(START + 4 * from, START + 4 * to, read);
        assert_eq!(between(1, 5), Some((1 << 19, 0b11 << 8)));
        assert_eq!(between(0, 6), Some((0b11 << 19, 0b11 << 8)));
        assert_eq!(between(1, 7), None, "the last one cannot be read");
        assert_eq!(between(2, 1), None);
        let limit = INSTRUCTION_LIMIT as u64;
        let nops = |count: u64| written_between(START, START + 4 * count, |_| Some(NOP));
        assert_eq!((nops(limit), nops(limit + 1)), (Some((0, 0)), None));
    }

    #[test]
    fn what_an_instruction_may_write_is_never_missed()
    {
        const CASES: &[(u32, &[u8])] = &[
            (0x4c00_a03e, &[30, 8, 0]),    // st1 {v30, v31}, [x1]: more than it writes
            (0x4c9f_a03e, &[30, 8, 1]),    // st1 {v30, v31}, [x1], #32
            (0x4e08_3c1e, &[30]),          // mov x30, v0.d[0]
            (0x9e66_001e, &[30]),          // fmov x30, d0
            (0x6e20_8c20, &[]),            // cmeq v0.16b, v1.16b, v0.16b
            (0xd53b_d07e, &[30]),          // mrs x30, tpidrro_el0
            (0xd50b_7420, &[]),            // dc zva, x0
            (0x1910_0440, &[0, 1, 16, 2]), // cpyfp [x0]!, [x16]!, x2!
            (0x043f_57ff, &[FP, LR, SP]),  // addvl sp, sp, #-1
        ];
        for (insn, expected) in CASES {
            assert_eq!(may_write(*insn), *expected, "{insn:#010x}");
        }
        // The base of a store that is written back: str x0, [x19], #8.
        assert_eq!(run(&[0xf800_8660, RET]).expect("flow").written, 1 << 19);
        // An unknown instruction makes the state unknown.
        let after = states(&[0x043f_57ff, NOP, RET], 1);
        assert_eq!((after[0].sp, after[0].fp, after[0].lr), (None, FramePointer::Unknown, false));
    }
}
