//! A frame's caller when every path through its function agrees on it (see "Certainty" in the
//! module documentation).

use super::{Cursor, FRAME_POINTER, FunctionRange, MemoryAccess, StackUnwinder, UnwindStep};
use crate::arch::arm64_flow::{self, Flow, FramePointer, State, preserved};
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
        let flow = self.flow(&self.function_of(cursor.regs.pc)?)?;
        let states = flow.at(cursor.regs.pc.value());
        let first = states.first()?;
        if states.iter().all(|state| state.has_frame_record()) {
            let step = self.frame_pointer_step(cursor)?;
            return Some(UnwindStep { certain: true, ..step });
        }
        let untouched = |state: &State| state.lr && state.fp == FramePointer::Caller && state.sp == first.sp;
        if !states.iter().all(untouched) {
            return None;
        }
        let link = self.arch.link_register(&cursor.regs)?;
        let mut next = cursor.regs.clone();
        next.pc = self.arch.strip_pointer_auth(link);
        next.sp = Address::new(cursor.regs.sp.value().checked_add_signed(first.sp?.checked_neg()?)?);
        Some(UnwindStep {
            next,
            known: cursor.known & (FRAME_POINTER | preserved(flow.written)),
            vectors: cursor.vectors.without(flow.written_vectors),
            status: FrameStatus::InstructionAnalysis,
            certain: true,
        })
    }

    /// Whether a function has built its frame record on every path to `call`, its call
    /// instruction. The frame-pointer chain then gives its caller.
    pub(crate) fn has_frame_record_at(&self, call: Address) -> bool
    {
        if self.arch.architecture() != Architecture::Arm64 {
            return false;
        }
        let flow = self.function_of(call).and_then(|function| self.flow(&function));
        flow.is_some_and(|flow| {
            let states = flow.at(call.value());
            !states.is_empty() && states.iter().all(|state| state.has_frame_record())
        })
    }

    /// What the function that contains `pc` may write on its way there, as [`Flow`] counts it,
    /// and whether it can get there with something else than the return address in the link
    /// register. The first is `None` when the function's extent or instructions are not known.
    pub(super) fn writes_around(&self, pc: Address) -> (Option<(u32, u32)>, bool)
    {
        let Some(function) = self.function_of(pc) else {
            return (None, false);
        };
        if let Some(flow) = self.flow(&function)
            && let states = flow.at(pc.value())
            && !states.is_empty()
        {
            let changes_link = states.iter().any(|state| !state.lr);
            return (Some((flow.written, flow.written_vectors)), changes_link);
        }
        // Too many paths, or a place only a jump table leads to: whatever is in the function.
        let read = |address| self.memory.read_u32(Address::new(address)).ok();
        let written = |end: Address| arm64_flow::written_between(function.start.value(), end.value(), read);
        (function.end.and_then(written), false)
    }

    fn flow(&self, function: &FunctionRange) -> Option<Flow>
    {
        let read = |address| self.memory.read_u32(Address::new(address)).ok();
        arm64_flow::explore(function.start.value(), function.end.map(Address::value), read)
    }

    /// The function containing `address`, when its start is confirmed.
    fn function_of(&self, address: Address) -> Option<FunctionRange>
    {
        let known = self.functions.and_then(|functions| functions.get(&address)).copied();
        known
            .or_else(|| self.described_function(address))
            .filter(|function| function.confirmed && !self.is_run_into(function))
    }

    /// Whether the function before `function` runs into it with a frame. The start is then a
    /// label inside one function: assembly code can have those in its symbols, and the linker in
    /// the list of function starts.
    pub(super) fn is_run_into(&self, function: &FunctionRange) -> bool
    {
        const MOST_PADDING: u64 = 16;
        const NOP: u32 = 0xd503_201f;

        let Some(before) = function.before else {
            return function.label;
        };
        let start = function.start.value();
        let read = |address| self.memory.read_u32(Address::new(address)).ok();
        if let Some(flow) = arm64_flow::explore(before.value(), Some(start), read) {
            return flow.runs_into.contains(&start);
        }
        // For a listed start it is enough that nothing falls through to it.
        let last = (1..=MOST_PADDING)
            .filter_map(|back| read(start.checked_sub(back * 4)?))
            .find(|&insn| insn != NOP);
        function.label || !last.is_some_and(arm64_flow::ends_flow)
    }

    /// The function containing `address` as debug information describes it.
    fn described_function(&self, address: Address) -> Option<FunctionRange>
    {
        let image = self.symbols.image_for_address(address)?;
        let range = image.function_index().ok()?.entry_range(image.file_address(address)?)?;
        Some(FunctionRange {
            start: image.runtime_address(range.start)?,
            end: image.runtime_address(range.end),
            before: None,
            label: false,
            confirmed: true,
        })
    }
}
