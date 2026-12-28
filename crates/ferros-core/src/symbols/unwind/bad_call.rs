//! The caller of a call through a bad function pointer.
//!
//! The thread is then stopped at an address that holds no code, before anything ran there: no
//! frame was built, the link register still holds the return address, and `fp` is still the
//! calling function's. The frame-pointer chain would skip that function.
//!
//! A pc outside code does not prove a call: a function can also return to a damaged address
//! or jump through a damaged table, and the link register then holds something older. So the
//! instructions must show how the thread got there ([`Cursor`]'s registers are untouched):
//!
//! - the instruction before the return address is `blr xN`, and `xN` holds the pc; or
//! - it is `bl f`, and `f` reaches a `br xN` with the pc in `xN` and without a frame: a tail
//!   call, or the stub of a function in a library that is missing. The caller of `f` is then
//!   the caller. A jump out of a function that still has its frame proves nothing.
//!
//! One case cannot be told apart. After a call through `xN` that returned, a jump through the
//! same register (`goto *p` in C, which has no counterpart in Rust) to an address without code
//! leaves the registers and the stack exactly as if the call had gone there. When the call left
//! the bad address in `xN`, the function is right, but the line is that of the earlier call.

use super::{Cursor, MemoryAccess, StackUnwinder, UnwindStep};
use crate::arch::arm64_branch::{Branch, branch};
use crate::arch::{Arm64, arm64_flow};
use crate::types::{Address, Architecture};

impl<M: MemoryAccess> StackUnwinder<'_, M>
{
    /// Whether the frame is stopped at an address that is not code, and may have been called.
    /// Never for a caller frame, whose pc was checked when it was found.
    pub(super) fn is_outside_code(&self, cursor: &Cursor) -> bool
    {
        !cursor.is_caller
            && self
                .arch
                .link_register(&cursor.regs)
                .is_some_and(|link| link != Address::ZERO)
            && !self.memory.is_executable(cursor.regs.pc)
    }

    /// The caller of a frame stopped outside code, when the instructions prove that a call
    /// went there (see the module documentation).
    pub(super) fn bad_call_step(&self, cursor: &Cursor) -> Option<UnwindStep>
    {
        if self.arch.architecture() != Architecture::Arm64 {
            return None;
        }
        let link = self.arch.strip_pointer_auth(self.arch.link_register(&cursor.regs)?);
        let call = Address::new(link.value().checked_sub(4)?);
        if !self.memory.is_executable(call) {
            return None;
        }
        let called = match branch(self.memory.read_u32(call).ok()?)? {
            Branch::CallRegister(register) => self.holds_pc(cursor, register),
            Branch::Call(offset) => self.tail_calls_pc(cursor, Address::new(call.value().checked_add_signed(offset)?)),
            Branch::JumpRegister(_) => false,
        };
        if called { self.entry_step(cursor) } else { None }
    }

    /// Whether register `x<register>` holds the pc. `x30` does not count: the call replaced it.
    fn holds_pc(&self, cursor: &Cursor, register: u8) -> bool
    {
        let register = usize::from(register);
        let value = match register {
            Arm64::FRAME_POINTER_INDEX => Some(cursor.regs.fp.value()),
            0..Arm64::FRAME_POINTER_INDEX => cursor.regs.general.get(register).copied(),
            _ => None,
        };
        value.is_some_and(|value| self.arch.strip_pointer_auth(Address::new(value)) == cursor.regs.pc)
    }

    /// Whether the function that starts at `function` jumps, having no frame, through a register
    /// that holds the pc, and never does so with a frame.
    fn tail_calls_pc(&self, cursor: &Cursor, function: Address) -> bool
    {
        let read = |address| self.memory.read_u32(Address::new(address)).ok();
        let Some(flow) = arm64_flow::explore(function.value(), self.function_end(function).map(Address::value), read) else {
            return false;
        };
        let mut states = flow
            .jumps
            .iter()
            .filter(|&&(_, register)| self.holds_pc(cursor, register))
            .flat_map(|&(at, _)| flow.at(at))
            .peekable();
        states.peek().is_some() && states.all(|state| state.has_no_frame())
    }

    /// The start of the function after the one that starts at `function`, from debug
    /// information.
    pub(super) fn function_end(&self, function: Address) -> Option<Address>
    {
        let image = self.symbols.image_for_address(function)?;
        let start = image.file_address(function)?;
        let index = image.function_index().ok()?;
        let starts = index.starts();
        let next = starts.partition_point(|&other| other <= start);
        // The function itself must be known too, or `next` may belong to another one.
        if starts.get(next.checked_sub(1)?) != Some(&start) {
            return None;
        }
        image.runtime_address(*starts.get(next)?)
    }
}

#[cfg(test)]
mod tests
{
    use super::super::test_support::{ARCH, FakeMemory, regs};
    use super::super::*;
    use crate::objfile::mock::MockObjectFormat;
    use crate::symbols::SymbolCache;
    use crate::types::ThreadId;

    const CALL: u64 = 0x4000_0100;
    const BLR_X8: u64 = 0xd63f_0100;
    const BAD: u64 = 0x5_0000_0000;

    /// The pcs of a trace of a thread at `pc` whose link register follows the instruction
    /// `call`, with `x8` as given. Its frame record returns to 0x4000_0200.
    fn trace(pc: u64, x8: u64, call: u64) -> Vec<u64>
    {
        let mut memory = FakeMemory {
            code: Some((0x4000_0000, 0x4000_1000)),
            ..FakeMemory::default()
        };
        memory.words.insert(CALL, call);
        memory.words.insert(0x1000, 0);
        memory.words.insert(0x1008, 0x4000_0200);
        let mut regs = regs(pc, 0xf00, 0x1000, CALL + 4);
        regs.general[8] = x8;
        let symbols = SymbolCache::new(MockObjectFormat::shared());
        let frames = StackUnwinder::new(&ARCH, &symbols, &memory)
            .unwind(ThreadId::new(1), &regs, 16)
            .expect("unwind");
        frames.iter().map(|frame| frame.pc.value()).collect()
    }

    #[test]
    fn the_function_that_called_a_bad_pointer_is_the_caller()
    {
        assert_eq!(trace(BAD, BAD, BLR_X8), [BAD, CALL + 4, 0x4000_0200]);
        assert_eq!(trace(0, 0, BLR_X8), [0, CALL + 4, 0x4000_0200]);
    }

    /// Without the proof the link register is not used; the frame record still is.
    #[test]
    fn a_link_register_without_a_matching_call_is_not_a_caller()
    {
        // `blr x8` with another address in `x8`, `br x8`, `blr x30` and `nop`.
        for (x8, call) in [(BAD + 4, BLR_X8), (BAD, 0xd61f_0100), (BAD, 0xd63f_03c0), (BAD, 0xd503_201f)] {
            assert_eq!(trace(BAD, x8, call), [BAD, 0x4000_0200], "{call:#x}");
        }
        // Inside code the rule does not apply.
        assert_eq!(trace(0x4000_0800, 0x4000_0800, BLR_X8), [0x4000_0800, 0x4000_0200]);
    }
}
