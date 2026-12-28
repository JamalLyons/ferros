//! arm64 calls and indirect jumps, for the stack unwinder's look at how a thread got to an
//! address that holds no code.

use super::arm64_frame::{bits, register, sign_extend};

/// A call or an indirect jump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Branch
{
    /// `bl`: a call to the instruction's address plus this.
    Call(i64),
    /// `blr x<n>` and its authenticating forms: a call to the address in the register.
    CallRegister(u8),
    /// `br x<n>` and its authenticating forms.
    JumpRegister(u8),
}

/// The call or indirect jump `insn` is, if any. The encodings are those of "Unconditional
/// branch (register)" and "Unconditional branch (immediate)" in the Arm Architecture
/// Reference Manual, C4.1.
pub(crate) fn branch(insn: u32) -> Option<Branch>
{
    if bits(insn, 26, 6) == 0b10_0101 {
        return Some(Branch::Call(sign_extend(bits(insn, 0, 26), 26) * 4));
    }
    // Bit 24 is set in the forms that authenticate with a second register.
    if insn & 0xfe9f_f000 != 0xd61f_0000 {
        return None;
    }
    match bits(insn, 21, 2) {
        0 => Some(Branch::JumpRegister(register(insn, 5))),
        1 => Some(Branch::CallRegister(register(insn, 5))),
        _ => None,
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn calls_and_indirect_jumps_are_recognized()
    {
        const CASES: &[(u32, Option<Branch>)] = &[
            (0x9400_0002, Some(Branch::Call(8))),
            (0x97ff_ffff, Some(Branch::Call(-4))),
            (0xd63f_0100, Some(Branch::CallRegister(8))),
            // blraaz x8, blraa x8, x17
            (0xd63f_091f, Some(Branch::CallRegister(8))),
            (0xd73f_0911, Some(Branch::CallRegister(8))),
            (0xd61f_0020, Some(Branch::JumpRegister(1))),
            // braaz x16
            (0xd61f_0a1f, Some(Branch::JumpRegister(16))),
            // ret, retaa, b, cbz, nop
            (0xd65f_03c0, None),
            (0xd65f_0bff, None),
            (0x1400_0002, None),
            (0xb400_0040, None),
            (0xd503_201f, None),
        ];
        for (insn, expected) in CASES {
            assert_eq!(branch(*insn), *expected, "{insn:#010x}");
        }
    }
}
