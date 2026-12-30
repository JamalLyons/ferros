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
    assert_eq!(decode(0xF822_6BE0), None, "str x0, [sp, x2]: somewhere in the frame");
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

// ---- save slots that no longer hold what was saved ----
/// `sub sp, sp, #0x20; stp d9, d8, [sp]; stp x20, x19, [sp, #0x10]`, then `code`. The
/// registers at the end are those of a function that went on to write `d8` and `x19`, if
/// `code` says so, and the slots hold `0x8888`, `0x9999`, `0x1919` and `0x2020`.
fn after_saves(code: &[u32], released: u64) -> Option<FrameRegisters>
{
    const STP_D9_D8_SP: u32 = 0x6D00_23E9;
    const STP_X20_X19_SP_0X10: u32 = 0xA901_4FF4;
    let mut machine = Machine::new(&[&[SUB_SP_0X20, STP_D9_D8_SP, STP_X20_X19_SP_0X10], code].concat());
    machine
        .stack
        .extend([(0xfe0, 0x9999), (0xfe8, 0x8888), (0xff0, 0x2020), (0xff8, 0x1919)]);
    let end = 3 + u64::try_from(code.len()).expect("a short function");
    machine.prologue(end, &registers(0xfe0 + released, 0x2000, 0x4444))
}

/// What `prologue` says of `d8`, `d9`, `x19` and `x20`.
fn preserved(state: &FrameRegisters) -> [Option<u64>; 4]
{
    let general = |register: usize| (state.known & (1 << register) != 0).then(|| state.x[register]);
    [state.vectors.get(8), state.vectors.get(9), general(19), general(20)]
}

/// Issue #1407: a slot counts only while it is sure to hold the caller's value. After that the
/// value is still in the register, unless the function wrote that too.
#[test]
fn prologue_drops_a_save_slot_that_was_overwritten_or_released()
{
    const LDP_D9_D8_X0: u32 = 0x6D40_2009;
    const LDR_D9_SP: u32 = 0xFD40_03E9;
    const LDR_D8_SP_8: u32 = 0xFD40_07E8;
    const STR_D0_SP: u32 = 0xFD00_03E0;
    const STR_D0_SP_8: u32 = 0xFD00_07E0;
    const STP_X0_X1_SP_8: u32 = 0xA900_87E0;
    const STR_W0_SP_4: u32 = 0xB900_07E0;
    const STRB_W0_SP_15: u32 = 0x3900_3FE0;
    const STR_Q0_SP_16: u32 = 0x3D80_07E0;
    const STUR_X0_FP_M8: u32 = 0xF81F_83A0;
    const STUR_X0_FP_M16: u32 = 0xF81F_03A0;
    const MOV_X9_SP: u32 = 0x9100_03E9;
    const SUB_X9_FP_8: u32 = 0xD100_23A9;
    const MOV_X10_X9: u32 = 0xAA09_03EA;
    const ADD_X10_SP_X1: u32 = 0x8B21_63EA;
    const STR_X0_X9: u32 = 0xF900_0120;
    const STR_X0_X10: u32 = 0xF900_0140;
    const STR_X0_X1: u32 = 0xF900_0020;
    const STR_X0_X1_X9: u32 = 0xF829_6820;
    const STR_X0_X1_X2: u32 = 0xF822_6820;
    const STR_X9_X1: u32 = 0xF900_0029;
    const LDR_X11_X1: u32 = 0xF940_002B;
    const STR_X0_X11: u32 = 0xF900_0160;
    const STP_X0_X9_X1: u32 = 0xA900_2420;
    const ADRP_X9: u32 = 0x9000_0009;
    const ADD_X10_X1_X2: u32 = 0x8B02_002A;
    const MOV_X9_1: u32 = 0xD280_0029;
    const MOV_X19_1: u32 = 0xD280_0033;

    // Slots, and what is still in the registers (`registers` and the CFA `0x1000`).
    let slots = [Some(0x8888), Some(0x9999), Some(0x1919), Some(0x2020)];
    let live = [Some(0x88), Some(0x99), Some(0x1919), Some(0)];
    let [s8, s9, s19, s20] = slots;
    let [l8, l9, _, l20] = live;
    type Case<'a> = (&'a str, &'a [u32], [Option<u64>; 4]);
    let cases: &[Case<'_>] = &[
        ("nothing else", &[NOP], slots),
        ("registers written", &[LDP_D9_D8_X0, MOV_X19_1], slots),
        (
            "reloaded, then reused",
            &[LDR_D9_SP, LDR_D8_SP_8, STR_D0_SP, STR_D0_SP_8],
            [None, None, s19, s20],
        ),
        (
            "reused, registers untouched",
            &[STR_D0_SP, STR_D0_SP_8, NOP],
            [l8, l9, s19, s20],
        ),
        (
            "written, then half of it reused",
            &[LDP_D9_D8_X0, STR_W0_SP_4],
            [s8, None, s19, s20],
        ),
        (
            "written, then its last byte reused",
            &[LDP_D9_D8_X0, STRB_W0_SP_15],
            [None, s9, s19, s20],
        ),
        (
            "a pair over two slots",
            &[LDP_D9_D8_X0, MOV_X19_1, STP_X0_X1_SP_8],
            [None, s9, s19, l20],
        ),
        ("16 bytes at once", &[MOV_X19_1, STR_Q0_SP_16], [s8, s9, None, l20]),
        // `x29` is 0x10 above `sp`: the word of `d8`, then that of `d9`.
        (
            "through x29",
            &[ADD_FP_SP_0X10, LDP_D9_D8_X0, STUR_X0_FP_M8],
            [None, s9, s19, s20],
        ),
        (
            "through x29, below",
            &[ADD_FP_SP_0X10, LDP_D9_D8_X0, STUR_X0_FP_M16],
            [s8, None, s19, s20],
        ),
        ("through the caller's x29", &[LDP_D9_D8_X0, STUR_X0_FP_M8], slots),
        // An address made from `sp` or `x29`, by whatever way it gets into a base register.
        (
            "through a copy of sp",
            &[LDP_D9_D8_X0, MOV_X19_1, MOV_X9_SP, STR_X0_X9],
            [None, None, None, l20],
        ),
        ("through a copy of x29", &[ADD_FP_SP_0X10, SUB_X9_FP_8, STR_X0_X9], live),
        ("through a copy of a copy", &[MOV_X9_SP, MOV_X10_X9, STR_X0_X10], live),
        ("through a sum", &[ADD_X10_SP_X1, STR_X0_X10], live),
        ("with it as the offset", &[MOV_X9_SP, STR_X0_X1_X9], live),
        ("by way of memory", &[MOV_X9_SP, STR_X9_X1, LDR_X11_X1, STR_X0_X11], live),
        (
            "by way of memory, as the second of a pair",
            &[MOV_X9_SP, STP_X0_X9_X1, LDR_X11_X1, STR_X0_X11],
            live,
        ),
        ("by the kernel", &[MOV_X9_SP, SVC_0X80], live),
        // Addresses that do not come from this frame.
        ("through an argument", &[MOV_X9_SP, STR_X0_X1, STR_X0_X1_X2], slots),
        ("the register has another value now", &[MOV_X9_SP, MOV_X9_1, STR_X0_X9], slots),
        ("loaded from the caller", &[LDR_X11_X1, STR_X0_X11, SVC_0X80], slots),
        ("a page of the program", &[MOV_X9_SP, ADRP_X9, STR_X0_X9], slots),
        ("a plain sum", &[MOV_X9_SP, ADD_X10_X1_X2, STR_X0_X10], slots),
        (
            "another address is stored",
            &[MOV_X9_SP, STR_X0_X1, LDR_X11_X1, STR_X0_X11],
            slots,
        ),
    ];
    for (name, code, expected) in cases {
        let state = after_saves(code, 0).unwrap_or_else(|| panic!("{name}: not followed"));
        assert_eq!(preserved(&state), *expected, "{name}");
        assert_eq!((state.sp, state.x[30]), (0x1000, 0x4444), "{name}");
    }

    // Stack that was given back, up to the slots of x19 and x20, or all of it.
    const ADD_SP_0X10: u32 = 0x9100_43FF;
    let state = after_saves(&[LDP_D9_D8_X0, MOV_X19_1, ADD_SP_0X10], 0x10).expect("caller");
    assert_eq!(preserved(&state), [None, None, s19, s20]);
    let state = after_saves(&[LDP_D9_D8_X0, MOV_X19_1, ADD_SP_0X20], 0x20).expect("caller");
    assert_eq!(preserved(&state), [None, None, None, l20]);
    // The kernel can hand such an address back, for a store after the saves.
    const STP_D9_D8_SP: u32 = 0x6D00_23E9;
    const STR_X1_X0: u32 = 0xF900_0001;
    let mut machine = Machine::new(&[SUB_SP_0X20, MOV_X9_SP, SVC_0X80, STP_D9_D8_SP, LDP_D9_D8_X0, STR_X1_X0]);
    machine.stack.extend([(0xfe0, 0x9999), (0xfe8, 0x8888)]);
    let before = machine.prologue(5, &registers(0xfe0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(preserved(&before)[..2], [s8, s9]);
    let after = machine.prologue(6, &registers(0xfe0, 0x2000, 0x4444)).expect("caller");
    assert_eq!(preserved(&after)[..2], [None, None]);
    // Taking it again does not bring the values back.
    let state = after_saves(&[LDP_D9_D8_X0, MOV_X19_1, ADD_SP_0X20, SUB_SP_0X20], 0).expect("caller");
    assert_eq!(preserved(&state), [None, None, None, l20]);
}

/// The frame record is what the walk goes by, so an uncertain store does not drop it; one that
/// is sure to hit it does.
#[test]
fn prologue_keeps_the_frame_record_unless_a_store_hits_it()
{
    const MOV_X9_SP: u32 = 0x9100_03E9;
    const STR_X0_X9: u32 = 0xF900_0120;
    const STR_X0_SP_16: u32 = 0xF900_0BE0;

    let mut machine = Machine::new(&[
        SUB_SP_0X20,
        STP_FP_LR_SP_0X10,
        ADD_FP_SP_0X10,
        MOV_X9_SP,
        STR_X0_X9,
        STR_X0_SP_16,
    ]);
    machine.stack.extend([(0xff0, 0x2000), (0xff8, 0x5555)]);
    let state = machine.prologue(5, &registers(0xfe0, 0xff0, 0x5555)).expect("caller");
    assert_eq!((state.known & bit(FP), state.x[29], state.x[30]), (bit(FP), 0x2000, 0x5555));
    let state = machine.prologue(6, &registers(0xfe0, 0xff0, 0x5555)).expect("caller");
    assert_eq!((state.known & bit(FP), state.x[30]), (0, 0x5555));
}

/// The same for what an epilogue reloads: not a word that the code before the reload changes.
#[test]
fn epilogue_does_not_reload_a_word_that_is_about_to_change()
{
    const LDP_X20_X19_POST_0X10: u32 = 0xA8C1_4FF4;
    const STR_X19_SP: u32 = 0xF900_03F3;
    const STR_W0_SP_4: u32 = 0xB900_07E0;
    const STR_X0_X1: u32 = 0xF900_0020;
    const STR_X0_X1_X2: u32 = 0xF822_6820;
    const LDR_X11_X1: u32 = 0xF940_002B;
    const STR_X0_X11: u32 = 0xF900_0160;

    let run = |code: &[u32], x1: u64| {
        let mut machine = Machine::new(&[code, &[LDP_X20_X19_POST_0X10, LDP_D9_D8_POST_0X10, RET]].concat());
        machine
            .stack
            .extend([(0xfe0, 0x2020), (0xfe8, 0x1919), (0xff0, 0x9999), (0xff8, 0x8888)]);
        let mut registers = registers(0xfe0, 0x2000, 0x4444);
        registers.x[1] = x1;
        registers.x[19] = 0x77;
        let state = machine.epilogue(0, &registers).expect("caller");
        assert_eq!((state.sp, state.x[30]), (0x1000, 0x4444));
        preserved(&state)
    };
    let slots = [Some(0x8888), Some(0x9999), Some(0x1919), Some(0x2020)];
    let [s8, s9, s19, s20] = slots;
    assert_eq!(run(&[NOP], 0), slots);
    assert_eq!(run(&[STR_X0_X1], 0x5000), slots, "elsewhere");
    assert_eq!(run(&[STR_X0_X1], 0xfe8), [s8, s9, None, s20]);
    assert_eq!(
        run(&[STR_X0_X1], 0xb400_0000_0000_0fe8),
        [s8, s9, None, s20],
        "a tagged address"
    );
    assert_eq!(run(&[STR_X0_X1], 0xffc), [None, s9, s19, s20], "half of it");
    assert_eq!(run(&[STR_X19_SP], 0), [s8, s9, s19, Some(0x77)], "the stored value");
    assert_eq!(
        run(&[STR_X19_SP, STR_W0_SP_4], 0),
        [s8, s9, s19, None],
        "half of the stored value"
    );
    // A base that is written back holds something else than at the start.
    const STR_X0_X19_POST_8: u32 = 0xF800_8660;
    let machine = Machine::new(&[STR_X0_X19_POST_8, RET]);
    let state = machine.epilogue(0, &registers(0x1000, 0x2000, 0x4444)).expect("caller");
    assert_eq!(preserved(&state)[2], None);
    // Stores at addresses that are not known.
    for code in [&[STR_X0_X1_X2][..], &[LDR_X11_X1, STR_X0_X11], &[SVC_0X80]] {
        assert_eq!(run(code, 0x5000), [None; 4], "{code:x?}");
    }
}

// ---- random functions ----
/// One instruction of a random function: its encoding, and what it does.
#[derive(Debug, Clone, Copy)]
enum Step
{
    /// `sp += delta`, `xD = xN + delta` with 31 for `sp`.
    Add
    {
        to: u8, from: u8, delta: i64
    },
    /// `mov xD, xN`.
    Copy
    {
        to: u8, from: u8
    },
    /// `movz xD, #value`.
    Set
    {
        to: u8, value: u16
    },
    /// `ldr`/`str`, or `ldp`/`stp`, of `x` or `d` registers.
    Access
    {
        load: bool,
        simd: bool,
        registers: [Option<u8>; 2],
        base: u8,
        offset: i64,
    },
    /// `str wT, [xN, #offset]`.
    StoreWord
    {
        register: u8, base: u8, offset: i64
    },
    /// `str xT, [xN, xM]`.
    StoreIndexed
    {
        register: u8, base: u8, index: u8
    },
}

impl Step
{
    fn encode(self) -> u32
    {
        let field = |register: u8, low: u32| u32::from(register) << low;
        let low_bits = |value: i64, count: u32| u32::try_from(value & ((1 << count) - 1)).expect("a field");
        match self {
            Self::Add { to, from, delta } => {
                let base = if delta < 0 { 0xD100_0000 } else { 0x9100_0000 };
                base | low_bits(delta.abs(), 12) << 10 | field(from, 5) | field(to, 0)
            }
            Self::Copy { to, from } => 0xAA00_03E0 | field(from, 16) | field(to, 0),
            Self::Set { to, value } => 0xD280_0000 | u32::from(value) << 5 | field(to, 0),
            Self::Access {
                load,
                simd,
                registers: [Some(first), second],
                base,
                offset,
            } => {
                let common = u32::from(simd) << 26 | u32::from(load) << 22 | field(base, 5) | field(first, 0);
                match second {
                    // `stp`, `stur`.
                    Some(second) if simd => 0x6900_0000 | common | low_bits(offset / 8, 7) << 15 | field(second, 10),
                    Some(second) => 0xA900_0000 | common | low_bits(offset / 8, 7) << 15 | field(second, 10),
                    None => 0xF800_0000 | common | low_bits(offset, 9) << 12,
                }
            }
            Self::Access { .. } => unreachable!("the first register is always there"),
            Self::StoreWord { register, base, offset } => {
                0xB800_0000 | low_bits(offset, 9) << 12 | field(base, 5) | field(register, 0)
            }
            Self::StoreIndexed { register, base, index } => {
                0xF820_6800 | field(index, 16) | field(base, 5) | field(register, 0)
            }
        }
    }
}

/// Registers and memory as the CPU has them.
#[derive(Debug, Clone)]
struct Cpu
{
    x: [u64; 31],
    sp: u64,
    /// The low halves of V0-V31.
    v: [u64; 32],
    /// Bytes from [`Cpu::LOWEST`] up.
    memory: Vec<u8>,
}

impl Cpu
{
    const LOWEST: u64 = 0x1_0000;
    /// The caller's `sp`. What it has above it is the caller's.
    const CFA: u64 = Self::LOWEST + 0x800;

    fn new(random: &mut Random) -> Self
    {
        let mut cpu = Self {
            x: std::array::from_fn(|_| random.next()),
            sp: Self::CFA,
            v: std::array::from_fn(|_| random.next()),
            memory: (0..0x1000).map(|_| random.next().to_le_bytes()[0]).collect(),
        };
        // Arguments that point into the caller's memory, and a small index.
        (cpu.x[0], cpu.x[1], cpu.x[2]) = (Self::CFA + 0x200, Self::CFA + 0x300, 8);
        cpu.x[29] = Self::CFA + 0x400;
        cpu
    }

    fn base(&self, register: u8) -> u64
    {
        if register == SP {
            self.sp
        } else {
            self.x[usize::from(register)]
        }
    }

    fn at(address: u64, length: usize) -> Option<std::ops::Range<usize>>
    {
        let start = usize::try_from(address.checked_sub(Self::LOWEST)?).ok()?;
        (start + length <= 0x1000).then_some(start..start + length)
    }

    fn read(&self, address: u64) -> Option<u64>
    {
        Some(u64::from_le_bytes(self.memory[Self::at(address, 8)?].try_into().ok()?))
    }

    /// `None` when the instruction would fault, or hand out what is not modelled.
    fn run(&mut self, step: Step) -> Option<()>
    {
        match step {
            Step::Add { to, from, delta } => {
                let value = self.base(from).checked_add_signed(delta)?;
                if to == SP {
                    self.sp = value
                } else {
                    self.x[usize::from(to)] = value
                }
            }
            Step::Copy { to, from } => self.x[usize::from(to)] = self.x[usize::from(from)],
            Step::Set { to, value } => self.x[usize::from(to)] = u64::from(value),
            Step::Access {
                load,
                simd,
                registers,
                base,
                offset,
            } => {
                let start = self.base(base).checked_add_signed(offset)?;
                for (address, register) in (start..).step_by(8).zip(registers.into_iter().flatten()) {
                    let file: &mut [u64] = if simd { &mut self.v } else { &mut self.x };
                    let value = &mut file[usize::from(register)];
                    let range = Self::at(address, 8)?;
                    if load {
                        *value = u64::from_le_bytes(self.memory[range].try_into().ok()?);
                    } else {
                        self.memory[range].copy_from_slice(&value.to_le_bytes());
                    }
                }
            }
            Step::StoreWord { register, base, offset } => {
                let range = Self::at(self.base(base).checked_add_signed(offset)?, 4)?;
                self.memory[range].copy_from_slice(&self.x[usize::from(register)].to_le_bytes()[..4]);
            }
            Step::StoreIndexed { register, base, index } => {
                let range = Self::at(self.base(base).wrapping_add(self.x[usize::from(index)]), 8)?;
                self.memory[range].copy_from_slice(&self.x[usize::from(register)].to_le_bytes());
            }
        }
        Some(())
    }

    fn frame(&self) -> FrameRegisters
    {
        let mut vectors = PreservedVectors::default();
        for (register, &value) in (0u8..).zip(&self.v) {
            vectors.set(register, Some(value));
        }
        FrameRegisters {
            x: self.x,
            sp: self.sp,
            known: (1 << 31) - 1,
            vectors,
        }
    }

    /// Fail when `claimed` says something about `x19`-`x28` or V8-V15 (and `x29`, `x30` if
    /// `record`) that is not so. Returns how many values it knows.
    fn check(&self, claimed: &FrameRegisters, record: bool, context: &dyn Fn() -> String) -> usize
    {
        assert_eq!(claimed.sp, self.sp, "sp, {}", context());
        let last = if record { 30 } else { 28 };
        let mut known = 0;
        for register in 19..=last {
            if claimed.known & (1 << register) != 0 {
                assert_eq!(claimed.x[register], self.x[register], "x{register}, {}", context());
                known += 1;
            }
        }
        for register in 8..16 {
            if let Some(value) = claimed.vectors.get(register) {
                assert_eq!(value, self.v[usize::from(register)], "d{register}, {}", context());
                known += 1;
            }
        }
        known
    }
}

/// xorshift64*, so that every run tests the same functions.
struct Random(u64);

impl Random
{
    fn next(&mut self) -> u64
    {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, count: u64) -> u64
    {
        (self.next() >> 32) % count
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T
    {
        from[usize::try_from(self.below(from.len() as u64)).expect("an index")]
    }

    /// Few registers and few slots, so that they collide often.
    fn step(&mut self) -> Step
    {
        let word = |random: &mut Self, count| i64::try_from(random.below(count)).expect("a small number") * 8;
        let base = self.pick(&[SP, SP, SP, SP, FP, FP, 9, 10, 1]);
        match self.below(12) {
            0 => Step::Add {
                to: SP,
                from: SP,
                delta: self.pick(&[-48, -32, -16, 16, 32]),
            },
            1 => Step::Add {
                to: FP,
                from: SP,
                delta: word(self, 5),
            },
            2 => Step::Add {
                to: self.pick(&[9, 10, 19]),
                from: self.pick(&[SP, FP, 9, 10, 1]),
                delta: word(self, 5) - 16,
            },
            3 => Step::Copy {
                to: self.pick(&[9, 10, 19, 20]),
                from: self.pick(&[0, 9, 10, 29]),
            },
            4 => Step::Set {
                to: self.pick(&[9, 10, 19, 20]),
                value: 7,
            },
            5 => Step::StoreWord {
                register: 0,
                base,
                offset: word(self, 6) - 4,
            },
            6 => Step::StoreIndexed {
                register: self.pick(&[0, 9]),
                base: self.pick(&[1, 9, 10]),
                index: self.pick(&[2, 2, 9]),
            },
            _ => {
                let simd = self.below(2) == 0;
                let load = self.below(3) == 0;
                let names: &[u8] = match (simd, load) {
                    (true, _) => &[0, 8, 9, 10],
                    // Most reloads of `x19`-`x30` end the analysis.
                    (false, true) => &[3, 9, 10, 11, 19],
                    (false, false) => &[0, 9, 19, 20, 29, 30],
                };
                let first = self.pick(names);
                let second = (self.below(2) == 0)
                    .then(|| self.pick(names))
                    .filter(|&second| second != first);
                Step::Access {
                    load,
                    simd,
                    registers: [Some(first), second],
                    base,
                    offset: word(self, 7) - 8,
                }
            }
        }
    }
}

fn uses_other_bases(steps: &[Step]) -> bool
{
    steps.iter().any(|step| match *step {
        Step::Access { load: false, base, .. } | Step::StoreWord { base, .. } => base != SP,
        Step::StoreIndexed { .. } => true,
        _ => false,
    })
}

/// Issue #1407: whatever [`prologue`] says about the caller's registers is what they were on
/// entry, however the function uses its stack: values may be unknown, never wrong.
#[test]
fn prologue_never_claims_a_wrong_value()
{
    let mut random = Random(0x1407);
    let (mut followed, mut known) = (0, 0);
    for _ in 0..60_000 {
        let entry = Cpu::new(&mut random);
        let mut cpu = entry.clone();
        let mut steps: Vec<Step> = Vec::new();
        let mut code: Vec<u32> = Vec::new();
        for _ in 0..12 {
            let step = random.step();
            let mut next = cpu.clone();
            // Only code that keeps to its own stack; a function may not take the caller's.
            if next.run(step).is_none() || next.sp > Cpu::CFA {
                continue;
            }
            cpu = next;
            steps.push(step);
            code.push(step.encode());
            // What is below `sp` may be anything, at any time.
            let released = Cpu::at(cpu.sp, 0).expect("sp in memory").start;
            let mut seen = cpu.clone();
            seen.memory[..released].fill(0xEE);
            let read_code = |address: u64| code.get(usize::try_from((address - CODE) / 4).ok()?).copied();
            let pc = CODE + 4 * code.len() as u64;
            if let Some(caller) = prologue(CODE, pc, &seen.frame(), read_code, |at| seen.read(at)) {
                followed += 1;
                known += entry.check(&caller, !uses_other_bases(&steps), &|| format!("after {steps:#?}"));
            }
        }
    }
    // Neither refuses nearly everything.
    assert!(followed > 100_000, "{followed} functions followed");
    assert!(known > 12 * followed, "{known} values known in {followed} functions");
}

/// The same for [`epilogue`] and the registers at the `ret`.
#[test]
fn epilogue_never_claims_a_wrong_value()
{
    let mut random = Random(0x7041);
    let (mut followed, mut known) = (0, 0);
    for _ in 0..60_000 {
        let mut entry = Cpu::new(&mut random);
        entry.sp -= 0x60;
        entry.x[29] = entry.sp + 0x20;
        entry.x[9] = entry.sp + 0x10;
        let mut cpu = entry.clone();
        let mut steps: Vec<Step> = Vec::new();
        for _ in 0..8 {
            let step = random.step();
            let mut next = cpu.clone();
            if next.run(step).is_some() {
                cpu = next;
                steps.push(step);
            }
        }
        let code: Vec<u32> = steps.iter().map(|step| step.encode()).chain([RET]).collect();
        let read_code = |address: u64| code.get(usize::try_from((address - CODE) / 4).ok()?).copied();
        if let Some(caller) = epilogue(CODE, &entry.frame(), read_code, |at| entry.read(at)) {
            followed += 1;
            known += cpu.check(&caller, !uses_other_bases(&steps), &|| format!("after {steps:#?}"));
        }
    }
    assert!(followed > 20_000, "{followed} functions followed");
    assert!(known > 10 * followed, "{known} values known in {followed} functions");
}
