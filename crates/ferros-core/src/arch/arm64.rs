//! 64-bit ARM (AArch64).

use super::{Arch, DecodedInstruction, UndefinedReturnAddress, arm64_flow};
use crate::error::backend::{BackendError, BackendResult};
use crate::types::{Address, Architecture, Registers, vector_register};

/// AArch64 architecture knowledge.
///
/// Two answers depend on the target's conventions, not the CPU, so `Arm64` holds them:
///
/// - `addressable_bits`: how many low address bits are significant, which decides what
///   pointer-authentication stripping clears.
/// - [`undefined_return_address`](Arch::undefined_return_address): what an `Undefined`
///   return-address rule in call frame information means.
///
/// [`Arm64::new`] and [`Default`] use
/// [`DEFAULT_ADDRESSABLE_BITS`](Self::DEFAULT_ADDRESSABLE_BITS) and
/// [`UndefinedReturnAddress::LinkRegister`]. A platform crate configures its targets
/// explicitly with [`Arm64::with_addressable_bits`] and
/// [`Arm64::with_undefined_return_address`] and hands the result to the session through
/// [`Backend::arch`](crate::backend::Backend::arch).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Arm64
{
    addressable_bits: u8,
    undefined_return_address: UndefinedReturnAddress,
}

impl Arm64
{
    /// Index of the frame pointer X29 in [`Registers::general`].
    pub(crate) const FRAME_POINTER_INDEX: usize = 29;

    /// Index of the link register X30 in [`Registers::general`].
    pub(crate) const LINK_REGISTER_INDEX: usize = 30;

    /// Number of general register slots (X0 through X30).
    pub(crate) const GENERAL_REGISTER_COUNT: usize = 31;

    /// DWARF register number for SP.
    pub(crate) const STACK_POINTER_DWARF_REGISTER: usize = 31;

    /// DWARF register number for the program counter.
    pub(crate) const PROGRAM_COUNTER_DWARF_REGISTER: usize = 32;

    /// Name of AArch64 DWARF register `number`: `x0`–`x30`, `sp`, `pc`, and `v0`–`v31`.
    ///
    /// Numbers this engine does not name (system registers, predicate registers, and
    /// anything past `v31`) return `None`.
    #[must_use]
    pub(crate) fn dwarf_register_name(number: u16) -> Option<&'static str>
    {
        static NAMES: [&str; Arm64::PROGRAM_COUNTER_DWARF_REGISTER + 1] = [
            "x0", "x1", "x2", "x3", "x4", "x5", "x6", "x7", "x8", "x9", "x10", "x11", "x12", "x13", "x14", "x15", "x16",
            "x17", "x18", "x19", "x20", "x21", "x22", "x23", "x24", "x25", "x26", "x27", "x28", "x29", "x30", "sp", "pc",
        ];
        static VECTORS: [&str; 32] = [
            "v0", "v1", "v2", "v3", "v4", "v5", "v6", "v7", "v8", "v9", "v10", "v11", "v12", "v13", "v14", "v15", "v16",
            "v17", "v18", "v19", "v20", "v21", "v22", "v23", "v24", "v25", "v26", "v27", "v28", "v29", "v30", "v31",
        ];
        match vector_register(number) {
            Some(register) => VECTORS.get(usize::from(register)).copied(),
            None => NAMES.get(usize::from(number)).copied(),
        }
    }

    /// X19, the first callee-saved general register.
    pub(crate) const FIRST_CALLEE_SAVED_INDEX: u8 = 19;

    /// 47-bit user address space, the configuration used on Apple Silicon.
    pub const DEFAULT_ADDRESSABLE_BITS: u8 = 47;

    /// Length in bytes of every A64 instruction.
    pub(crate) const INSTRUCTION_LENGTH: usize = 4;

    /// `BRK #0` (0xD4200000), little-endian.
    pub const TRAP_INSTRUCTION: [u8; 4] = [0x00, 0x00, 0x20, 0xD4];

    /// Arm64 with [`DEFAULT_ADDRESSABLE_BITS`](Self::DEFAULT_ADDRESSABLE_BITS).
    #[must_use]
    pub const fn new() -> Self
    {
        Self {
            addressable_bits: Self::DEFAULT_ADDRESSABLE_BITS,
            undefined_return_address: UndefinedReturnAddress::LinkRegister,
        }
    }

    /// Arm64 whose user pointers have `bits` significant bits, with the default
    /// [`UndefinedReturnAddress::LinkRegister`] rule.
    ///
    /// `bits = 64` disables pointer-authentication stripping.
    ///
    /// # Errors
    ///
    /// [`BackendError::Unsupported`] if `bits` is not in `1..=64`.
    pub fn with_addressable_bits(bits: u8) -> BackendResult<Self>
    {
        if (1..=64).contains(&bits) {
            Ok(Self {
                addressable_bits: bits,
                ..Self::new()
            })
        } else {
            Err(BackendError::Unsupported(format!(
                "arm64 addressable bits must be in 1..=64, got {bits}"
            )))
        }
    }

    /// This arm64 with `rule` as the meaning of an `Undefined` return-address rule.
    #[must_use]
    pub const fn with_undefined_return_address(self, rule: UndefinedReturnAddress) -> Self
    {
        Self {
            undefined_return_address: rule,
            ..self
        }
    }

    /// Number of significant address bits in user pointers.
    #[must_use]
    pub const fn addressable_bits(&self) -> u8
    {
        self.addressable_bits
    }

    /// Whether `instruction` is a register-indirect call: `blr`, or the pointer
    /// authenticating `blraa`, `blraaz`, `blrab`, `blrabz`.
    #[must_use]
    pub const fn is_indirect_call(instruction: u32) -> bool
    {
        instruction & 0xffff_fc1f == 0xd63f_0000 || instruction & 0xfeff_f800 == 0xd63f_0800
    }
}

impl Default for Arm64
{
    fn default() -> Self
    {
        Self::new()
    }
}

impl Arch for Arm64
{
    fn architecture(&self) -> Architecture
    {
        Architecture::Arm64
    }

    fn trap_instruction(&self) -> &'static [u8]
    {
        &Self::TRAP_INSTRUCTION
    }

    fn is_trap_instruction(&self, bytes: &[u8]) -> bool
    {
        // BRK #imm16: 1101 0100 001 imm16 000 00.
        bytes
            .try_into()
            .is_ok_and(|word| u32::from_le_bytes(word) & 0xffe0_001f == 0xd420_0000)
    }

    fn call_return_address(&self, pc: Address, instruction: &[u8]) -> Option<Address>
    {
        let word = u32::from_le_bytes(instruction.try_into().ok()?);
        // BL imm26, BLR Xn, the pointer-authenticated BLRAA/BLRAB Xn, Xm and
        // BLRAAZ/BLRABZ Xn (arm64e). B/BR, their authenticated forms and RET do not
        // create a return address.
        let bl = word & 0xfc00_0000 == 0x9400_0000;
        let blr = word & 0xffff_fc1f == 0xd63f_0000;
        let blra = word & 0xffff_f800 == 0xd73f_0800;
        let blraz = word & 0xffff_f81f == 0xd63f_081f;
        (bl || blr || blra || blraz).then(|| pc + 4)
    }

    fn successors(&self, pc: Address, instruction: &[u8]) -> Option<Vec<Address>>
    {
        let found = arm64_flow::successors(pc.value(), u32::from_le_bytes(instruction.try_into().ok()?))?;
        Some(found.into_iter().map(Address::new).collect())
    }

    fn pc(&self, registers: &Registers) -> Address
    {
        registers.pc
    }

    fn set_pc(&self, registers: &mut Registers, value: Address)
    {
        registers.pc = value;
    }

    fn sp(&self, registers: &Registers) -> Address
    {
        registers.sp
    }

    fn set_sp(&self, registers: &mut Registers, value: Address)
    {
        registers.sp = value;
    }

    fn fp(&self, registers: &Registers) -> Address
    {
        registers.fp
    }

    /// `Registers` holds x29 twice, as `fp` and as `general[29]`; both are updated so
    /// they never disagree.
    fn set_fp(&self, registers: &mut Registers, value: Address)
    {
        registers.fp = value;
        if let Some(slot) = registers.general.get_mut(Self::FRAME_POINTER_INDEX) {
            *slot = value.value();
        }
    }

    fn link_register(&self, registers: &Registers) -> Option<Address>
    {
        registers.general.get(Self::LINK_REGISTER_INDEX).copied().map(Address::new)
    }

    fn set_link_register(&self, registers: &mut Registers, value: Address) -> BackendResult<()>
    {
        let len = registers.general.len();
        let slot = registers
            .general
            .get_mut(Self::LINK_REGISTER_INDEX)
            .ok_or_else(|| BackendError::Unsupported(format!("register set has {len} general registers; x30 is missing")))?;
        *slot = value.value();
        Ok(())
    }

    fn undefined_return_address(&self) -> UndefinedReturnAddress
    {
        self.undefined_return_address
    }

    fn callee_saved_register_mask(&self) -> u32
    {
        // X19 through X29, including the frame pointer.
        ((1 << Self::LINK_REGISTER_INDEX) - 1) & !((1 << Self::FIRST_CALLEE_SAVED_INDEX) - 1)
    }

    /// After `BRK` the reported pc is the address of the `BRK` itself: no adjustment.
    fn pc_after_trap(&self, reported_pc: Address) -> Address
    {
        reported_pc
    }

    /// Clears every bit at and above `addressable_bits`. Only valid for user-space
    /// addresses (kernel addresses have those bits set rather than cleared).
    fn strip_pointer_auth(&self, address: Address) -> Address
    {
        if self.addressable_bits >= 64 {
            return address;
        }
        let mask = (1u64 << self.addressable_bits) - 1;
        Address::new(address.value() & mask)
    }

    fn max_instruction_length(&self) -> usize
    {
        Self::INSTRUCTION_LENGTH
    }

    fn decode_instruction(&self, address: Address, bytes: &[u8]) -> BackendResult<DecodedInstruction>
    {
        let Some(word) = bytes.first_chunk::<{ Self::INSTRUCTION_LENGTH }>() else {
            return Err(BackendError::InvalidState(format!(
                "{} bytes at {address} are less than one arm64 instruction",
                bytes.len()
            )));
        };
        let word = u32::from_le_bytes(*word);
        let Ok(instruction) = exarmo_aarch64::decode_word(word) else {
            return Ok(DecodedInstruction::new(
                Self::INSTRUCTION_LENGTH,
                ".inst".to_owned(),
                format!("{word:#010x}"),
                None,
            ));
        };
        let located = instruction.at(address.value());
        let mut text = InstructionText::default();
        if let Err(error) = located.write_tokens(&mut text) {
            return Err(BackendError::InvalidState(format!(
                "formatting the instruction {word:#010x} at {address}: {error}"
            )));
        }
        Ok(DecodedInstruction::new(
            Self::INSTRUCTION_LENGTH,
            text.mnemonic,
            text.operands,
            located.branch().target.map(Address::new),
        ))
    }
}

/// An instruction's text split into mnemonic and operands, with the frame pointer and
/// link register written `x29` and `x30` as `objdump` and lldb write them.
#[derive(Default)]
struct InstructionText
{
    mnemonic: String,
    operands: String,
}

impl exarmo_aarch64::TokenSink for InstructionText
{
    fn text(&mut self, kind: exarmo_aarch64::TokenKind, operand: Option<u8>, text: &str) -> std::fmt::Result
    {
        use exarmo_aarch64::TokenKind;
        match kind {
            TokenKind::Mnemonic => self.mnemonic.push_str(text),
            // The tab between the mnemonic and the operands.
            TokenKind::Text if operand.is_none() && self.operands.is_empty() => {}
            TokenKind::Register => self.operands.push_str(match text {
                "fp" => "x29",
                "lr" => "x30",
                _ => text,
            }),
            _ => self.operands.push_str(text),
        }
        Ok(())
    }

    fn value(
        &mut self,
        kind: exarmo_aarch64::TokenKind,
        operand: Option<u8>,
        value: &dyn std::fmt::Display,
    ) -> std::fmt::Result
    {
        self.text(kind, operand, &value.to_string())
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn regs() -> Registers
    {
        let mut regs = Registers::new().with_arch(Architecture::Arm64);
        regs.general = vec![0; 31];
        regs
    }

    #[test]
    fn indirect_calls_are_recognized()
    {
        // blr x8, blraa x8, x9, blraaz x8, blrab x8, x9, blrabz x8.
        for call in [0xd63f_0100, 0xd73f_0909, 0xd63f_091f, 0xd73f_0d09, 0xd63f_0d1f] {
            assert!(Arm64::is_indirect_call(call), "{call:#x}");
        }
        // bl, br x8, ret.
        for other in [0x9400_0010, 0xd61f_0100, 0xd65f_03c0] {
            assert!(!Arm64::is_indirect_call(other), "{other:#x}");
        }
    }

    #[test]
    fn calls_have_a_return_address_but_other_branches_do_not()
    {
        let arch = Arm64::new();
        let pc = Address::new(0x1000);
        for word in [0x9400_0000_u32, 0x97ff_ffff, 0xd63f_0000, 0xd63f_03c0] {
            assert_eq!(arch.call_return_address(pc, &word.to_le_bytes()), Some(pc + 4));
        }
        for word in [0x1400_0000_u32, 0xd61f_0000, 0xd65f_03c0, 0xd420_0000] {
            assert_eq!(arch.call_return_address(pc, &word.to_le_bytes()), None);
        }
        assert_eq!(arch.call_return_address(pc, &[0x94]), None);
    }

    #[test]
    fn successors_are_those_of_each_kind_of_branch()
    {
        let arch = Arm64::new();
        let pc = Address::new(0x1_0000_4000);
        let at = |offset: i64| pc.value().checked_add_signed(offset).map(Address::new).unwrap();
        for (name, word, expected) in [
            ("nop", 0xd503_201f_u32, Some(vec![at(4)])),
            ("mov x0, x1", 0xaa01_03e0, Some(vec![at(4)])),
            ("svc #0x80", 0xd400_1001, Some(vec![at(4)])),
            ("bl +0x100", 0x9400_0040, Some(vec![at(4)])),
            ("blr x8", 0xd63f_0100, Some(vec![at(4)])),
            ("b +0x100", 0x1400_0040, Some(vec![at(0x100)])),
            ("b -8", 0x17ff_fffe, Some(vec![at(-8)])),
            ("b.ne +0x10", 0x5400_0081, Some(vec![at(0x10), at(4)])),
            ("cbz w0, +0x10", 0x3400_0080, Some(vec![at(0x10), at(4)])),
            ("tbnz w0, #0, +0x10", 0x3700_0080, Some(vec![at(0x10), at(4)])),
            ("ret", 0xd65f_03c0, Some(vec![])),
            ("brk #1", 0xd420_0020, Some(vec![])),
            ("udf #0", 0, Some(vec![])),
            ("br x8", 0xd61f_0100, None),
        ] {
            assert_eq!(arch.successors(pc, &word.to_le_bytes()), expected, "{name}");
        }
        assert_eq!(arch.successors(pc, &[0x1f]), None, "a part of an instruction");
    }

    /// Issue #120 (4): the arm64e pointer-authenticated calls return to `pc + 4`; their
    /// branch-only forms (BRAA, BRAAZ, RETAA) are not calls.
    #[test]
    fn pointer_authenticated_calls_have_a_return_address()
    {
        let arch = Arm64::new();
        let pc = Address::new(0x1_0000_4000);
        let calls = [
            ("BLRAA x16, x17", 0xd73f_0a11_u32),
            ("BLRAB x8, sp", 0xd73f_0d1f),
            ("BLRAAZ x16", 0xd63f_0a1f),
            ("BLRABZ x1", 0xd63f_0c3f),
        ];
        for (name, word) in calls {
            assert_eq!(arch.call_return_address(pc, &word.to_le_bytes()), Some(pc + 4), "{name}");
        }
        let branches = [
            ("BRAA x16, x17", 0xd71f_0a11_u32),
            ("BRAAZ x16", 0xd61f_0a1f),
            ("RETAA", 0xd65f_0bff),
            ("BLR with a nonzero low field", 0xd63f_0201),
        ];
        for (name, word) in branches {
            assert_eq!(arch.call_return_address(pc, &word.to_le_bytes()), None, "{name}");
        }
    }

    #[test]
    fn trap_bytes_are_brk_0()
    {
        let arch = Arm64::new();
        assert_eq!(arch.trap_instruction(), &[0x00, 0x00, 0x20, 0xD4]);
        assert_eq!(u32::from_le_bytes(Arm64::TRAP_INSTRUCTION), 0xD420_0000);
        assert_eq!(arch.architecture(), Architecture::Arm64);
        assert_eq!(Arm64::default(), arch);
        assert_eq!(arch.addressable_bits(), 47);
        assert_eq!(arch.undefined_return_address(), UndefinedReturnAddress::LinkRegister);
    }

    #[test]
    fn undefined_return_address_is_configurable()
    {
        let arch = Arm64::with_addressable_bits(52)
            .expect("valid")
            .with_undefined_return_address(UndefinedReturnAddress::EndOfStack);
        assert_eq!(arch.undefined_return_address(), UndefinedReturnAddress::EndOfStack);
        assert_eq!(arch.addressable_bits(), 52, "the rule keeps the address width");
        assert_eq!(
            Arm64::with_addressable_bits(39).expect("valid").undefined_return_address(),
            UndefinedReturnAddress::LinkRegister
        );
    }

    #[test]
    fn any_brk_is_a_trap_instruction()
    {
        let arch = Arm64::new();
        let traps = [
            ("BRK #0", 0xd420_0000_u32),
            ("BRK #1", 0xd420_0020),
            ("BRK #0xf000", 0xd43e_0000),
            ("BRK #0xffff", 0xd43f_ffe0),
        ];
        for (name, word) in traps {
            assert!(arch.is_trap_instruction(&word.to_le_bytes()), "{name}");
        }
        let others = [
            ("NOP", 0xd503_201f_u32),
            ("HLT #0", 0xd440_0000),
            ("SVC #0x80", 0xd400_1001),
            ("BRK with a nonzero low field", 0xd420_0001),
            ("BRK with a nonzero op2 field", 0xd420_0004),
        ];
        for (name, word) in others {
            assert!(!arch.is_trap_instruction(&word.to_le_bytes()), "{name}");
        }
        assert!(!arch.is_trap_instruction(&[0x00, 0x00, 0x20]), "short read");
        assert!(!arch.is_trap_instruction(&[0x00, 0x00, 0x20, 0xd4, 0x00]), "long read");
    }

    #[test]
    fn accessors_round_trip()
    {
        let arch = Arm64::new();
        let mut regs = regs();
        arch.set_pc(&mut regs, Address::new(0x1000));
        arch.set_sp(&mut regs, Address::new(0x2000));
        arch.set_fp(&mut regs, Address::new(0x3000));
        arch.set_link_register(&mut regs, Address::new(0x4000)).expect("x30 present");
        assert_eq!(arch.pc(&regs), Address::new(0x1000));
        assert_eq!(arch.sp(&regs), Address::new(0x2000));
        assert_eq!(arch.fp(&regs), Address::new(0x3000));
        assert_eq!(arch.link_register(&regs), Some(Address::new(0x4000)));
        assert_eq!(regs.pc, Address::new(0x1000));
        assert_eq!(regs.general[30], 0x4000);
        assert_eq!(regs.general[29], 0x3000, "set_fp keeps general[29] in step with fp");
    }

    #[test]
    fn link_register_on_short_register_set()
    {
        let arch = Arm64::new();
        let mut regs = Registers::new().with_arch(Architecture::Arm64);
        regs.general = vec![7; 30];
        assert_eq!(arch.link_register(&regs), None);
        assert!(matches!(
            arch.set_link_register(&mut regs, Address::new(1)),
            Err(BackendError::Unsupported(_))
        ));
        assert_eq!(regs.general, vec![7; 30]);
    }

    #[test]
    fn dwarf_register_names_cover_general_and_vector_registers()
    {
        for number in 0..Arm64::GENERAL_REGISTER_COUNT {
            let number = u16::try_from(number).expect("general register index fits in u16");
            let expected = format!("x{number}");
            assert_eq!(Arm64::dwarf_register_name(number), Some(expected.as_str()));
        }
        assert_eq!(
            Arm64::dwarf_register_name(u16::try_from(Arm64::STACK_POINTER_DWARF_REGISTER).expect("sp fits")),
            Some("sp")
        );
        assert_eq!(
            Arm64::dwarf_register_name(u16::try_from(Arm64::PROGRAM_COUNTER_DWARF_REGISTER).expect("pc fits")),
            Some("pc")
        );
        assert_eq!(gimli::AArch64::X0.0, 0);
        assert_eq!(
            gimli::AArch64::SP.0,
            u16::try_from(Arm64::STACK_POINTER_DWARF_REGISTER).expect("sp fits")
        );
        assert_eq!(
            gimli::AArch64::PC.0,
            u16::try_from(Arm64::PROGRAM_COUNTER_DWARF_REGISTER).expect("pc fits")
        );
        for number in 0..32 {
            let expected = format!("v{number}");
            assert_eq!(
                Arm64::dwarf_register_name(gimli::AArch64::V0.0 + number),
                Some(expected.as_str())
            );
        }
        // `ELR_mode`, the numbers next to the vector registers, and no register.
        for number in [33, gimli::AArch64::V0.0 - 1, gimli::AArch64::V31.0 + 1] {
            assert_eq!(Arm64::dwarf_register_name(number), None);
        }
        assert_eq!(Arm64::dwarf_register_name(u16::MAX), None);
    }

    #[test]
    fn pc_after_trap_is_identity()
    {
        let arch = Arm64::new();
        assert_eq!(arch.pc_after_trap(Address::new(0x1_0000_4000)), Address::new(0x1_0000_4000));
    }

    #[test]
    fn strip_pointer_auth_default_47_bits()
    {
        let arch = Arm64::new();
        assert_eq!(
            arch.strip_pointer_auth(Address::new(0xFFFF_8001_0000_4000)),
            Address::new(0x0000_0001_0000_4000)
        );
        assert_eq!(
            arch.strip_pointer_auth(Address::new(0x8012_3401_0000_4000)),
            Address::new(0x0000_3401_0000_4000)
        );
        // Bit 46 is kept, bit 47 is cleared.
        assert_eq!(
            arch.strip_pointer_auth(Address::new(0x0000_C000_0000_0000)),
            Address::new(0x0000_4000_0000_0000)
        );
        assert_eq!(
            arch.strip_pointer_auth(Address::new(0x1_0000_4000)),
            Address::new(0x1_0000_4000)
        );
    }

    #[test]
    fn strip_pointer_auth_custom_bits()
    {
        let arch = Arm64::with_addressable_bits(39).expect("valid");
        assert_eq!(
            arch.strip_pointer_auth(Address::new(0xFFFF_FF80_0000_1234)),
            Address::new(0x0000_0000_0000_1234)
        );
        let arch = Arm64::with_addressable_bits(64).expect("valid");
        assert_eq!(arch.strip_pointer_auth(Address::new(u64::MAX)), Address::new(u64::MAX));
        let arch = Arm64::with_addressable_bits(1).expect("valid");
        assert_eq!(arch.strip_pointer_auth(Address::new(0xFF)), Address::new(1));
    }

    fn decode(address: u64, word: u32) -> DecodedInstruction
    {
        Arm64::new()
            .decode_instruction(Address::new(address), &word.to_le_bytes())
            .expect("decodes")
    }

    #[test]
    fn decode_instruction_splits_mnemonic_and_operands()
    {
        let stp = decode(0x1000, 0xa9bf_7bfd);
        assert_eq!((stp.length, stp.mnemonic.as_str()), (4, "stp"));
        assert_eq!(stp.operands, "x29, x30, [sp, #-0x10]!");
        assert_eq!(stp.branch_target, None);
        let pac = decode(0x1000, 0xd503_237f);
        assert_eq!((pac.mnemonic.as_str(), pac.operands.as_str()), ("pacibsp", ""));
        let ret = decode(0x1000, 0xd65f_03c0);
        assert_eq!((ret.mnemonic.as_str(), ret.operands.as_str()), ("ret", ""));
    }

    #[test]
    fn decode_instruction_resolves_pc_relative_targets()
    {
        let call = decode(0x1000, 0x9400_0010);
        assert_eq!(call.mnemonic, "bl");
        assert_eq!(call.branch_target, Some(Address::new(0x1040)));
        assert!(call.operands.contains("0x1040"), "{}", call.operands);
        let branch = decode(0x1000, 0x5400_0061);
        assert_eq!(branch.mnemonic, "b.ne");
        assert_eq!(branch.branch_target, Some(Address::new(0x100c)));
        let adrp = decode(0x1_0000_0f00, 0xb000_0000);
        assert_eq!(adrp.mnemonic, "adrp");
        assert_eq!(adrp.branch_target, None);
        assert!(adrp.operands.ends_with("0x100001000"), "{}", adrp.operands);
    }

    #[test]
    fn decode_instruction_keeps_unallocated_words_and_rejects_short_input()
    {
        let word = decode(0x1000, 0xd478_da60);
        assert_eq!((word.mnemonic.as_str(), word.operands.as_str()), (".inst", "0xd478da60"));
        assert_eq!(decode(0x1000, 0xd420_0000).mnemonic, "brk");
        assert!(matches!(
            Arm64::new().decode_instruction(Address::new(0x1000), &[0, 0, 0]),
            Err(BackendError::InvalidState(_))
        ));
    }

    #[test]
    fn addressable_bits_validation()
    {
        assert!(matches!(Arm64::with_addressable_bits(0), Err(BackendError::Unsupported(_))));
        assert!(matches!(Arm64::with_addressable_bits(65), Err(BackendError::Unsupported(_))));
    }
}
