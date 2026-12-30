//! Frame walk strategies beyond CFI: unwind hints, instruction analysis, frame-pointer
//! chain, and signal trampolines.

use gimli::Register;

use super::{ALL_GENERAL, Cursor, FRAME_POINTER, Hinted, LINK_REGISTER, MemoryAccess, StackUnwinder, UnwindStep};
use crate::arch::Arm64;
use crate::arch::arm64_flow::preserved;
use crate::arch::arm64_frame::{self, FrameRegisters as CodeRegisters};
use crate::objfile::SavedRegisterSlots;
use crate::runtime::{SignalContext, TrampolineFrame};
use crate::symbols::BinaryImage;
use crate::types::{Address, Architecture, FrameStatus, PreservedVectors};

impl<'a, M: MemoryAccess> StackUnwinder<'a, M>
{
    /// [`UnwindHint::Leaf`](crate::objfile::UnwindHint::Leaf): a leaf that never saves
    /// `x30` or `fp`. In the innermost frame the caller is the link register and the
    /// caller's `sp` is `sp` plus the leaf's stack allocation. A frameless leaf makes no
    /// calls, so it cannot be a caller frame with a valid return address: as a caller (or
    /// without `x30`) the walk stops here rather than guessing through the frame-pointer
    /// chain.
    pub(super) fn frameless_step(&self, cursor: &Cursor, stack_size: u64, saved: SavedRegisterSlots) -> Option<UnwindStep>
    {
        if cursor.is_caller || cursor.known & LINK_REGISTER == 0 {
            return None;
        }
        let link = self.arch.link_register(&cursor.regs)?;
        let mut next = cursor.regs.clone();
        next.pc = self.arch.strip_pointer_auth(link);
        next.sp = Address::new(cursor.regs.sp.value().checked_add(stack_size)?);
        // The innermost PC may be between stack allocation and the spill instructions.
        // Preserve only registers the hint says the leaf leaves untouched.
        let mut known = cursor.known & (FRAME_POINTER | (self.arch.callee_saved_register_mask() & !saved.mask));
        let mut vectors = cursor.vectors.without(saved.vector_mask);
        // A leaf can keep one of them in another register, which a hint cannot say, so what its
        // instructions write is not the caller's either. When they are not known, neither is
        // whether the leaf wrote one. `fp` stays: the walk goes by it.
        let (written, changes_link) = self.writes_around(cursor.regs.pc);
        let (general, vector) = written.unwrap_or((u32::MAX, u32::MAX));
        known &= FRAME_POINTER | preserved(general);
        vectors.forget(vector);
        Some(UnwindStep {
            next,
            known,
            vectors,
            status: FrameStatus::CfiFallback,
            // Before the allocation, on a path that code_step cannot follow, `sp` is wrong. And
            // the linker gives a `naked` function this hint whatever it does with `x30`.
            certain: stack_size == 0 && !changes_link,
        })
    }

    /// Innermost frame on a function's first instruction: nothing was pushed, so the
    /// caller is the link register with the same `sp` and `fp`.
    pub(super) fn entry_step(&self, cursor: &Cursor) -> Option<UnwindStep>
    {
        if cursor.is_caller || cursor.known & LINK_REGISTER == 0 {
            return None;
        }
        let link = self.arch.link_register(&cursor.regs)?;
        let mut next = cursor.regs.clone();
        next.pc = self.arch.strip_pointer_auth(link);
        Some(UnwindStep {
            next,
            known: cursor.known & self.arch.callee_saved_register_mask(),
            vectors: cursor.vectors,
            status: FrameStatus::CfiFallback,
            certain: true,
        })
    }

    /// The innermost frame's caller in code outside every loaded image, from its
    /// function's start in a symbol table: the link register on the first instruction,
    /// else [`code_step`](Self::code_step). `None` for a caller frame or a pc without a
    /// known start.
    pub(super) fn symbol_table_step(&self, cursor: &Cursor) -> Option<UnwindStep>
    {
        if cursor.is_caller {
            return None;
        }
        let function = *self.functions?.get(&cursor.regs.pc)?;
        let step = if function.start == cursor.regs.pc {
            self.entry_step(cursor)
        } else {
            self.code_step(cursor, function.start)
        }?;
        Some(UnwindStep {
            certain: function.confirmed && !function.label && !self.is_run_into(&function),
            ..step
        })
    }

    /// [`entry_step`](Self::entry_step) when the image has no hint: the entry is
    /// recognized from the DWARF function index.
    pub(super) fn dwarf_entry_step(&self, image: &BinaryImage, cursor: &Cursor) -> Option<UnwindStep>
    {
        if !self.is_dwarf_function_start(image, cursor) {
            return None;
        }
        self.entry_step(cursor)
    }

    /// Whether the innermost frame's pc is the first instruction of a function in the
    /// image's DWARF function index. Always `false` for a caller frame.
    pub(super) fn is_dwarf_function_start(&self, image: &BinaryImage, cursor: &Cursor) -> bool
    {
        if cursor.is_caller {
            return false;
        }
        let Some(file) = image.file_address(cursor.regs.pc) else {
            return false;
        };
        image
            .function_index()
            .is_ok_and(|index| index.starts().binary_search(&file).is_ok())
    }

    /// The start of the function containing the innermost frame's pc: the later of the
    /// hint's first function (`entry_start`) and the nearest DWARF function start at or
    /// below the pc, since a table may merge adjacent functions into one entry.
    pub(super) fn function_start(&self, image: &BinaryImage, cursor: &Cursor, entry_start: Address) -> Address
    {
        let dwarf = image.file_address(cursor.regs.pc).and_then(|file| {
            let index = image.function_index().ok()?;
            let starts = index.starts();
            let at = starts.partition_point(|&start| start <= file).checked_sub(1)?;
            image.runtime_address(*starts.get(at)?)
        });
        dwarf.filter(|&start| start > entry_start).unwrap_or(entry_start)
    }

    /// The innermost frame's caller from the instructions of its function (see the
    /// module documentation, *Prologues and epilogues*): the epilogue from the pc to the
    /// `ret`, else the prologue from `start` to the pc. `None` for a caller frame, a
    /// non-arm64 target, or code that is not understood.
    pub(super) fn code_step(&self, cursor: &Cursor, start: Address) -> Option<UnwindStep>
    {
        if cursor.is_caller || cursor.known != ALL_GENERAL || self.arch.architecture() != Architecture::Arm64 {
            return None;
        }
        let regs = &cursor.regs;
        let mut x = [0; Arm64::GENERAL_REGISTER_COUNT];
        for (slot, value) in x.iter_mut().zip(&regs.general) {
            *slot = *value;
        }
        x[Arm64::FRAME_POINTER_INDEX] = regs.fp.value();
        let current = CodeRegisters {
            x,
            sp: regs.sp.value(),
            known: ALL_GENERAL,
            vectors: cursor.vectors,
        };
        let read_code = |address| self.memory.read_u32(Address::new(address)).ok();
        let read_stack = |address| self.memory.read_u64(Address::new(address)).ok();
        let pc = regs.pc.value();
        let caller = match arm64_frame::epilogue(pc, &current, read_code, read_stack) {
            Some(caller) => caller,
            None => arm64_frame::prologue(start.value(), pc, &current, read_code, read_stack)?,
        };
        if caller.known & LINK_REGISTER == 0 {
            return None;
        }
        let mut next = regs.clone();
        for (slot, value) in next.general.iter_mut().zip(caller.x) {
            *slot = value;
        }
        self.arch
            .set_fp(&mut next, Address::new(caller.x[Arm64::FRAME_POINTER_INDEX]));
        next.sp = Address::new(caller.sp);
        next.pc = self
            .arch
            .strip_pointer_auth(Address::new(caller.x[Arm64::LINK_REGISTER_INDEX]));
        Some(UnwindStep {
            next,
            known: caller.known & self.arch.callee_saved_register_mask(),
            vectors: caller.vectors,
            status: FrameStatus::InstructionAnalysis,
            certain: true,
        })
    }

    /// Follow the frame record at `fp`: `[fp]` is the caller's `fp`, `[fp + 8]` the return
    /// address. Without a function's frame hint, neither the save slots below that
    /// record nor the exact CFA are known.
    pub(super) fn frame_pointer_step(&self, cursor: &Cursor) -> Option<UnwindStep>
    {
        let regs = &cursor.regs;
        if cursor.known & FRAME_POINTER == 0 {
            return None;
        }
        let fp = regs.fp.value();
        if fp == 0 || !fp.is_multiple_of(8) || fp < regs.sp.value() {
            return None;
        }
        let saved_fp = self.memory.read_u64(Address::new(fp)).ok()?;
        let saved_lr = self.memory.read_u64(Address::new(fp.checked_add(8)?)).ok()?;
        // The chain must move up the stack; zero marks its end (checked on the next step).
        if saved_fp != 0 && saved_fp <= fp {
            return None;
        }
        let mut next = regs.clone();
        self.arch.set_fp(&mut next, Address::new(saved_fp));
        next.sp = Address::new(fp.checked_add(16)?);
        next.pc = self.arch.strip_pointer_auth(Address::new(saved_lr));
        // Registers saved below the frame record are not described, so only `fp` is known
        // beyond what the callee left untouched; a frame-record function may have saved and
        // reused x19-x28 and the low halves of V8-V15, so they are unknown too.
        Some(UnwindStep {
            next,
            known: FRAME_POINTER,
            vectors: PreservedVectors::default(),
            status: FrameStatus::CfiFallback,
            certain: false,
        })
    }

    /// Follow a frame record whose hint describes its packed register saves.
    pub(super) fn frame_record_step(&self, cursor: &Cursor, saved: SavedRegisterSlots) -> Option<UnwindStep>
    {
        let mut step = self.frame_pointer_step(cursor)?;
        step.certain = true;
        self.restore_saved_registers(cursor, cursor.regs.fp.value(), saved, &mut step);
        Some(step)
    }

    fn restore_saved_registers(&self, cursor: &Cursor, base: u64, saved: SavedRegisterSlots, step: &mut UnwindStep)
    {
        let callee_saved = self.arch.callee_saved_register_mask() & !FRAME_POINTER;
        step.known |= cursor.known & callee_saved & !saved.mask;
        step.vectors = cursor.vectors.without(saved.vector_mask);

        let mut offset = i64::from(saved.first_offset);
        let mut pending = saved.mask;
        while pending != 0 {
            let register = pending.trailing_zeros();
            let bit = 1 << register;
            pending &= !bit;
            if callee_saved & bit != 0
                && offset <= -8
                && let Some(slot) = base.checked_add_signed(offset)
                && slot >= cursor.regs.sp.value()
                && let Ok(value) = self.memory.read_u64(Address::new(slot))
            {
                #[allow(
                    clippy::cast_possible_truncation,
                    reason = "trailing_zeros of a nonzero 32-bit mask is below 32"
                )]
                self.set_register_value(&mut step.next, Register(register as u16), value);
                step.known |= bit;
            }
            offset -= 8;
        }
        for register in (0u8..32).filter(|register| saved.vector_mask & (1 << register) != 0) {
            if PreservedVectors::contains(register)
                && offset <= -8
                && let Some(slot) = base.checked_add_signed(offset)
                && slot >= cursor.regs.sp.value()
            {
                step.vectors.set(register, self.memory.read_u64(Address::new(slot)).ok());
            }
            offset -= 8;
        }
    }

    /// A caller frame in the platform's signal trampoline: the frame the signal
    /// interrupted, with every register restored from the state the kernel saved (see
    /// [Signal handler frames](super#signal-handler-frames)). `None` for any other frame.
    pub(super) fn signal_frame_step(&self, cursor: &Cursor) -> Option<UnwindStep>
    {
        if !cursor.is_caller || self.arch.architecture() != Architecture::Arm64 {
            return None;
        }
        let frame = TrampolineFrame {
            architecture: Architecture::Arm64,
            pc: cursor.regs.pc,
            sp: cursor.regs.sp,
            fp: (cursor.known & FRAME_POINTER != 0).then_some(cursor.regs.fp),
        };
        let context = self.runtime.signal_context(self.memory, &frame)?;
        self.restore_signal_context(cursor, &context)
    }

    /// The arm64 interrupted frame of `context`, checked as the module documentation says.
    fn restore_signal_context(&self, cursor: &Cursor, context: &SignalContext) -> Option<UnwindStep>
    {
        if context.general.len() < Arm64::FRAME_POINTER_INDEX {
            return None;
        }
        let sp = context.sp;
        // On the interrupted stack the saved state lies below the interrupted `sp`. On an
        // alternate signal stack the interrupted `sp` is on another stack, and may be below
        // the handler's frames; it can never be among them, from the trampoline's `sp` to
        // the end of the saved state.
        let on_alternate_stack = if sp >= context.frame_end.value() {
            false
        } else if sp < cursor.regs.sp.value() {
            true
        } else {
            return None;
        };

        let mut next = cursor.regs.clone();
        next.general.resize(Arm64::GENERAL_REGISTER_COUNT, 0);
        for (slot, &value) in next.general.iter_mut().zip(&context.general).take(Arm64::FRAME_POINTER_INDEX) {
            *slot = value;
        }
        self.arch.set_fp(&mut next, Address::new(context.fp));
        next.general[Arm64::LINK_REGISTER_INDEX] = context.lr;
        next.sp = Address::new(sp);
        next.pc = self.arch.strip_pointer_auth(Address::new(context.pc));
        next.vector.clone_from(&context.vector);
        let step = UnwindStep {
            vectors: PreservedVectors::of(&next.vector),
            next,
            known: ALL_GENERAL,
            status: FrameStatus::Complete,
            certain: true,
        };
        if on_alternate_stack {
            self.accept_alternate_stack(step)
        } else {
            self.accept(cursor, step)
        }
    }

    /// The checks of [`accept`](Self::accept) for the one step that may move the stack
    /// pointer down: from a signal trampoline on an alternate signal stack to the frame the
    /// signal interrupted. The interrupted state comes from a validated context, so instead of
    /// `sp` growing, its `sp` must be a non-zero, 16-byte aligned (arm64 requires it)
    /// address and its pc executable. Later steps compare against the interrupted `sp`.
    fn accept_alternate_stack(&self, step: UnwindStep) -> Option<UnwindStep>
    {
        let next = &step.next;
        if next.pc == Address::ZERO || next.sp == Address::ZERO || !next.sp.value().is_multiple_of(16) {
            return None;
        }
        if !self.memory.is_executable(next.pc) {
            return None;
        }
        Some(step)
    }
}

/// The unwind hint of the function containing `lookup`, if the image has one.
pub(super) fn hinted(image: &BinaryImage, lookup: Address) -> Hinted
{
    match image.unwind_hints().and_then(|hints| hints.lookup(lookup)) {
        Some(entry) => Hinted::Hint {
            hint: entry.hint,
            at_entry: entry.start == lookup,
            start: entry.start,
        },
        None => Hinted::Absent,
    }
}

// ---- Tests ----
#[cfg(test)]
pub(super) mod tests
{
    use std::collections::HashMap;

    use super::super::FunctionRange;
    use super::super::test_support::{ARCH, FakeMemory, RUNTIME, innermost, regs};
    use super::*;
    use crate::arch::Arch;
    use crate::runtime::TargetRuntime;
    use crate::runtime::mock::MockRuntime;
    use crate::symbols::SymbolCache;
    use crate::types::{Registers, ThreadId, VectorRegisterValue};

    fn pcs(memory: &FakeMemory, regs: &Registers) -> Vec<u64>
    {
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        StackUnwinder::new(&ARCH, &symbols, memory)
            .with_runtime(&*RUNTIME)
            .unwind(ThreadId::from(1), regs, 64)
            .expect("unwind")
            .iter()
            .map(|frame| frame.pc.value())
            .collect()
    }

    /// Three frame records; the outermost has a zero fp, which ends the chain.
    fn chain() -> FakeMemory
    {
        let mut memory = FakeMemory::default();
        memory.words.insert(0x1000, 0x1100);
        memory.words.insert(0x1008, 0x4000_0010);
        memory.words.insert(0x1100, 0x1200);
        memory.words.insert(0x1108, 0x4000_0020);
        memory.words.insert(0x1200, 0);
        memory.words.insert(0x1208, 0x4000_0030);
        memory
    }

    #[test]
    fn frame_pointer_chain_ends_at_a_zero_fp()
    {
        let memory = chain();
        assert_eq!(
            pcs(&memory, &regs(0x4000_0000, 0xf00, 0x1000, 0x4000_0abc)),
            [0x4000_0000, 0x4000_0010, 0x4000_0020, 0x4000_0030]
        );
    }

    #[test]
    fn link_register_is_never_used_for_caller_frames()
    {
        // No frame pointer and no CFI: the old link-register fallback produced the LR as a
        // caller and then the LR again at every depth. Now the trace is just frame 0.
        let memory = FakeMemory::default();
        assert_eq!(pcs(&memory, &regs(0x4000_0000, 0xf00, 0, 0x4000_0abc)), [0x4000_0000]);
    }

    #[test]
    fn no_stack_scan_on_an_unreadable_frame_record()
    {
        // The old stack scan read [sp] as a return address when fp was unusable.
        let mut memory = FakeMemory::default();
        memory.words.insert(0xf00, 0x4000_0500);
        assert_eq!(pcs(&memory, &regs(0x4000_0000, 0xf00, 0x2000, 0)), [0x4000_0000]);
    }

    #[test]
    fn pointer_auth_bits_are_stripped_from_saved_return_addresses()
    {
        let mut memory = chain();
        memory.words.insert(0x1008, 0x8012_0000_4000_0010);
        let trace = pcs(&memory, &regs(0x4000_0000, 0xf00, 0x1000, 0));
        assert_eq!(trace[1], 0x4000_0010);
    }

    #[test]
    fn a_decreasing_frame_chain_stops_the_trace()
    {
        let mut memory = chain();
        memory.words.insert(0x1100, 0x1000);
        assert_eq!(pcs(&memory, &regs(0x4000_0000, 0xf00, 0x1000, 0)), [0x4000_0000, 0x4000_0010]);
    }

    #[test]
    fn a_return_address_outside_code_stops_the_trace()
    {
        let mut memory = chain();
        memory.code = Some((0x4000_0000, 0x4000_0021));
        assert_eq!(
            pcs(&memory, &regs(0x4000_0000, 0xf00, 0x1000, 0)),
            [0x4000_0000, 0x4000_0010, 0x4000_0020]
        );
    }

    #[test]
    fn frameless_leaf_returns_through_the_link_register_only_when_innermost()
    {
        let mut memory = FakeMemory::default();
        memory.words.insert(0xf18, 190);
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        // `nop`, `nop`, then `mov x20, #1` and `ret` from the pc on.
        memory.words.insert(0x3fff_fff8, 0xd503_201f_d503_201f);
        memory.words.insert(0x4000_0000, 0xd65f_03c0_d280_0034);
        let functions = HashMap::from([(
            Address::new(0x4000_0000),
            FunctionRange {
                start: Address::new(0x3fff_fff8),
                end: Some(Address::new(0x4000_0008)),
                before: None,
                label: false,
                confirmed: true,
            },
        )]);
        let unknown_function = StackUnwinder::new(&ARCH, &symbols, &memory);
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory)
            .with_runtime(&*RUNTIME)
            .with_functions(&functions);
        let mut regs = regs(0x4000_0000, 0xf00, 0x1000, 0x8012_0000_4000_0abc);
        regs.general[3] = 33;
        regs.general[19] = 19;
        regs.general[20] = 20;
        regs.vector = vectors();
        let saved_mask = (1 << 19) | (1 << 20);
        let saved = SavedRegisterSlots {
            mask: saved_mask,
            vector_mask: 0b11 << 8,
            first_offset: -8,
        };
        let step = unwinder
            .frameless_step(&innermost(regs.clone()), 32, saved)
            .expect("innermost frameless");
        assert_eq!(step.next.pc, Address::new(0x4000_0abc), "PAC bits stripped");
        assert_eq!(step.next.sp, Address::new(0xf20));
        assert_eq!(step.next.fp, Address::new(0x1000), "a leaf leaves fp alone");
        assert_eq!(step.known & (1 << 3), 0, "x3 is caller-saved");
        assert_eq!(step.known & saved_mask, 0, "saved slots may not have been written");
        assert_ne!(step.known & (1 << 21), 0, "the leaf leaves x21 alone");
        assert_eq!(step.known & LINK_REGISTER, 0);
        assert_eq!([8, 9, 10].map(|v| step.vectors.get(v)), [None, None, Some(0x10a)]);
        assert_eq!([7, 16].map(|v| step.vectors.get(v)), [None; 2], "caller-saved");
        // Without the leaf's instructions nothing vouches for them; the walk goes on.
        let step = unknown_function
            .frameless_step(&innermost(regs.clone()), 32, saved)
            .expect("innermost frameless");
        assert_eq!((step.known, step.vectors), (FRAME_POINTER, PreservedVectors::default()));
        assert_eq!(step.next.pc, Address::new(0x4000_0abc));
        let entry = unwinder.entry_step(&innermost(regs.clone())).expect("no allocation");
        assert_eq!(entry.vectors.get(8), Some(0x108));
        assert_ne!(entry.known & (1 << 20), 0, "x20 is known before any allocation");

        let caller = Cursor {
            is_caller: true,
            ..innermost(regs)
        };
        assert!(
            unwinder.frameless_step(&caller, 32, saved).is_none(),
            "a leaf is never a caller"
        );
    }

    /// V0-V31 whose low halves are `0x100 + n` and whose high halves are `0x200 + n`.
    fn vectors() -> Vec<VectorRegisterValue>
    {
        (0..32)
            .map(|index| VectorRegisterValue::from_u128((0x200 + index) << 64 | (0x100 + index)))
            .collect()
    }

    /// #1407: a frame-record hint gives the slots of the saved V registers after those of the
    /// general ones. The bare chain knows of no slot, so it knows no value either.
    #[test]
    fn a_frame_record_hint_restores_saved_vector_registers()
    {
        let mut memory = chain();
        memory.words.extend([(0xff8, 19), (0xff0, 20), (0xfe8, 0x88), (0xfe0, 0x99)]);
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory);
        let mut regs = regs(0x4000_0000, 0xf00, 0x1000, 0);
        regs.vector = vectors();
        let saved = SavedRegisterSlots {
            mask: 0b11 << 19,
            vector_mask: 0b111 << 8,
            first_offset: -8,
        };
        let cursor = innermost(regs);
        let step = unwinder.frame_record_step(&cursor, saved).expect("a frame record");
        assert_eq!((step.next.general[19], step.next.general[20]), (19, 20));
        let low = |step: &UnwindStep| [7, 8, 9, 10, 11, 16].map(|v| step.vectors.get(v));
        // The slot of v10 (0xfd8) cannot be read; v11 is not said to be saved.
        assert_eq!(low(&step), [None, Some(0x88), Some(0x99), None, Some(0x10b), None]);
        // Slots above the frame record are the caller's, not saves.
        let above = SavedRegisterSlots {
            mask: 0,
            vector_mask: 1 << 8,
            first_offset: 8,
        };
        let step = unwinder.frame_record_step(&cursor, above).expect("a frame record");
        assert_eq!(step.vectors.get(8), None);
        let chain = unwinder.frame_pointer_step(&cursor).expect("the chain");
        assert_eq!(low(&chain), [None; 6]);
    }

    /// A handler frame record at 0x1000 returning into the mock trampoline at 0x5000_0044
    /// whose frame record (0x1100) sits right below its saved state; the interrupted frame
    /// is at pc 0x4000_0100 with sp 0x2000, fp 0x2100, lr 0x4000_0aa0, and its own frame
    /// record at 0x2100 returns to 0x4000_0200 (fp chain end).
    fn signal_stack() -> FakeMemory
    {
        let mut memory = FakeMemory::default();
        memory.words.insert(0x1000, 0x1100);
        memory.words.insert(0x1008, 0x5000_0044);
        // The trampoline's frame record: the interrupted fp and x30, not a caller of it.
        memory.words.insert(0x1100, 0x2100);
        memory.words.insert(0x1108, 0x4000_0aa0);
        let context = 0x1110;
        for index in 0..29 {
            memory.words.insert(context + 8 * index, 0x100 + index);
        }
        memory.words.insert(context + MockRuntime::FP, 0x2100);
        memory.words.insert(context + MockRuntime::LR, 0x4000_0aa0);
        memory.words.insert(context + MockRuntime::SP, 0x2000);
        memory.words.insert(context + MockRuntime::PC, 0x8012_0000_4000_0100);
        memory.words.insert(0x2100, 0);
        memory.words.insert(0x2108, 0x4000_0200);
        memory
    }

    #[test]
    fn a_signal_frame_restores_the_interrupted_frame()
    {
        let memory = signal_stack();
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let frames = StackUnwinder::new(&ARCH, &symbols, &memory)
            .with_runtime(&*RUNTIME)
            .unwind(ThreadId::from(1), &regs(0x4000_0000, 0xf00, 0x1000, 0), 64)
            .expect("unwind");
        let pcs: Vec<u64> = frames.iter().map(|frame| frame.pc.value()).collect();
        assert_eq!(pcs, [0x4000_0000, 0x5000_0044, 0x4000_0100, 0x4000_0200]);
        assert_eq!(frames[2].sp, Address::new(0x2000));
        assert_eq!(frames[2].fp, Address::new(0x2100));
        assert_eq!(frames[2].status, FrameStatus::Complete);
        assert_eq!(frames[1].return_address, Some(Address::new(0x4000_0100)));
    }

    #[test]
    fn the_interrupted_frame_keeps_every_register_and_is_not_a_caller()
    {
        let memory = signal_stack();
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory).with_runtime(&*RUNTIME);
        let mut trampoline = Cursor {
            known: 1 << 29,
            is_caller: true,
            ..innermost(regs(0x5000_0044, 0x10f0, 0x1100, 0))
        };
        trampoline.regs.general.clear();
        trampoline.regs.vector = vectors();
        let step = unwinder.signal_frame_step(&trampoline).expect("a signal frame");
        assert!(
            step.next.vector.is_empty(),
            "the trampoline's values are not the interrupted ones"
        );
        assert_eq!(step.vectors, PreservedVectors::default());
        assert_eq!(step.known, ALL_GENERAL);
        assert_eq!(step.next.general[0], 0x100);
        assert_eq!(step.next.general[28], 0x100 + 28);
        assert_eq!(ARCH.link_register(&step.next), Some(Address::new(0x4000_0aa0)));
        assert_eq!(step.next.pc, Address::new(0x4000_0100), "PAC bits stripped");
        // Looked up at its pc, like an innermost frame.
        let interrupted = Cursor {
            regs: step.next,
            known: step.known,
            vectors: step.vectors,
            is_caller: false,
        };
        assert_eq!(unwinder.lookup_address(&interrupted), Address::new(0x4000_0100));
    }

    /// #1407: V0-V31 of the interrupted frame are the saved ones, both halves; its caller has
    /// only what a call preserves, and nothing past the bare chain.
    #[test]
    fn the_interrupted_frame_has_the_saved_vector_registers()
    {
        let mut memory = signal_stack();
        let saved = 0x1110 + MockRuntime::VECTORS;
        for (index, value) in (0..).zip(vectors()) {
            let value = value.as_u128();
            memory
                .words
                .insert(saved + 16 * index, u64::try_from(value & u128::from(u64::MAX)).expect("low"));
            memory
                .words
                .insert(saved + 16 * index + 8, u64::try_from(value >> 64).expect("high"));
        }
        let mut regs = regs(0x4000_0000, 0xf00, 0x1000, 0);
        regs.vector = vec![VectorRegisterValue::from_u128(7); 32];
        let trace = |memory: &FakeMemory| {
            let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
            StackUnwinder::new(&ARCH, &symbols, memory)
                .with_runtime(&*RUNTIME)
                .unwind_stack(ThreadId::from(1), &regs, 64)
                .expect("unwind")
        };
        let known = |trace: &crate::types::StackTrace, frame, vector: u16| {
            let registers = trace.frame_registers(frame).expect("a frame");
            registers.dwarf_vector_register(64 + vector).map(<[u8]>::to_vec)
        };
        let whole = trace(&memory);
        for (vector, value) in (0..).zip(vectors()) {
            assert_eq!(known(&whole, 2, vector), Some(value.bytes().to_vec()), "v{vector}");
            assert_eq!(known(&whole, 3, vector), None, "v{vector}");
        }
        assert_eq!(
            known(&whole, 0, 5),
            Some(vec![7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0])
        );
        assert_eq!((known(&whole, 2, 32), known(&whole, 0, 32)), (None, None));

        // One unreadable word: none of them, and the same frames.
        memory.words.remove(&(saved + 16 * 9 + 8));
        let partial = trace(&memory);
        assert_eq!(partial.frames().len(), whole.frames().len());
        assert!((0..32).all(|vector| known(&partial, 2, vector).is_none()));
    }

    #[test]
    fn a_context_with_too_few_registers_is_ignored()
    {
        /// A runtime that recognizes every frame and returns `general` short of `x28`.
        struct Short;
        impl TargetRuntime for Short
        {
            fn signal_context(&self, _memory: &dyn MemoryAccess, _frame: &TrampolineFrame) -> Option<SignalContext>
            {
                Some(SignalContext {
                    general: vec![0; 28],
                    vector: Vec::new(),
                    fp: 0x2100,
                    lr: 0x4000_0aa0,
                    sp: 0x2000,
                    pc: 0x4000_0100,
                    frame_end: Address::new(0x1200),
                })
            }
        }
        let memory = signal_stack();
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let trampoline = Cursor {
            known: 1 << 29,
            is_caller: true,
            ..innermost(regs(0x5000_0044, 0x10f0, 0x1100, 0))
        };
        assert!(
            StackUnwinder::new(&ARCH, &symbols, &memory)
                .with_runtime(&Short)
                .signal_frame_step(&trampoline)
                .is_none()
        );
    }

    #[test]
    fn a_frame_without_a_signal_frame_is_not_a_trampoline()
    {
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let trampoline = Cursor {
            known: 1 << 29,
            is_caller: true,
            ..innermost(regs(0x5000_0044, 0x10f0, 0x1100, 0))
        };
        // A pc outside the runtime's trampoline.
        let memory = signal_stack();
        let elsewhere = Cursor {
            regs: regs(0x4000_0044, 0x10f0, 0x1100, 0),
            ..trampoline
        };
        assert!(
            StackUnwinder::new(&ARCH, &symbols, &memory)
                .with_runtime(&*RUNTIME)
                .signal_frame_step(&elsewhere)
                .is_none()
        );
        // An unknown frame pointer.
        let unknown_fp = Cursor {
            known: 0,
            ..trampoline.clone()
        };
        assert!(
            StackUnwinder::new(&ARCH, &symbols, &memory)
                .with_runtime(&*RUNTIME)
                .signal_frame_step(&unknown_fp)
                .is_none()
        );
        // Without the platform's runtime no frame is a trampoline.
        assert!(
            StackUnwinder::new(&ARCH, &symbols, &memory)
                .signal_frame_step(&trampoline)
                .is_none()
        );
        // The innermost frame is never a trampoline's caller frame.
        let memory = signal_stack();
        let innermost = Cursor {
            is_caller: false,
            ..trampoline
        };
        assert!(
            StackUnwinder::new(&ARCH, &symbols, &memory)
                .with_runtime(&*RUNTIME)
                .signal_frame_step(&innermost)
                .is_none()
        );
    }

    /// [`signal_stack`] with the signal frame on an alternate signal stack at 0x9000:
    /// the handler's frame record at 0x9000 returns into the trampoline, whose record at
    /// 0x9100 sits right below the signal frame. The interrupted frame (sp 0x2000, fp
    /// 0x2100) is on the thread's own stack, below every frame on the alternate stack.
    pub(in crate::symbols::unwind) fn alternate_signal_stack() -> FakeMemory
    {
        let original = signal_stack();
        let mut memory = FakeMemory::default();
        for (&address, &word) in &original.words {
            let moved = if (0x1000..0x2000).contains(&address) {
                address + 0x8000
            } else {
                address
            };
            memory.words.insert(moved, word);
        }
        memory.words.insert(0x9000, 0x9100);
        memory
    }

    fn alternate_stack_trampoline() -> Cursor
    {
        Cursor {
            known: 1 << 29,
            is_caller: true,
            ..innermost(regs(0x5000_0044, 0x90f0, 0x9100, 0))
        }
    }

    #[test]
    fn a_signal_frame_on_an_alternate_stack_restores_the_interrupted_frame()
    {
        let memory = alternate_signal_stack();
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let frames = StackUnwinder::new(&ARCH, &symbols, &memory)
            .with_runtime(&*RUNTIME)
            .unwind(ThreadId::from(1), &regs(0x4000_0000, 0x8f00, 0x9000, 0), 64)
            .expect("unwind");
        let pcs: Vec<u64> = frames.iter().map(|frame| frame.pc.value()).collect();
        assert_eq!(pcs, [0x4000_0000, 0x5000_0044, 0x4000_0100, 0x4000_0200]);
        assert_eq!(frames[1].sp, Address::new(0x9010));
        assert_eq!(frames[2].sp, Address::new(0x2000), "sp moves down across the signal frame");
        assert_eq!(frames[2].fp, Address::new(0x2100));
        assert_eq!(frames[2].status, FrameStatus::Complete);
        assert_eq!(frames[3].sp, Address::new(0x2110), "checked against the interrupted sp");
    }

    #[test]
    fn after_an_alternate_stack_signal_frame_sp_must_grow_again()
    {
        // The interrupted frame's record links to a record below the interrupted sp
        // (0x2000): the chain is checked against the interrupted frame and ends there.
        let mut memory = alternate_signal_stack();
        memory.words.insert(0x2100, 0x1f00);
        memory.words.insert(0x1f00, 0);
        memory.words.insert(0x1f08, 0x4000_0300);
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let frames = StackUnwinder::new(&ARCH, &symbols, &memory)
            .with_runtime(&*RUNTIME)
            .unwind(ThreadId::from(1), &regs(0x4000_0000, 0x8f00, 0x9000, 0), 64)
            .expect("unwind");
        let pcs: Vec<u64> = frames.iter().map(|frame| frame.pc.value()).collect();
        assert_eq!(pcs, [0x4000_0000, 0x5000_0044, 0x4000_0100]);
    }

    #[test]
    fn an_alternate_stack_signal_frame_still_needs_a_plausible_interrupted_state()
    {
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let context = 0x9110;
        let cursor = alternate_stack_trampoline();
        assert!(
            StackUnwinder::new(&ARCH, &symbols, &alternate_signal_stack())
                .with_runtime(&*RUNTIME)
                .signal_frame_step(&cursor)
                .is_some()
        );
        let rejected = |change: &dyn Fn(&mut FakeMemory)| {
            let mut memory = alternate_signal_stack();
            change(&mut memory);
            StackUnwinder::new(&ARCH, &symbols, &memory)
                .with_runtime(&*RUNTIME)
                .signal_frame_step(&cursor)
                .is_none()
        };
        // An interrupted sp among the handler's frames on the alternate stack.
        assert!(rejected(&|memory| {
            memory.words.insert(context + MockRuntime::SP, 0x9200);
        }));
        // A zero or misaligned interrupted sp.
        assert!(rejected(&|memory| {
            memory.words.insert(context + MockRuntime::SP, 0);
        }));
        assert!(rejected(&|memory| {
            memory.words.insert(context + MockRuntime::SP, 0x2008);
        }));
        // An interrupted pc outside code.
        assert!(rejected(&|memory| {
            memory.code = Some((0x4000_0000, 0x4000_0100));
        }));
        // An unreadable context.
        assert!(rejected(&|memory| {
            memory.words.remove(&(context + 8 * 7));
        }));
    }

    #[test]
    fn a_corrupt_alternate_stack_context_cannot_loop_the_trace()
    {
        // The saved context points back at the handler's own frame on the alternate
        // stack, so taking it again and again would repeat the same frames until
        // `max_frames`. Only the first downward signal step is taken.
        let mut memory = alternate_signal_stack();
        let context = 0x9110;
        memory.words.insert(context + MockRuntime::SP, 0x8f00);
        memory.words.insert(context + MockRuntime::FP, 0x9000);
        memory.words.insert(context + MockRuntime::PC, 0x4000_0000);
        let trace = pcs(&memory, &regs(0x4000_0000, 0x8f00, 0x9000, 0));
        assert!(trace.len() < 8, "the trace loops: {trace:x?}");
        assert_eq!(
            trace.iter().filter(|&&pc| pc == 0x5000_0044).count(),
            2,
            "the trampoline is reached at most twice: {trace:x?}"
        );
    }

    #[test]
    fn a_decreasing_sp_is_rejected_on_any_step_but_the_signal_frame()
    {
        // The same downward move as the alternate-stack signal step (from 0x9000 to the
        // 0x1f00 region), through a frame record instead: the record at 0x9000 is not
        // followed.
        let mut memory = FakeMemory::default();
        memory.words.insert(0x8f00, 0x9000);
        memory.words.insert(0x8f08, 0x4000_0010);
        memory.words.insert(0x9000, 0x1f00);
        memory.words.insert(0x9008, 0x4000_0020);
        memory.words.insert(0x1f00, 0);
        memory.words.insert(0x1f08, 0x4000_0030);
        assert_eq!(
            pcs(&memory, &regs(0x4000_0000, 0x8e00, 0x8f00, 0)),
            [0x4000_0000, 0x4000_0010]
        );

        // Any other step that would restore that state (a CFI row, for example) is
        // rejected by `accept`, which the signal step bypasses only on an alternate stack.
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let memory = alternate_signal_stack();
        let unwinder = StackUnwinder::new(&ARCH, &symbols, &memory).with_runtime(&*RUNTIME);
        let caller = alternate_stack_trampoline();
        let signal = unwinder.signal_frame_step(&caller).expect("the alternate-stack signal step");
        assert_eq!(signal.next.sp, Address::new(0x2000));
        assert!(
            unwinder.accept(&caller, signal).is_none(),
            "accept keeps sp monotonic for every other step"
        );
    }

    #[test]
    fn max_frames_limits_the_trace()
    {
        let memory = chain();
        let symbols = SymbolCache::new(crate::objfile::mock::MockObjectFormat::shared());
        let frames = StackUnwinder::new(&ARCH, &symbols, &memory)
            .with_runtime(&*RUNTIME)
            .unwind(ThreadId::from(1), &regs(0x4000_0000, 0xf00, 0x1000, 0), 2)
            .expect("unwind");
        assert_eq!(frames.len(), 2);
        assert_eq!(frames[1].index, 1);
        assert_eq!(frames[0].return_address, Some(Address::new(0x4000_0010)));
    }
}
