//! Unit tests of the prologue and epilogue analysis, on encoded instructions.

use std::collections::HashMap;

use super::*;

// Encodings from `clang -arch arm64 -c` and `objdump -d`.
const SUB_SP_0X20: u32 = 0xD100_83FF;
const STP_FP_LR_SP_0X10: u32 = 0xA901_7BFD;
const ADD_FP_SP_0X10: u32 = 0x9100_43FD;
const STP_FP_LR_PRE_M0X10: u32 = 0xA9BF_7BFD;
const MOV_FP_SP: u32 = 0x9100_03FD;
const LDP_FP_LR_SP_0X10: u32 = 0xA941_7BFD;
const ADD_SP_0X20: u32 = 0x9100_83FF;
const LDP_FP_LR_POST_0X10: u32 = 0xA8C1_7BFD;
const RET: u32 = 0xD65F_03C0;
const RETAB: u32 = 0xD65F_0FFF;
const RETAA: u32 = 0xD65F_0BFF;
const PACIBSP: u32 = 0xD503_237F;
const AUTIBSP: u32 = 0xD503_23FF;
const NOP: u32 = 0xD503_201F;
const STP_X20_X19_PRE_M0X20: u32 = 0xA9BE_4FF4;
const LDP_X20_X19_POST_0X20: u32 = 0xA8C2_4FF4;
const STP_D9_D8_PRE_M0X10: u32 = 0x6DBF_23E9;
const LDP_D9_D8_POST_0X10: u32 = 0x6CC1_23E9;
const STR_X19_PRE_M0X10: u32 = 0xF81F_0FF3;
const LDR_X19_POST_0X10: u32 = 0xF841_07F3;
const LDR_X19_SP_8: u32 = 0xF940_07F3;
const STR_X19_SP_8: u32 = 0xF900_07F3;
const SUB_SP_FP_0X10: u32 = 0xD100_43BF;
const MOV_SP_FP: u32 = 0x9100_03BF;
const SUB_SP_0X1000: u32 = 0xD140_07FF;
const B: u32 = 0x1400_0000;
const BR_X16: u32 = 0xD61F_0200;
const BLR_X8: u32 = 0xD63F_0100;
const BL: u32 = 0x9400_0000;
const RET_X1: u32 = 0xD65F_0020;
const MOV_X8_X0: u32 = 0xAA00_03E8;
const LDR_W0_SP_0XC: u32 = 0xB940_0FE0;
const ADD_FP_FP_0X10: u32 = 0x9100_43BD;
const BRK_0: u32 = 0xD420_0000;
const SVC_0X80: u32 = 0xD400_1001;
const CMP_X0_8: u32 = 0xF100_201F;
const ADRP_X0: u32 = 0x9000_0000;

fn neutral(writes: &[u8]) -> Option<FrameOp>
{
    let mut array = [None; 3];
    for (slot, &register) in array.iter_mut().zip(writes) {
        *slot = Some(register);
    }
    Some(FrameOp::Neutral { writes: array })
}

fn access(load: bool, registers: [Option<u8>; 2], size: u8, offset: i64, indexing: Indexing) -> Option<FrameOp>
{
    // The tests' single-register forms name one general register; the SIMD pairs name none.
    let count = if registers[1].is_some() || registers[0].is_none() {
        2
    } else {
        1
    };
    Some(FrameOp::SpAccess {
        load,
        registers,
        count,
        size,
        offset,
        indexing,
    })
}

#[test]
fn decodes_frame_setup_and_teardown()
{
    assert_eq!(decode(SUB_SP_0X20), Some(FrameOp::AdjustSp(-0x20)));
    assert_eq!(decode(ADD_SP_0X20), Some(FrameOp::AdjustSp(0x20)));
    assert_eq!(decode(SUB_SP_0X1000), Some(FrameOp::AdjustSp(-0x1000)));
    assert_eq!(decode(ADD_FP_SP_0X10), Some(FrameOp::FpFromSp(0x10)));
    assert_eq!(decode(MOV_FP_SP), Some(FrameOp::FpFromSp(0)));
    assert_eq!(decode(MOV_SP_FP), Some(FrameOp::SpFromFp(0)));
    assert_eq!(decode(SUB_SP_FP_0X10), Some(FrameOp::SpFromFp(-0x10)));
    let pair = [Some(29), Some(30)];
    assert_eq!(decode(STP_FP_LR_SP_0X10), access(false, pair, 8, 0x10, Indexing::Offset));
    assert_eq!(decode(STP_FP_LR_PRE_M0X10), access(false, pair, 8, -0x10, Indexing::PreIndex));
    assert_eq!(decode(LDP_FP_LR_SP_0X10), access(true, pair, 8, 0x10, Indexing::Offset));
    assert_eq!(decode(LDP_FP_LR_POST_0X10), access(true, pair, 8, 0x10, Indexing::PostIndex));
    let callee = [Some(20), Some(19)];
    assert_eq!(
        decode(STP_X20_X19_PRE_M0X20),
        access(false, callee, 8, -0x20, Indexing::PreIndex)
    );
    assert_eq!(
        decode(LDP_X20_X19_POST_0X20),
        access(true, callee, 8, 0x20, Indexing::PostIndex)
    );
    assert_eq!(
        decode(STP_D9_D8_PRE_M0X10),
        access(false, [None, None], 8, -0x10, Indexing::PreIndex)
    );
    assert_eq!(
        decode(LDP_D9_D8_POST_0X10),
        access(true, [None, None], 8, 0x10, Indexing::PostIndex)
    );
    let x19 = [Some(19), None];
    assert_eq!(decode(STR_X19_PRE_M0X10), access(false, x19, 8, -0x10, Indexing::PreIndex));
    assert_eq!(decode(LDR_X19_POST_0X10), access(true, x19, 8, 0x10, Indexing::PostIndex));
    assert_eq!(decode(LDR_X19_SP_8), access(true, x19, 8, 8, Indexing::Offset));
    assert_eq!(decode(STR_X19_SP_8), access(false, x19, 8, 8, Indexing::Offset));
    assert_eq!(decode(LDR_W0_SP_0XC), access(true, [Some(0), None], 4, 0xc, Indexing::Offset));
}

#[test]
fn decodes_returns_and_hints()
{
    for insn in [RET, RETAA, RETAB] {
        assert_eq!(decode(insn), Some(FrameOp::Return), "{insn:#x}");
    }
    for insn in [PACIBSP, AUTIBSP, NOP] {
        assert_eq!(decode(insn), neutral(&[]), "{insn:#x}");
    }
}

#[test]
fn neutral_instructions_report_their_destination()
{
    assert_eq!(decode(MOV_X8_X0), neutral(&[8]));
    assert_eq!(decode(CMP_X0_8), neutral(&[]));
    assert_eq!(decode(ADRP_X0), neutral(&[0]));
}

#[test]
fn control_flow_and_unmodelled_frame_writes_are_not_understood()
{
    assert_eq!(decode(B), Some(FrameOp::Branch(0)));
    assert_eq!(decode(0x1400_0002), Some(FrameOp::Branch(8)));
    assert_eq!(decode(0x17FF_FFFF), Some(FrameOp::Branch(-4)));
    for insn in [BL, BR_X16, BLR_X8, RET_X1, BRK_0, ADD_FP_FP_0X10] {
        assert_eq!(decode(insn), None, "{insn:#x}");
    }
}

#[test]
fn a_system_call_writes_only_its_result_registers()
{
    // `svc #0x80`: the stub before its prologue (`__pthread_kill`) stays analysable.
    assert_eq!(decode(SVC_0X80), neutral(&[0, 1]));
    let machine = Machine::new(&[MOV_X8_X0, SVC_0X80, NOP]);
    let state = machine.prologue(2, &registers(0x1000, 0x2000, 0x4444)).expect("caller");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x4444));
}

/// Code at 0x1000, one instruction per word; the stack as 64-bit words.
struct Machine
{
    code: Vec<u32>,
    stack: HashMap<u64, u64>,
}

const CODE: u64 = 0x1000;

impl Machine
{
    fn new(code: &[u32]) -> Self
    {
        Self {
            code: code.to_vec(),
            stack: HashMap::new(),
        }
    }

    fn read_code(&self) -> impl Fn(u64) -> Option<u32> + '_
    {
        |address| {
            let index = usize::try_from(address.checked_sub(CODE)? / 4).ok()?;
            self.code.get(index).copied()
        }
    }

    fn read_stack(&self) -> impl Fn(u64) -> Option<u64> + '_
    {
        |address| self.stack.get(&address).copied()
    }

    fn epilogue(&self, index: u64, registers: &FrameRegisters) -> Option<FrameRegisters>
    {
        epilogue(CODE + index * 4, registers, self.read_code(), self.read_stack())
    }

    fn prologue(&self, index: u64, registers: &FrameRegisters) -> Option<FrameRegisters>
    {
        prologue(CODE, CODE + index * 4, registers, self.read_code(), self.read_stack())
    }
}

fn registers(sp: u64, fp: u64, lr: u64) -> FrameRegisters
{
    let mut x = [0; 31];
    x[19] = 0x1919;
    x[29] = fp;
    x[30] = lr;
    FrameRegisters {
        x,
        sp,
        known: (1 << 31) - 1,
        vectors: vectors(&[(8, 0x88), (9, 0x99), (10, 0xaa)]),
    }
}

fn vectors(known: &[(u8, u64)]) -> PreservedVectors
{
    let mut vectors = PreservedVectors::default();
    for &(register, value) in known {
        vectors.set(register, Some(value));
    }
    vectors
}

/// `sub sp, sp, #0x20; stp x29, x30, [sp, #0x10]; add x29, sp, #0x10; ...;
/// ldp x29, x30, [sp, #0x10]; add sp, sp, #0x20; ret` (rustc debug).
fn rustc_frame() -> Machine
{
    Machine::new(&[
        SUB_SP_0X20,
        STP_FP_LR_SP_0X10,
        ADD_FP_SP_0X10,
        MOV_X8_X0,
        LDP_FP_LR_SP_0X10,
        ADD_SP_0X20,
        RET,
    ])
}

#[test]
fn prologue_before_the_frame_record()
{
    let mut machine = rustc_frame();
    // After `sub sp`: nothing stored yet.
    let state = machine.prologue(1, &registers(0xfe0, 0x2000, 0x4444)).expect("caller");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x4444));
    // After the `stp`: x29 and x30 come from their slots.
    machine.stack.insert(0xff0, 0x2000);
    machine.stack.insert(0xff8, 0x5555);
    let state = machine.prologue(2, &registers(0xfe0, 0x2000, 0x9999)).expect("caller");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x5555));
    // After `add x29` the saved frame pointer still supplies the caller's value.
    let state = machine.prologue(3, &registers(0xfe0, 0xff0, 0)).expect("caller");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x5555));
}

#[test]
fn prologue_with_pre_index_push_and_pointer_authentication()
{
    let mut machine = Machine::new(&[PACIBSP, STP_FP_LR_PRE_M0X10, MOV_FP_SP]);
    machine.stack.insert(0xff0, 0x2000);
    machine.stack.insert(0xff8, 0x8000_0000_0000_5555);
    let state = machine.prologue(1, &registers(0x1000, 0x2000, 0x5555)).expect("caller");
    assert_eq!(state.sp, 0x1000, "pacibsp moves nothing");
    let state = machine.prologue(2, &registers(0xff0, 0x2000, 0)).expect("caller");
    assert_eq!((state.sp, state.x[30]), (0x1000, 0x8000_0000_0000_5555));
    let state = machine.prologue(3, &registers(0xff0, 0xff0, 0)).expect("caller");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x8000_0000_0000_5555));
}

#[test]
fn prologue_restores_saved_callee_registers_and_forgets_clobbered_ones()
{
    let mut machine = Machine::new(&[MOV_X8_X0, STP_X20_X19_PRE_M0X20, STP_FP_LR_SP_0X10, ADD_FP_SP_0X10]);
    machine.stack.insert(0xfe0, 0x2020);
    machine.stack.insert(0xfe8, 0x1919_0000);
    let state = machine.prologue(2, &registers(0xfe0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(state.sp, 0x1000);
    assert_eq!((state.x[19], state.x[20], state.x[30]), (0x1919_0000, 0x2020, 0x4444));
    assert_eq!(state.known & (1 << 8), 0, "x8 was overwritten");
}

/// #1407: the low halves of V8-V15 come from their save slots once stored, and a register
/// overwritten without a save is not known.
#[test]
fn prologue_restores_saved_vector_registers_and_forgets_clobbered_ones()
{
    const LDP_D9_D8_X0: u32 = 0x6D40_2009;
    const LDR_D10_X0: u32 = 0xFD40_000A;
    const STP_Q9_Q8_PRE_M0X20: u32 = 0xADBF_23E9;

    let mut machine = Machine::new(&[STP_D9_D8_PRE_M0X10, LDP_D9_D8_X0, LDR_D10_X0]);
    let state = machine.prologue(0, &registers(0x1000, 0x2000, 0x4444)).expect("entry");
    assert_eq!(state.vectors, registers(0, 0, 0).vectors, "nothing ran");
    let unreadable = machine.prologue(3, &registers(0xff0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(unreadable.vectors, vectors(&[]), "the slots cannot be read");
    machine.stack.insert(0xff0, 0x9999);
    machine.stack.insert(0xff8, 0x8888);
    let state = machine.prologue(3, &registers(0xff0, 0x2000, 0x4444)).expect("caller");
    assert_eq!((state.sp, state.x[30]), (0x1000, 0x4444));
    assert_eq!(state.vectors, vectors(&[(8, 0x8888), (9, 0x9999)]), "d10 was overwritten");

    // A store after the register changed is no save.
    let machine = Machine::new(&[LDP_D9_D8_X0, STP_D9_D8_PRE_M0X10]);
    let state = machine.prologue(2, &registers(0xff0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(state.vectors, vectors(&[(10, 0xaa)]));

    // The low half of a register saved whole is at the lower address.
    let mut machine = Machine::new(&[STP_Q9_Q8_PRE_M0X20, LDP_D9_D8_X0]);
    machine
        .stack
        .extend([(0xfe0, 0x9999), (0xfe8, 1), (0xff0, 0x8888), (0xff8, 2)]);
    let state = machine.prologue(2, &registers(0xfe0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(state.vectors, vectors(&[(8, 0x8888), (9, 0x9999), (10, 0xaa)]));
}

/// The same on the way out: a reload gives the caller's value back, any other write does not.
#[test]
fn epilogue_restores_reloaded_vector_registers()
{
    const LDR_D10_X0: u32 = 0xFD40_000A;
    const LDR_S8_SP: u32 = 0xBD40_03E8;
    const STR_D8_SP: u32 = 0xFD00_03E8;
    const LDR_D8_SP: u32 = 0xFD40_03E8;

    let mut machine = Machine::new(&[LDR_D10_X0, LDP_D9_D8_POST_0X10, RET]);
    let unreadable = machine.epilogue(0, &registers(0xff0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(unreadable.vectors, vectors(&[]), "the slots cannot be read");
    assert_eq!(
        (unreadable.sp, unreadable.x[30]),
        (0x1000, 0x4444),
        "the caller is still found"
    );
    machine.stack.insert(0xff0, 0x9999);
    machine.stack.insert(0xff8, 0x8888);
    let state = machine.epilogue(0, &registers(0xff0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(state.vectors, vectors(&[(8, 0x8888), (9, 0x9999)]));

    // Half of a register, and a value stored by the followed code itself.
    for code in [&[LDR_S8_SP, RET][..], &[STR_D8_SP, LDR_D8_SP, RET]] {
        let mut machine = Machine::new(code);
        machine.stack.insert(0xff0, 0x8888);
        let state = machine.epilogue(0, &registers(0xff0, 0x2000, 0x4444)).expect("caller");
        assert_eq!(state.vectors, vectors(&[(9, 0x99), (10, 0xaa)]));
    }
    // A store next to the slot does not touch it.
    const STR_D8_SP_8: u32 = 0xFD00_07E8;
    let mut machine = Machine::new(&[STR_D8_SP_8, LDR_D8_SP, RET]);
    machine.stack.insert(0xff0, 0x8888);
    let state = machine.epilogue(0, &registers(0xff0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(state.vectors.get(8), Some(0x8888));
}

#[test]
fn prologue_gives_up_on_control_flow_and_far_pcs()
{
    let machine = Machine::new(&[MOV_X8_X0, BL, SUB_SP_0X20]);
    assert!(machine.prologue(1, &registers(0x1000, 0, 0)).is_some());
    assert_eq!(machine.prologue(3, &registers(0x1000, 0, 0)), None, "a call before the pc");
    let machine = Machine::new(&[MOV_X8_X0, RET, SUB_SP_0X20]);
    assert_eq!(machine.prologue(3, &registers(0x1000, 0, 0)), None, "a ret before the pc");
    let far = Machine::new(&vec![NOP; 100]);
    assert_eq!(far.prologue(80, &registers(0x1000, 0, 0)), None);
    assert_eq!(
        prologue(CODE, CODE + 2, &registers(0x1000, 0, 0), far.read_code(), far.read_stack()),
        None,
        "a misaligned pc"
    );
}

#[test]
fn epilogue_after_x29_and_x30_are_restored()
{
    let mut machine = rustc_frame();
    machine.stack.insert(0xff0, 0x2000);
    machine.stack.insert(0xff8, 0x5555);
    // On the `ldp`: everything still to be loaded.
    let state = machine.epilogue(4, &registers(0xfe0, 0xff0, 0)).expect("ldp");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x5555));
    // On the `add sp`: x29 and x30 are the caller's already.
    let state = machine.epilogue(5, &registers(0xfe0, 0x2000, 0x5555)).expect("add");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x5555));
    // On the `ret`.
    let state = machine.epilogue(6, &registers(0x1000, 0x2000, 0x5555)).expect("ret");
    assert_eq!(state.sp, 0x1000);
    // In the body, a call comes first.
    let body = Machine::new(&[MOV_X8_X0, BL, LDP_FP_LR_SP_0X10, ADD_SP_0X20, RET]);
    assert_eq!(body.epilogue(0, &registers(0xfe0, 0xff0, 0)), None);
}

#[test]
fn epilogue_of_a_frameless_function_after_its_stack_was_released()
{
    // `sub sp, sp, #0x20; ...; add sp, sp, #0x20; ret`: stopped on the `ret`, the
    // caller's sp is sp itself, not sp + 0x20.
    let machine = Machine::new(&[SUB_SP_0X20, MOV_X8_X0, ADD_SP_0X20, RET]);
    let state = machine.epilogue(3, &registers(0x1000, 0x2000, 0x5555)).expect("ret");
    assert_eq!((state.sp, state.x[30]), (0x1000, 0x5555));
    let state = machine.epilogue(1, &registers(0xfe0, 0x2000, 0x5555)).expect("body");
    assert_eq!(state.sp, 0x1000);
    assert_eq!(state.known & (1 << 8), 0, "x8 was overwritten");
}

#[test]
fn epilogue_restores_callee_registers_and_supports_frame_pointer_resets()
{
    let mut machine = Machine::new(&[MOV_SP_FP, LDP_FP_LR_POST_0X10, LDP_X20_X19_POST_0X20, AUTIBSP, RETAB]);
    machine.stack.insert(0xfd0, 0x2000);
    machine.stack.insert(0xfd8, 0x5555);
    machine.stack.insert(0xfe0, 0x2020);
    machine.stack.insert(0xfe8, 0x1919_0000);
    let state = machine.epilogue(0, &registers(0xf00, 0xfd0, 0)).expect("epilogue");
    assert_eq!(state.sp, 0x1000);
    assert_eq!(
        (state.x[19], state.x[20], state.x[29], state.x[30]),
        (0x1919_0000, 0x2020, 0x2000, 0x5555)
    );
    // `b` over a word that is not code, then the epilogue; a branch to itself never
    // reaches a `ret`.
    let mut branch = Machine::new(&[0x1400_0002, BRK_0, LDP_FP_LR_POST_0X10, RET]);
    branch.stack.insert(0xff0, 0x2000);
    branch.stack.insert(0xff8, 0x5555);
    let state = branch.epilogue(0, &registers(0xff0, 0xff0, 0)).expect("through the b");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x5555));
    assert_eq!(Machine::new(&[B]).epilogue(0, &registers(0xff0, 0xff0, 0)), None);
    // A value stored by the simulated code is read back, not the stale stack word.
    let mut spill = Machine::new(&[STR_X19_SP_8, LDR_X19_SP_8, RET]);
    spill.stack.insert(0x1008, 0xdead);
    let state = spill.epilogue(0, &registers(0x1000, 0, 0x5555)).expect("spill");
    assert_eq!(state.x[19], 0x1919);
    let unreadable = Machine::new(&[LDP_FP_LR_POST_0X10, RET]);
    assert_eq!(unreadable.epilogue(0, &registers(0xfd0, 0xfd0, 0)), None);
}

/// A single-register store touches only its own slot: the word above it is not marked
/// as stored, so the frame record loaded from there keeps its value.
#[test]
fn epilogue_single_store_below_the_frame_record_leaves_the_record_readable()
{
    // `str x0, [sp, #8]; ldp x29, x30, [sp, #0x10]; add sp, sp, #0x20; ret`.
    const STR_X0_SP_8: u32 = 0xF900_07E0;
    let mut machine = Machine::new(&[STR_X0_SP_8, LDP_FP_LR_SP_0X10, ADD_SP_0X20, RET]);
    machine.stack.insert(0xff0, 0x2000);
    machine.stack.insert(0xff8, 0x5555);
    let state = machine.epilogue(0, &registers(0xfe0, 0xff0, 0)).expect("epilogue");
    assert_ne!(state.known & (1 << 29), 0, "x29 is known");
    assert_eq!((state.sp, state.x[29], state.x[30]), (0x1000, 0x2000, 0x5555));
}

/// A single-register store in the top slot of the allocation is understood.
#[test]
fn prologue_single_store_in_the_top_slot()
{
    // `sub sp, sp, #0x10; str x30, [sp, #8]`, stopped after the store.
    const SUB_SP_0X10: u32 = 0xD100_43FF;
    const STR_X30_SP_8: u32 = 0xF900_07FE;
    let mut machine = Machine::new(&[SUB_SP_0X10, STR_X30_SP_8, NOP]);
    machine.stack.insert(0xff8, 0x5555);
    let state = machine.prologue(2, &registers(0xff0, 0x2000, 0x7777)).expect("caller");
    assert_eq!((state.sp, state.x[30]), (0x1000, 0x5555));
}
