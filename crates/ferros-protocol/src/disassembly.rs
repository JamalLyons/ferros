//! The `disassembly` payload (`disassemble`), built from
//! `ferros_core::DisassembledInstruction`s.

use std::fmt::Write as _;

use serde::{Deserialize, Serialize};

use crate::frame::FrameLocation;
use crate::hex::HexAddress;

/// Instructions decoded from the target (`disassemble`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disassembly
{
    /// The selected frame's pc, which the text marks `=>`; `null` when no frame is
    /// selected.
    pub pc: Option<HexAddress>,
    /// The instructions in address order.
    pub instructions: Vec<Instruction>,
}

impl Disassembly
{
    /// `instructions` listed while the selected frame's pc is `pc`.
    #[must_use]
    pub fn new(pc: Option<ferros_core::Address>, instructions: &[ferros_core::DisassembledInstruction]) -> Self
    {
        Self {
            pc: pc.map(HexAddress::from),
            instructions: instructions.iter().map(Instruction::from).collect(),
        }
    }
}

/// One decoded instruction (`instructions[]` of `disassemble`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Instruction
{
    /// Where it is.
    pub address: HexAddress,
    /// Its encoding in memory order as a lowercase hex string, two digits a byte, with a
    /// software breakpoint's trap replaced by the original bytes.
    pub bytes: String,
    /// The mnemonic (`stp`, `b.ne`; `.inst` for an unallocated word).
    pub mnemonic: String,
    /// The operands, PC-relative targets as absolute addresses; empty when there are none.
    pub operands: String,
    /// Where a direct branch or call goes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_target: Option<HexAddress>,
    /// The function containing it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// Bytes from the start of `symbol`; absent when the name came from debug
    /// information rather than the symbol table.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol_offset: Option<u64>,
    /// Its source line, innermost inlined frame first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<FrameLocation>,
}

impl From<&ferros_core::DisassembledInstruction> for Instruction
{
    fn from(instruction: &ferros_core::DisassembledInstruction) -> Self
    {
        let mut bytes = String::with_capacity(instruction.bytes.len() * 2);
        for byte in &instruction.bytes {
            let _ = write!(bytes, "{byte:02x}");
        }
        Self {
            address: HexAddress::from(instruction.address),
            bytes,
            mnemonic: instruction.mnemonic.clone(),
            operands: instruction.operands.clone(),
            branch_target: instruction.branch_target.map(HexAddress::from),
            symbol: instruction.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()),
            symbol_offset: instruction.symbol_offset,
            location: instruction.location.as_ref().map(FrameLocation::from),
        }
    }
}
