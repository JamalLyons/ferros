//! Which SIMD and floating-point registers an arm64 instruction writes, for the stack unwinder.
//!
//! A caller's V8-V15 are still in the registers only when nothing that ran since the call
//! wrote them. [`written`] answers that for one instruction. When it is not sure, it names too
//! many registers, never too few: a value that is wrongly given up shows as unavailable, one
//! that is wrongly kept shows as a wrong number.

use super::arm64_frame::{bits, register};

/// Every register.
const ALL: u32 = u32::MAX;

/// Registers `insn` may write: bit `n` for V`n` or any part of it.
pub(crate) fn written(insn: u32) -> u32
{
    match bits(insn, 25, 4) {
        // Data processing on general registers, immediate and register.
        0b1000 | 0b1001 | 0b0101 | 0b1101 => 0,
        // Loads and stores of general registers.
        0b0100 | 0b1100 => 0,
        0b0110 | 0b1110 => load_store(insn),
        // SIMD and floating-point data processing has one destination. Some of these write a
        // general register instead, which this does not tell apart.
        0b0111 | 0b1111 => 1 << register(insn, 0),
        // Branches and system instructions. A call keeps the low halves of V8-V15.
        0b1010 | 0b1011 if !changes_streaming_mode(insn) => 0,
        // SVE, SME and encodings without a meaning here.
        _ => ALL,
    }
}

/// The SIMD and floating-point registers a load or store with a scaled, unscaled or paired
/// address transfers, in memory order. `None` for one of general registers.
pub(crate) fn transferred(insn: u32) -> [Option<u8>; 2]
{
    if bits(insn, 26, 1) == 0 {
        return [None; 2];
    }
    let second = (bits(insn, 27, 3) == 0b101).then(|| register(insn, 10));
    [Some(register(insn, 0)), second]
}

/// [`written`] for a load or store of SIMD and floating-point registers.
fn load_store(insn: u32) -> u32
{
    let load = bits(insn, 22, 1) == 1;
    let first = 1 << register(insn, 0);
    let registers = match (bits(insn, 27, 3), bits(insn, 24, 2)) {
        // A pair.
        (0b101, _) => first | 1 << register(insn, 10),
        // One register: an unsigned offset, then the other immediate forms and a register offset.
        (0b111, 0b01) => first,
        (0b111, 0b00) if bits(insn, 21, 1) == 0 || bits(insn, 10, 2) == 0b10 => first,
        // A literal is always loaded.
        (0b011, 0b00) => return first,
        // Structures: up to four registers in a row, V0 after V31.
        (0b001, _) if bits(insn, 31, 1) == 0 => 0b1111_u32.rotate_left(u32::from(register(insn, 0))),
        // Atomics and later additions.
        _ => return ALL,
    };
    if load { registers } else { 0 }
}

/// `smstart`, `smstop` and a write of `SVCR`: entering or leaving streaming mode clears the
/// registers.
fn changes_streaming_mode(insn: u32) -> bool
{
    insn & 0xffff_f0ff == 0xd503_407f || insn & 0xffff_ffe0 == 0xd51b_4240
}

#[cfg(test)]
mod tests
{
    use super::*;

    /// Encodings from `clang -arch arm64 -c` and `objdump -d`.
    #[test]
    fn names_the_registers_an_instruction_writes()
    {
        for (insn, registers, text) in [
            (0x1e68_2928, 1 << 8, "fadd d8, d9, d8"),
            (0x1e27_0109, 1 << 9, "fmov s9, w8"),
            (0x4ea9_1d28, 1 << 8, "mov v8.16b, v9.16b"),
            (0x6d41_23e9, 1 << 9 | 1 << 8, "ldp d9, d8, [sp, #16]"),
            (0x6d01_23e9, 0, "stp d9, d8, [sp, #16]"),
            (0xfd40_0be8, 1 << 8, "ldr d8, [sp, #16]"),
            (0xfd00_0be8, 0, "str d8, [sp, #16]"),
            (0x3cc1_0408, 1 << 8, "ldr q8, [x0], #16"),
            (0x3c81_0408, 0, "str q8, [x0], #16"),
            (0xfc61_7808, 1 << 8, "ldr d8, [x0, x1, lsl #3]"),
            (0x5c00_0008, 1 << 8, "ldr d8, <literal>"),
            (0x4c40_2008, 0b1111 << 8, "ld1 { v8.16b-v11.16b }, [x0]"),
            (0x4c40_201e, 0b11 << 30 | 0b11, "ld1 { v30.16b-v1.16b }, [x0]"),
            (0x4c00_2008, 0, "st1 { v8.16b-v11.16b }, [x0]"),
            (0xf940_0008, 0, "ldr x8, [x0]"),
            (0xa941_7bfd, 0, "ldp x29, x30, [sp, #16]"),
            (0x8b09_0108, 0, "add x8, x8, x9"),
            (0x9100_0508, 0, "add x8, x8, #1"),
            (0x9400_0010, 0, "bl"),
            (0xd503_201f, 0, "nop"),
            (0xd503_477f, ALL, "smstart"),
            (0xd503_467f, ALL, "smstop"),
            (0xd51b_4240, ALL, "msr SVCR, x0"),
            (0xd51b_4400, 0, "msr FPCR, x0"),
            (0x2538_c008, ALL, "mov z8.b, #0"),
            // Not from the assembler: forms this module does not know.
            (0x6d40_2008, 1 << 8, "ldp d8, d8, [x0]"),
            (0xfc28_0000, ALL, "ldfadd d8, d0, [x0]"),
            (0xcc40_2008, ALL, "unallocated"),
        ] {
            assert_eq!(written(insn), registers, "{text}");
        }
    }

    #[test]
    fn names_the_registers_a_load_or_store_transfers()
    {
        assert_eq!(transferred(0x6d01_23e9), [Some(9), Some(8)], "stp d9, d8, [sp, #16]");
        assert_eq!(transferred(0xfd00_0be8), [Some(8), None], "str d8, [sp, #16]");
        assert_eq!(transferred(0xa941_7bfd), [None; 2], "ldp x29, x30, [sp, #16]");
    }
}
