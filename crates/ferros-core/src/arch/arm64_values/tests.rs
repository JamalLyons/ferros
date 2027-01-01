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
    let size = match convention {
        Convention::Registers => Some(8),
        Convention::Memory(size) => size,
    };
    run(before, convention, after).1.passes_result(size)
}

#[test]
fn a_result_in_registers_is_followed_through_stack_slots_and_moves()
{
    const SPILL: [u32; 2] = [
        0xb900_0be0, // str w0, [sp, #0x8]
        0xb81f_83a1, // stur w1, [x29, #-0x8]
    ];
    const RELOADS: [u32; 2] = [
        0xb940_0be0, // ldr w0, [sp, #0x8]
        0xb85f_83a1, // ldur w1, [x29, #-0x8]
    ];
    const RELOAD: u32 = RELOADS[0];
    let registers = Convention::Registers;
    assert!(passes(&[], registers, &[]));
    assert!(passes(&[], registers, &[SPILL[0], SPILL[1], RELOADS[0], RELOADS[1]]));
    let moved = [
        0xaa00_03e2, // mov x2, x0
        0x5280_0000, // mov w0, #0
        0xaa02_03e0, // mov x0, x2
    ];
    assert!(passes(&[], registers, &moved));

    // Something else took its place, in the slot or in the register.
    let overwritten = 0xb900_0bff; // str wzr, [sp, #0x8]
    assert!(!passes(
        &[],
        registers,
        &[SPILL[0], SPILL[1], overwritten, RELOADS[0], RELOADS[1]]
    ));
    let a_byte = 0x3900_23e3; // strb w3, [sp, #0x8]
    assert!(!passes(&[], registers, &[SPILL[0], SPILL[1], a_byte, RELOADS[0], RELOADS[1]]));
    assert!(!passes(&[], registers, &[RELOAD]));
    assert!(!passes(&[], registers, &[0x1100_0420])); // add w0, w1, #1
}

#[test]
fn a_result_in_two_registers_needs_both()
{
    const PAIR: u32 = 0x2901_07e0; // stp w0, w1, [sp, #0x8]
    const PAIR_BACK: u32 = 0x2941_07e0; // ldp w0, w1, [sp, #0x8]
    let registers = Convention::Registers;
    assert!(passes(&[], registers, &[PAIR, PAIR_BACK]));
    for (name, code) in [
        ("another payload", &[0x2a03_03e1][..]),                             // mov w1, w3
        ("the payload is not read back", &[PAIR, 0x2a03_03e1, 0xb940_0be0]), // ldr w0, [sp, #0x8]
        ("the tag twice", &[PAIR, PAIR_BACK, 0xb940_0be1]),                  // ldr w1, [sp, #0x8]
        ("in the other order", &[0x2901_03e1, PAIR_BACK]),                   // stp w1, w0, [sp, #0x8]
        ("the payload for the tag", &[0xaa01_03e0]),                         // mov x0, x1
        ("one byte of the tag is another", &[PAIR, 0x3900_2fe3, PAIR_BACK]), // strb w3, [sp, #0xb]
    ] {
        assert!(!passes(&[], registers, code), "{name}");
    }
    // A result that the function never took a second register of has none.
    let (layout, mut values) = run(&[], registers, &[0xb900_0be0]); // str w0, [sp, #0x8]
    values.step(&layout, 0xb100_0508); // adds x8, x8, #1: that is no register
    values.step(&layout, 0x1400_0001); // b +4: nor is that
    values.forget_for_call();
    values.step(&layout, 0xb940_0be0); // ldr w0, [sp, #0x8]
    assert!(values.passes_result(Some(4)));
    assert!(!values.passes_result(Some(8)));
    // One without a value is one bit.
    let bit = [0x1200_0008, 0x2a08_03e0]; // and w8, w0, #1; mov w0, w8
    assert!(run(&[], registers, &bit[..1]).1.passes_result(Some(8)));
    let mut values = run(&[], registers, &bit).1;
    values.set(X1, Value::Unknown);
    assert!(values.passes_result(Some(1)));
    assert!(!values.passes_result(Some(2)));
}

#[test]
fn a_call_leaves_only_the_registers_it_has_to()
{
    let registers = Convention::Registers;
    for (keep, back, is_kept) in [
        (0xaa00_03f3, 0xaa13_03e0, true),  // mov x19, x0; mov x0, x19
        (0xaa00_03f2, 0xaa12_03e0, false), // mov x18, x0; mov x0, x18
        (0xaa00_03e2, 0xaa02_03e0, false), // mov x2, x0; mov x0, x2
    ] {
        let (layout, mut values) = run(&[], registers, &[keep, 0x5280_0000]); // mov w0, #0
        assert!(values.call_without_result(&layout, Some(8)));
        assert!(!values.passes_result(Some(8)));
        values.step(&layout, back);
        assert_eq!(values.passes_result(Some(8)), is_kept, "{keep:#x}");
    }
}

#[test]
fn a_result_in_memory_is_followed_to_where_the_caller_wants_it()
{
    const BEFORE: [u32; 2] = [
        0xf900_07e8, // str x8, [sp, #0x8]
        RESULT_AT_0X10,
    ];
    const COPY: [u32; 5] = [
        0xf940_07e9, // ldr x9, [sp, #0x8]
        0x3dc0_07e5, // ldr q5, [sp, #0x10]
        0x3d80_0125, // str q5, [x9]
        0xf940_13e5, // ldr x5, [sp, #0x20]
        0xf900_0925, // str x5, [x9, #0x10]
    ];
    let memory = Convention::Memory(Some(24));
    assert!(passes(&BEFORE, memory, &[ARGUMENT_AT_0X10]));
    assert!(!passes(&BEFORE, memory, &[0x9100_c3e0])); // add x0, sp, #0x30
    let returned = |after: &[u32]| run(&BEFORE, memory, after).1.is_returned(Some(24), memory);
    assert!(returned(&COPY));
    for (name, code) in [
        ("only the first bytes", &COPY[..3]),
        ("only the last bytes", &[COPY[0], COPY[3], COPY[4]]),
        (
            "not the last byte",
            &[0x3900_9fe3, COPY[0], COPY[1], COPY[2], COPY[3], COPY[4]],
        ), // strb w3, [sp, #0x27]
        ("loaded over", &[COPY[0], COPY[1], 0x3dc0_0045, COPY[2], COPY[3], COPY[4]]), // ldr q5, [x2]
        ("moved over", &[COPY[0], COPY[1], 0x9e67_0065, COPY[2], COPY[3], COPY[4]]),  // fmov d5, x3
        ("to somewhere else", &[COPY[0], COPY[1], 0x3d80_0045, COPY[3], COPY[4]]),    // str q5, [x2]
    ] {
        assert!(!returned(code), "{name}");
    }
    // A call keeps no vector register.
    let (layout, mut values) = run(&BEFORE, memory, &[COPY[0], COPY[1], COPY[3], COPY[4], 0xaa13_03e0]); // mov x0, x19
    assert!(values.call_without_result(&layout, Some(8)));
    values.step(&layout, COPY[0]);
    values.step(&layout, COPY[2]);
    assert!(!values.is_returned(Some(24), memory));
    // The address of the result itself was passed on.
    let (layout, values) = run(&[], memory, &[]);
    assert!(values.is_returned(Some(24), memory));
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
    let memory = Convention::Memory(Some(24));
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
    assert!(values.call_with_result(&layout, Some(24), Convention::Registers));
    assert!(values.passes_result(Some(8)));
    values.step(&layout, ARGUMENT_AT_0X10);
    assert!(!values.passes_result(Some(8)));
    assert!(!values.call_with_result(&layout, Some(8), Convention::Registers));
}

#[test]
fn an_address_of_the_result_counts_wherever_it_went()
{
    const ARGUMENT_AT_0X48: u32 = 0x9101_23e0; // add x0, sp, #0x48
    const ARGUMENT_AT_0X30: u32 = 0x9100_c3e0; // add x0, sp, #0x30
    let memory = Convention::Memory(Some(24));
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
    let memory = Convention::Memory(Some(24));
    let copied = |arguments: &[u32], argument| {
        let (layout, mut values) = run(&[RESULT_AT_0X10], memory, arguments);
        values.copy(&layout);
        values.step(&layout, argument);
        values.passes_result(Some(24))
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
    let after = [0xf940_07e9, 0x3dc0_07e0, 0x3d80_0120, 0xf940_13e5, 0xf900_0925];
    let memory = Convention::Memory(Some(24));
    assert!(!run(&before, memory, &after).1.is_returned(Some(24), memory));
}

/// `mem::swap` of two references, or a method that changes one in a struct.
#[test]
fn an_address_that_a_call_can_change_is_not_trusted()
{
    const STORE_ADDRESS: [u32; 2] = [
        0x9100_43e9, // add x9, sp, #0x10
        0xf900_1fe9, // str x9, [sp, #0x38]
    ];
    const LOAD_ADDRESS: u32 = 0xf940_1fe8; // ldr x8, [sp, #0x38]
    let memory = Convention::Memory(Some(24));
    let with = |give: &[u32]| [&STORE_ADDRESS[..], give, &[LOAD_ADDRESS]].concat();
    assert!(passes(&with(&[]), memory, &[ARGUMENT_AT_0X10]));
    // `add x0, sp, #0x38` and a call before the address is used.
    assert!(!passes(&with(&[0x9100_e3e0, BL]), memory, &[ARGUMENT_AT_0X10]));
    // Of something before it, which can have it in it.
    assert!(!passes(&with(&[0x9100_c3e0, BL]), memory, &[ARGUMENT_AT_0X10]));
}

#[test]
fn the_size_or_the_use_of_x8_tells_how_a_function_returns()
{
    let uses = Layout::new(START, [&PROLOGUE[..], &[0xf900_07e8, BL, RET]].concat());
    let leaves = Layout::new(START, [&PROLOGUE[..], &[0x5280_0008, 0xf900_07e8, RET]].concat()); // mov w8, #0
    for (size, used, left) in [
        (Some(8), Convention::Registers, Convention::Registers),
        (Some(16), Convention::Memory(Some(16)), Convention::Registers),
        (Some(17), Convention::Memory(Some(17)), Convention::Memory(Some(17))),
        (None, Convention::Memory(None), Convention::Registers),
    ] {
        assert_eq!((uses.convention(size), leaves.convention(size)), (used, left), "{size:?}");
    }
}
