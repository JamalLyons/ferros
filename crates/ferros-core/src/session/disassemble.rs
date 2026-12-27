//! `Session::disassemble`: a range of instructions with symbols and source lines.
//!
//! The bytes come from [`Session::read_memory`], so a software breakpoint's trap is
//! never decoded: its saved original bytes are. The session's
//! [`Arch`](crate::arch::Arch) decodes them (ADR 0003). Each instruction is named
//! `symbol + offset` from its image's symbol table, as lldb and `objdump` name it, or
//! from DWARF without an offset when the table has no symbol for it, and carries the
//! source line the line table gives its address.

use super::Session;
use crate::error::{DebuggerError, Result};
use crate::types::{Address, SourceLocation, SymbolName};

/// Most instructions one [`Session::disassemble`] call decodes.
pub const MAX_DISASSEMBLY: usize = 4096;

/// One instruction from [`Session::disassemble`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct DisassembledInstruction
{
    /// Where the instruction is.
    pub address: Address,
    /// Its encoding in memory order, with any software breakpoint's trap replaced by
    /// the original bytes.
    pub bytes: Vec<u8>,
    /// Mnemonic as an assembler writes it (`stp`, `b.ne`; `.inst` for a word the
    /// instruction set does not allocate).
    pub mnemonic: String,
    /// Operands as an assembler writes them, PC-relative targets as absolute addresses.
    /// Empty when there are none.
    pub operands: String,
    /// Where a direct branch or call goes, when the instruction names it.
    pub branch_target: Option<Address>,
    /// The function containing the instruction: its symbol-table name, or the DWARF
    /// name when the table has none or only that of a function merged with it.
    pub symbol: Option<SymbolName>,
    /// Bytes from the start of [`symbol`](Self::symbol) to the instruction. `None` when
    /// the symbol came from DWARF or there is none.
    pub symbol_offset: Option<u64>,
    /// The source line the line table gives the instruction, innermost inlined frame
    /// first. `None` without debug information.
    pub location: Option<SourceLocation>,
}

impl Session
{
    /// Decode `count` instructions starting at `address`.
    ///
    /// The bytes are read through [`read_memory`](Self::read_memory): enabled software
    /// breakpoints show the instruction they replaced, never the trap. A word the
    /// instruction set does not allocate is listed as `.inst` and decoding continues
    /// after it. Each instruction carries `symbol + offset` and its source line when the
    /// images say so; an image without debug information only loses the line.
    ///
    /// Like [`symbolicate`](Self::symbolicate), each call refreshes the image list once.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotAttached`] with no process, [`DebuggerError::NotStopped`]
    /// while running, [`DebuggerError::InvalidArgument`] for more than
    /// [`MAX_DISASSEMBLY`] instructions, the backend's error when the architecture has no
    /// decoder or the range cannot be read, and the image list's error.
    pub fn disassemble(&mut self, address: Address, count: usize) -> Result<Vec<DisassembledInstruction>>
    {
        self.require_stopped()?;
        if count > MAX_DISASSEMBLY {
            return Err(DebuggerError::InvalidArgument(format!(
                "disassemble at most {MAX_DISASSEMBLY} instructions, not {count}"
            )));
        }
        if count == 0 {
            return Ok(Vec::new());
        }
        let arch = self.backend.arch()?;
        let len = count.saturating_mul(arch.max_instruction_length());
        let bytes = self.read_memory(address, len)?;

        self.load_images()?;
        self.begin_symbol_request();
        let mut instructions = Vec::with_capacity(count);
        let mut offset = 0;
        while instructions.len() < count && offset < bytes.len() {
            let at = Address::new(address.value().wrapping_add(offset as u64));
            let decoded = arch.decode_instruction(at, &bytes[offset..])?;
            let end = (offset + decoded.length.max(1)).min(bytes.len());
            let (symbol, symbol_offset, location) = self.describe_instruction(at);
            instructions.push(DisassembledInstruction {
                address: at,
                bytes: bytes[offset..end].to_vec(),
                mnemonic: decoded.mnemonic,
                operands: decoded.operands,
                branch_target: decoded.branch_target,
                symbol,
                symbol_offset,
                location,
            });
            offset = end;
        }
        Ok(instructions)
    }

    /// The function containing `at` (`symbol + offset`) and its source line.
    fn describe_instruction(&mut self, at: Address) -> (Option<SymbolName>, Option<u64>, Option<SourceLocation>)
    {
        if let Err(error) = self.load_symbols_for_address(at) {
            tracing::debug!("disassembly continues without source lines at {at}: {error}");
        }
        let frames = self.symbols.symbolicate(at).map(|found| found.frames).unwrap_or_default();
        let location = frames.first().and_then(|frame| frame.location.clone());
        let function = frames.last().map(|frame| &frame.symbol);
        let (symbol, symbol_offset) = match self.symbol_table_function(at) {
            Some((name, start)) => {
                // Without a linkage name in debug info, the name it gives is as long as the
                // symbols can prove (see `symbols::full_names`), and backtraces show it. The
                // table may have one of several merged functions instead.
                let proven = function.filter(|function| function.demangled().is_none() && name.demangled().is_some());
                let name = proven.cloned().unwrap_or(name);
                (Some(name), at.value().checked_sub(start.value()))
            }
            None => (function.cloned(), None),
        };
        (symbol, symbol_offset, location)
    }
}
