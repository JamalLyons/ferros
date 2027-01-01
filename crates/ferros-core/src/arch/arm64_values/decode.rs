//! What an arm64 instruction does, as far as [`Values`](super::Values) follows it.

use super::super::arm64_frame::{Indexing, bits, register, sign_extend};
use super::RESULT_ADDRESS;

/// An instruction that is followed.
#[derive(Debug, Clone, Copy)]
pub(super) enum Operation
{
    /// `to = from + offset`, 64 bits, where 31 is `sp`.
    Add
    {
        to: u8,
        from: u8,
        offset: i64,
    },
    Move
    {
        to: u8,
        from: u8,
        wide: bool,
    },
    /// `to = from & 1`.
    LowBit
    {
        to: u8,
        from: u8,
    },
    Constant
    {
        to: u8,
        value: u64,
    },
    Access(Access),
}

/// A load or store of one register or two.
#[derive(Debug, Clone, Copy)]
pub(super) struct Access
{
    pub(super) load: bool,
    pub(super) simd: bool,
    pub(super) registers: Registers,
    /// Bytes per register.
    pub(super) size: i64,
    pub(super) base: u8,
    pub(super) offset: i64,
    pub(super) indexing: Indexing,
}

/// One register or two.
#[derive(Debug, Clone, Copy)]
pub(super) struct Registers
{
    registers: [u8; 2],
    count: usize,
}

impl Registers
{
    pub(super) fn iter(&self) -> std::slice::Iter<'_, u8>
    {
        self.registers[..self.count].iter()
    }
}

impl Operation
{
    pub(super) fn decode(insn: u32) -> Option<Self>
    {
        let (rd, rn) = (register(insn, 0), register(insn, 5));
        // `add`/`sub x<d>, x<n>, #imm`, without flags.
        if bits(insn, 23, 6) == 0b10_0010 && bits(insn, 31, 1) == 1 && bits(insn, 29, 1) == 0 {
            let shift = if bits(insn, 22, 1) == 1 { 12 } else { 0 };
            let imm = i64::from(bits(insn, 10, 12)) << shift;
            let offset = if bits(insn, 30, 1) == 1 { -imm } else { imm };
            return Some(Self::Add {
                to: rd,
                from: rn,
                offset,
            });
        }
        // `mov x<d>, x<m>`: `orr` with the zero register and no shift.
        if insn & 0x7fff_ffe0 & !(0x1f << 16) == 0x2a00_03e0 {
            return Some(Self::Move {
                to: rd,
                from: register(insn, 16),
                wide: bits(insn, 31, 1) == 1,
            });
        }
        // `and x<d>, x<n>, #1`, in 32 or 64 bits.
        if matches!(insn & 0xffff_fc00, 0x1200_0000 | 0x9240_0000) {
            return Some(Self::LowBit { to: rd, from: rn });
        }
        // `movz`.
        if insn & 0x7f80_0000 == 0x5280_0000 {
            let value = u64::from(bits(insn, 5, 16)) << (16 * bits(insn, 21, 2));
            return Some(Self::Constant { to: rd, value });
        }
        Access::decode(insn).map(Self::Access)
    }
}

impl Access
{
    pub(super) fn decode(insn: u32) -> Option<Self>
    {
        let simd = bits(insn, 26, 1) == 1;
        let (rt, rn) = (register(insn, 0), register(insn, 5));
        match bits(insn, 27, 3) {
            0b101 if bits(insn, 25, 1) == 0 => {
                let size = match (simd, bits(insn, 30, 2)) {
                    (false, 0) | (true, 0) => 4,
                    (false, 2) | (true, 1) => 8,
                    (true, 2) => 16,
                    // `ldpsw` changes the value.
                    _ => return None,
                };
                let indexing = match bits(insn, 23, 2) {
                    0 | 2 => Indexing::Offset,
                    1 => Indexing::PostIndex,
                    _ => Indexing::PreIndex,
                };
                Some(Self {
                    load: bits(insn, 22, 1) == 1,
                    simd,
                    registers: Registers {
                        registers: [rt, register(insn, 10)],
                        count: 2,
                    },
                    size,
                    base: rn,
                    offset: sign_extend(bits(insn, 15, 7), 7) * size,
                    indexing,
                })
            }
            0b111 => {
                let (size, load) = match (simd, bits(insn, 30, 2), bits(insn, 22, 2)) {
                    (true, 0, opc @ 2..) => (16, opc == 3),
                    (true, size, opc @ ..2) => (1 << size, opc == 1),
                    (false, size, opc @ ..2) => (1 << size, opc == 1),
                    // Loads with a sign, and `prfm`.
                    _ => return None,
                };
                let (offset, indexing) = match (bits(insn, 24, 2), bits(insn, 21, 1), bits(insn, 10, 2)) {
                    (1, _, _) => (i64::from(bits(insn, 10, 12)) * size, Indexing::Offset),
                    (0, 0, form) => {
                        let indexing = match form {
                            1 => Indexing::PostIndex,
                            3 => Indexing::PreIndex,
                            _ => Indexing::Offset,
                        };
                        (sign_extend(bits(insn, 12, 9), 9), indexing)
                    }
                    _ => return None,
                };
                Some(Self {
                    load,
                    simd,
                    registers: Registers {
                        registers: [rt, 0],
                        count: 1,
                    },
                    size,
                    base: rn,
                    offset,
                    indexing,
                })
            }
            _ => None,
        }
    }
}

/// Where `insn` can name general registers: the lowest bit of each field. Elsewhere it can have a
/// number that looks like one.
pub(super) fn register_fields(insn: u32) -> &'static [u32]
{
    match bits(insn, 25, 4) {
        // `adr` and `movk` have a number in all other fields, `extr` has a second operand, and the
        // rest have one.
        0b1000 | 0b1001 => match bits(insn, 23, 3) {
            0b000 | 0b001 | 0b101 => &[0],
            0b111 => &[0, 5, 16],
            _ => &[0, 5],
        },
        // With three operands, or with two.
        0b0101 | 0b1101 if bits(insn, 24, 5) == 0b1_1011 => &[0, 5, 10, 16],
        0b0101 | 0b1101 => &[0, 5, 16],
        // A branch goes on behind itself or to an offset.
        0b1010 | 0b1011 => &[],
        _ => &[0, 5, 10, 16],
    }
}

/// Whether `insn` may read or write general register `wanted`.
pub(super) fn mentions(insn: u32, wanted: u8) -> bool
{
    match Operation::decode(insn) {
        Some(Operation::Add { to, from, .. } | Operation::Move { to, from, .. } | Operation::LowBit { to, from }) => {
            [to, from].contains(&wanted)
        }
        Some(Operation::Constant { to, .. }) => to == wanted,
        Some(Operation::Access(access)) => {
            access.base == wanted || !access.simd && access.registers.iter().any(|&register| register == wanted)
        }
        None => register_fields(insn).iter().any(|&low| register(insn, low) == wanted),
    }
}

/// Whether `insn` may read `x8`.
pub(super) fn reads_result_address(insn: u32) -> bool
{
    match Operation::decode(insn) {
        Some(Operation::Add { from, .. } | Operation::Move { from, .. } | Operation::LowBit { from, .. }) => {
            from == RESULT_ADDRESS
        }
        Some(Operation::Constant { .. }) => false,
        Some(Operation::Access(access)) => {
            access.base == RESULT_ADDRESS
                || !access.load && !access.simd && access.registers.iter().any(|&register| register == RESULT_ADDRESS)
        }
        // The fields where operands are.
        None => {
            let mut operands = register_fields(insn).iter().filter(|&&low| low != 0);
            operands.any(|&low| register(insn, low) == RESULT_ADDRESS)
        }
    }
}
