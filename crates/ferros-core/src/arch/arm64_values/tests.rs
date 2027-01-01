//! Unit tests of `arm64_values`.

use super::*;

const START: u64 = 0x1_0000;
const PROLOGUE: [u32; 3] = [
    0xd101_83ff, // sub sp, sp, #0x60
    0xa905_7bfd, // stp x29, x30, [sp, #0x50]
    0x9101_43fd, // add x29, sp, #0x50
];
const BL: u32 = 0x9400_0040;
const RET: u32 = 0xd65f_03c0;
const ARGUMENT_AT_0X10: u32 = 0x9100_43e0; // add x0, sp, #0x10
const RESULT_AT_0X10: u32 = 0x9100_43e8; // add x8, sp, #0x10

/// What is known after `after`, when the call that follows `before` returned the value.
fn run(before: &[u32], convention: Convention, after: &[u32]) -> (Layout, Values)
{
    let code = [&PROLOGUE, before, &[BL], after, &[RET]].concat();
    let mut layout = Layout::new(START, code);
    let call = START + 4 * (PROLOGUE.len() + before.len()) as u64;
    let mut values = layout.after_call(call, convention).expect("a call");
    for &insn in after {
        values.step(&layout, insn);
    }
    (layout, values)
}

fn passes(before: &[u32], convention: Convention, after: &[u32]) -> bool
{
    run(before, convention, after).1.passes_result()
}

#[test]
fn a_result_in_registers_is_followed_through_stack_slots_and_moves()
{
    const SPILL: [u32; 2] = [
        0xb900_0be0, // str w0, [sp, #0x8]
        0xb81f_83a1, // stur w1, [x29, #-0x8]
    ];
    const RELOAD: u32 = 0xb940_0be0; // ldr w0, [sp, #0x8]
    let registers = Convention::Registers;
    assert!(passes(&[], registers, &[]));
    assert!(passes(&[], registers, &[SPILL[0], SPILL[1], RELOAD]));
    let moved = [
        SPILL[1],
        0x5280_0000, // mov w0, #0
        0xb85f_83a1, // ldur w1, [x29, #-0x8]
        0xaa01_03e2, // mov x2, x1
        0xaa02_03e0, // mov x0, x2
    ];
    assert!(passes(&[], registers, &moved));

    // Something else took its place, in the slot or in the register.
    let overwritten = 0xb900_0bff; // str wzr, [sp, #0x8]
    assert!(!passes(&[], registers, &[SPILL[0], overwritten, RELOAD]));
    let a_byte = 0x3900_23e3; // strb w3, [sp, #0x8]
    assert!(!passes(&[], registers, &[SPILL[0], a_byte, RELOAD]));
    assert!(!passes(&[], registers, &[RELOAD]));
    assert!(!passes(&[], registers, &[0x1100_0420])); // add w0, w1, #1
    // Another call returned since.
    let (layout, mut values) = run(&[], registers, &[SPILL[0], 0x5280_0000]); // mov w0, #0
    assert!(values.call_without_result(&layout, Some(8)));
    assert!(!values.passes_result());
    values.step(&layout, RELOAD);
    assert!(values.passes_result());
}

#[test]
fn a_result_in_memory_is_followed_to_where_the_caller_wants_it()
{
    const BEFORE: [u32; 2] = [
        0xf900_07e8, // str x8, [sp, #0x8]
        RESULT_AT_0X10,
    ];
    const COPY: [u32; 3] = [
        0xf940_07e9, // ldr x9, [sp, #0x8]
        0x3dc0_07e0, // ldr q0, [sp, #0x10]
        0x3d80_0120, // str q0, [x9]
    ];
    let memory = Convention::Memory(24);
    assert!(passes(&BEFORE, memory, &[ARGUMENT_AT_0X10]));
    assert!(!passes(&BEFORE, memory, &[0x9100_c3e0])); // add x0, sp, #0x30
    assert!(run(&BEFORE, memory, &COPY).1.is_returned(memory));
    assert!(!run(&BEFORE, memory, &COPY[..2]).1.is_returned(memory));
    // `q0` has something else, or goes somewhere else.
    assert!(
        !run(&BEFORE, memory, &[COPY[0], COPY[1], 0x3dc0_0040, COPY[2]])
            .1
            .is_returned(memory)
    ); // ldr q0, [x2]
    assert!(!run(&BEFORE, memory, &[COPY[0], COPY[1], 0x3d80_0040]).1.is_returned(memory)); // str q0, [x2]
    // The address of the result itself was passed on.
    let (layout, values) = run(&[], memory, &[]);
    assert!(values.is_returned(memory));
    assert_eq!(layout.hands_address_to(), Some(START + 12));
    assert_eq!(run(&BEFORE, memory, &[]).0.hands_address_to(), None);
}

#[test]
fn a_call_can_get_at_the_result_through_an_address()
{
    const BEFORE: [u32; 2] = [
        RESULT_AT_0X10,
        0xf900_23e8, // str x8, [sp, #0x40]
    ];
    let memory = Convention::Memory(24);
    for (argument, is_apart) in [
        (0x9101_03e0, false), // add x0, sp, #0x40: where its address is
        (ARGUMENT_AT_0X10, false),
        (0x9101_23e0, true), // add x0, sp, #0x48
    ] {
        let (layout, mut values) = run(&BEFORE, memory, &[argument]);
        assert_eq!(values.call_without_result(&layout, Some(8)), is_apart, "{argument:#x}");
    }
    // A method takes the value and returns one in registers, which is followed from there on.
    let (layout, mut values) = run(&BEFORE[..1], memory, &[ARGUMENT_AT_0X10]);
    assert!(values.call_with_result(Convention::Registers));
    assert!(values.passes_result());
    values.step(&layout, ARGUMENT_AT_0X10);
    assert!(!values.passes_result());
    assert!(!values.call_with_result(Convention::Registers));
}

#[test]
fn an_address_of_the_result_counts_wherever_it_went()
{
    const ARGUMENT_AT_0X48: u32 = 0x9101_23e0; // add x0, sp, #0x48
    const ARGUMENT_AT_0X30: u32 = 0x9100_c3e0; // add x0, sp, #0x30
    let memory = Convention::Memory(24);
    let lends = |after: &[u32], size| {
        let (layout, mut values) = run(&[RESULT_AT_0X10], memory, after);
        !values.call_without_result(&layout, size)
    };
    let nested = [
        0x9100_43e9, // add x9, sp, #0x10
        0xf900_1be9, // str x9, [sp, #0x30]
        0x9100_c3e9, // add x9, sp, #0x30
        0xf900_27e9, // str x9, [sp, #0x48]
    ];
    let with = |more: &[u32]| [&nested[..], more].concat();
    assert!(lends(&with(&[ARGUMENT_AT_0X48]), Some(8)));
    assert!(lends(&with(&[ARGUMENT_AT_0X30]), Some(8)));
    assert!(!lends(&with(&[0x9101_03e0]), Some(8))); // add x0, sp, #0x40
    assert!(lends(&with(&[0x9101_03e0]), Some(16)));
    assert!(lends(&with(&[0x9101_03e0]), None));
    // Where the argument is, is not known. Then only an address at such a place counts.
    let elsewhere = 0xaa13_03e0; // mov x0, x19
    assert!(!lends(&with(&[elsewhere]), Some(8)));
    assert!(lends(&[nested[0], 0xf900_0049, elsewhere], Some(8))); // str x9, [x2]
    assert!(lends(&[nested[0], 0x8b02_0126, elsewhere], Some(8))); // add x6, x9, x2
    assert!(lends(&with(&[0x3dc0_0fe1, elsewhere]), Some(8))); // ldr q1, [sp, #0x30]

    // Then a store at an unknown place can be one in the result.
    let store = 0xb900_005f; // str wzr, [x2]
    assert!(passes(&[RESULT_AT_0X10], memory, &[store, ARGUMENT_AT_0X10]));
    assert!(!passes(
        &[RESULT_AT_0X10],
        memory,
        &[nested[0], 0x8b02_0126, store, ARGUMENT_AT_0X10]
    ));
    // A copy has the address too.
    let copy = [
        0x9101_23e0, // add x0, sp, #0x48
        0x9100_c3e1, // add x1, sp, #0x30
        0x5280_0102, // mov w2, #8
    ];
    let (layout, mut values) = run(&[RESULT_AT_0X10], memory, &[&nested[..2], &copy].concat());
    values.copy(&layout);
    values.step(&layout, ARGUMENT_AT_0X48);
    assert!(!values.call_without_result(&layout, Some(8)));
}

#[test]
fn a_copy_of_memory_moves_the_result()
{
    const ARGUMENTS: [u32; 3] = [
        0x9100_c3e0, // add x0, sp, #0x30
        0x9100_43e1, // add x1, sp, #0x10
        0x5280_0302, // mov w2, #0x18
    ];
    const ARGUMENT_AT_0X30: u32 = ARGUMENTS[0];
    let memory = Convention::Memory(24);
    let copied = |arguments: &[u32], argument| {
        let (layout, mut values) = run(&[RESULT_AT_0X10], memory, arguments);
        values.copy(&layout);
        values.step(&layout, argument);
        values.passes_result()
    };
    assert!(copied(&ARGUMENTS, ARGUMENT_AT_0X30));
    assert!(copied(&ARGUMENTS, ARGUMENT_AT_0X10));
    // Over it, from elsewhere.
    let over = [ARGUMENT_AT_0X10, 0x9100_c3e1, ARGUMENTS[2]]; // add x1, sp, #0x30
    assert!(!copied(&over, ARGUMENT_AT_0X10));
    // Of an unknown size.
    let unknown = [ARGUMENTS[0], ARGUMENTS[1], 0xaa13_03e2]; // mov x2, x19
    assert!(!copied(&unknown, ARGUMENT_AT_0X10));
}

#[test]
fn a_slot_with_two_addresses_says_nothing()
{
    // `x8` is stored, and later the address of something else in the same slot.
    let before = [0xf900_07e8, 0x9100_c3e9, 0xf900_07e9, RESULT_AT_0X10]; // str x8; add x9, sp, #0x30; str x9
    let after = [0xf940_07e9, 0x3dc0_07e0, 0x3d80_0120];
    let memory = Convention::Memory(24);
    assert!(!run(&before, memory, &after).1.is_returned(memory));
}

#[test]
fn the_size_or_the_use_of_x8_tells_how_a_function_returns()
{
    let uses = Layout::new(START, [&PROLOGUE[..], &[0xf900_07e8, BL, RET]].concat());
    let leaves = Layout::new(START, [&PROLOGUE[..], &[0x5280_0008, 0xf900_07e8, RET]].concat()); // mov w8, #0
    for (size, used, left) in [
        (Some(8), Convention::Registers, Convention::Registers),
        (Some(16), Convention::Memory(16), Convention::Registers),
        (Some(17), Convention::Memory(17), Convention::Memory(17)),
        (None, Convention::Memory(9), Convention::Registers),
    ] {
        assert_eq!((uses.convention(size), leaves.convention(size)), (used, left), "{size:?}");
    }
}
