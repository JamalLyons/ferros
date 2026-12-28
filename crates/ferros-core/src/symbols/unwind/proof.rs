//! The innermost frame's caller when every path through its function agrees on it (see
//! "Certainty" in the module documentation).

use super::walk::hinted;
use super::{Cursor, FRAME_POINTER, Hinted, MemoryAccess, StackUnwinder, UnwindStep};
use crate::arch::arm64_flow::{self, FramePointer, preserved};
use crate::types::{Address, Architecture, FrameStatus};

impl<M: MemoryAccess> StackUnwinder<'_, M>
{
    /// The caller of a frame stopped at an instruction: the link register when no path to the
    /// pc has built a frame or changed it, the frame record when every path has built one.
    /// `None` when the paths disagree or cannot be followed.
    pub(super) fn proven_step(&self, cursor: &Cursor) -> Option<UnwindStep>
    {
        if cursor.is_caller || self.arch.architecture() != Architecture::Arm64 {
            return None;
        }
        let (start, end) = self.function_of(cursor)?;
        let read = |address| self.memory.read_u32(Address::new(address)).ok();
        let flow = arm64_flow::explore(start.value(), end.map(Address::value), read)?;
        let states = flow.at(cursor.regs.pc.value());
        let first = states.first()?;
        if states.iter().all(|state| matches!(state.fp, FramePointer::Record(_))) {
            let step = self.frame_pointer_step(cursor)?;
            return Some(UnwindStep { certain: true, ..step });
        }
        if states.len() > 1 || !first.lr || first.fp != FramePointer::Caller {
            return None;
        }
        let link = self.arch.link_register(&cursor.regs)?;
        let mut next = cursor.regs.clone();
        next.pc = self.arch.strip_pointer_auth(link);
        next.sp = Address::new(cursor.regs.sp.value().checked_add_signed(first.sp?.checked_neg()?)?);
        Some(UnwindStep {
            next,
            known: cursor.known & (FRAME_POINTER | preserved(flow.written)),
            status: FrameStatus::InstructionAnalysis,
            certain: true,
        })
    }

    /// The function the frame is stopped in: its start, and the next function's if known.
    fn function_of(&self, cursor: &Cursor) -> Option<(Address, Option<Address>)>
    {
        let pc = cursor.regs.pc;
        if let Some(&function) = self.functions.and_then(|functions| functions.get(&pc)) {
            return Some(function);
        }
        let image = self.symbols.image_for_address(pc)?;
        let Hinted::Hint { start, .. } = hinted(&image, pc) else {
            return None;
        };
        let start = self.function_start(&image, cursor, start);
        Some((start, self.function_end(start)))
    }
}
