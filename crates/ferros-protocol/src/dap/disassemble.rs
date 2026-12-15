//! Disassembly types: the arguments and response body of `disassemble`.
//!
//! A `memoryReference` is an address the adapter handed out, such as a stack frame's
//! `instructionPointerReference`. The instructions asked for start `offset` bytes and then
//! `instructionOffset` instructions (often negative) from it.

use serde::{Deserialize, Serialize};

use super::breakpoints::Source;

/// `disassemble` arguments: where to start and how many instructions to return.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisassembleArguments
{
    /// The base address, `0x`-prefixed hex (or decimal).
    pub memory_reference: String,
    /// Bytes added to the base address; `0` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<i64>,
    /// Instructions added after `offset` (negative goes back); `0` when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_offset: Option<i64>,
    /// How many instructions the response holds, padded with `invalid` rows where
    /// memory cannot be read.
    pub instruction_count: i64,
    /// Whether to add symbols (`symbol`); the adapter always adds them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolve_symbols: Option<bool>,
}

/// How a client should show a disassembled instruction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum DisassembledInstructionPresentationHint
{
    /// A decoded instruction.
    Normal,
    /// A placeholder for an address whose memory could not be read.
    Invalid,
}

/// One row of a `disassemble` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DisassembledInstruction
{
    /// The instruction's address, `0x` and 16 lowercase hex digits.
    pub address: String,
    /// Its bytes in memory order, lowercase hex separated by spaces.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instruction_bytes: Option<String>,
    /// Mnemonic and operands as an assembler writes them; `??` for an `invalid` row.
    pub instruction: String,
    /// The function containing the instruction, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub symbol: Option<String>,
    /// The source file the line table gives the instruction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location: Option<Source>,
    /// Its 1-based line in [`location`](Self::location).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<i64>,
    /// Its 1-based column, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub column: Option<i64>,
    /// `invalid` for a placeholder row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presentation_hint: Option<DisassembledInstructionPresentationHint>,
}

/// Body of the `disassemble` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisassembleResponseBody
{
    /// Exactly `instructionCount` rows, in address order.
    pub instructions: Vec<DisassembledInstruction>,
}
