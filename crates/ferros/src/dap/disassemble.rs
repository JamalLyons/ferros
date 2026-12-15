//! `disassemble`: instructions around an address, including those before it.
//!
//! The first row's address is `memoryReference + offset + instructionOffset * width`,
//! where `width` is the instruction set's fixed instruction length (4 bytes on arm64), and
//! each later row is one `width` further on. Going back N instructions is subtracting
//! `width * N`, so the rows before the pc are found without decoding backward. An
//! instruction set without a fixed length is refused.
//!
//! The response always has `instructionCount` rows, as DAP requires. A row whose memory
//! cannot be read (below a mapping, past its end, or outside the address space) is an
//! `invalid` placeholder: its address, `??` as the instruction, and
//! `presentationHint: "invalid"`. The rows are decoded with the controller's `Disassemble`
//! request, [`MAX_DISASSEMBLY`] at a time; a range the target cannot read is split in
//! halves until each unreadable instruction is alone, so the readable rows on either side
//! of a mapping edge are still decoded. Only a backend error (an unreadable range) makes a
//! placeholder; any other error (not stopped, no process) fails the request.
//!
//! Each decoded row carries `instructionBytes` (lowercase hex in memory order, trap bytes
//! hidden), `symbol` (the function's display name) and, with debug information, the
//! source `location`, `line` and `column`. Addresses use the adapter's one format (see
//! [`super::inspect`]'s Addresses section).

use std::collections::HashMap;

use ferros_controller::{Controller, MAX_DISASSEMBLY};
use ferros_core::types::Architecture;
use ferros_core::{Address, DebuggerError};
use ferros_protocol::dap::{
    DisassembleArguments, DisassembleResponseBody, DisassembledInstruction, DisassembledInstructionPresentationHint,
    Request, Source,
};

use super::inspect::address;
use super::lifecycle::arguments;
use super::{Handler, Reply, Server, to_value};

/// Most rows one `disassemble` returns. A client's disassembly view asks for a screenful
/// at a time, far fewer.
pub(super) const MAX_ROWS: usize = 4 * MAX_DISASSEMBLY;

/// The handler of `command`, if it is `disassemble`.
pub(super) fn handler(command: &str) -> Option<Handler>
{
    (command == "disassemble").then_some(disassemble as Handler)
}

fn disassemble(server: &mut Server, request: &Request) -> Reply
{
    let arguments: DisassembleArguments = arguments(request)?;
    let base = parse_reference(&arguments.memory_reference)?;
    let count = usize::try_from(arguments.instruction_count)
        .map_err(|_| format!("instructionCount must not be negative, not {}", arguments.instruction_count))?;
    if count > MAX_ROWS {
        return Err(format!("disassemble at most {MAX_ROWS} instructions, not {count}"));
    }
    if count == 0 {
        return Ok(Some(to_value(DisassembleResponseBody {
            instructions: Vec::new(),
        })));
    }
    let controller = server.controller()?;
    let width = instruction_width(controller.registers().map_err(|error| error.to_string())?.architecture())?;
    let first = i128::from(base)
        + i128::from(arguments.offset.unwrap_or(0))
        + i128::from(arguments.instruction_offset.unwrap_or(0)) * i128::from(width);
    let rows: Vec<i128> = (0..count)
        .map(|row| first + i128::try_from(row).unwrap_or(i128::MAX) * i128::from(width))
        .collect();
    let mut decoded = HashMap::new();
    for run in runs(&rows, width) {
        decode(controller, run.0, run.1, width, &mut decoded)?;
    }
    let instructions = rows
        .iter()
        .map(|&row| match u64::try_from(row).ok().and_then(|at| decoded.remove(&at)) {
            Some(instruction) => instruction,
            None => invalid(row),
        })
        .collect();
    Ok(Some(to_value(DisassembleResponseBody { instructions })))
}

/// The address a `memoryReference` names: `0x`-prefixed hex or decimal.
fn parse_reference(reference: &str) -> Result<u64, String>
{
    let text = reference.trim();
    let parsed = match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16),
        None => text.parse(),
    };
    parsed.map_err(|_| format!("invalid memoryReference '{reference}'"))
}

/// The fixed instruction length of `architecture`, in bytes.
fn instruction_width(architecture: Architecture) -> Result<u64, String>
{
    match architecture {
        Architecture::Arm64 => Ok(4),
        other => Err(format!("disassemble needs a fixed instruction length; {other:?} has none")),
    }
}

/// The rows wholly inside the address space, as runs `(first address, rows)` of
/// consecutive rows.
fn runs(rows: &[i128], width: u64) -> Vec<(u64, usize)>
{
    let mut runs: Vec<(u64, usize)> = Vec::new();
    for &row in rows {
        let Some(at) = u64::try_from(row).ok().filter(|at| at.checked_add(width - 1).is_some()) else {
            continue;
        };
        match runs.last_mut() {
            Some((start, len)) if start.checked_add(*len as u64 * width) == Some(at) => *len += 1,
            _ => runs.push((at, 1)),
        }
    }
    runs
}

/// Decode `count` instructions from `at` into `decoded`, by address. A range the target
/// cannot read is split in halves; an unreadable single instruction is left out.
fn decode(
    controller: &Controller,
    at: u64,
    count: usize,
    width: u64,
    decoded: &mut HashMap<u64, DisassembledInstruction>,
) -> Result<(), String>
{
    if count > MAX_DISASSEMBLY {
        let head = MAX_DISASSEMBLY;
        decode(controller, at, head, width, decoded)?;
        return decode(controller, at + head as u64 * width, count - head, width, decoded);
    }
    match controller.disassemble(Address::new(at), count) {
        Ok(instructions) => {
            for instruction in instructions {
                decoded.insert(instruction.address.value(), row(instruction));
            }
            Ok(())
        }
        Err(DebuggerError::Backend(_)) if count == 1 => Ok(()),
        Err(DebuggerError::Backend(_)) => {
            let head = count / 2;
            decode(controller, at, head, width, decoded)?;
            decode(controller, at + head as u64 * width, count - head, width, decoded)
        }
        Err(error) => Err(error.to_string()),
    }
}

/// A decoded instruction as a DAP row.
fn row(instruction: ferros_controller::DisassembledInstruction) -> DisassembledInstruction
{
    let text = if instruction.operands.is_empty() {
        instruction.mnemonic
    } else {
        format!("{} {}", instruction.mnemonic, instruction.operands)
    };
    let bytes = instruction
        .bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ");
    let location = instruction.location.as_ref();
    DisassembledInstruction {
        address: address(instruction.address.value()),
        instruction_bytes: Some(bytes),
        instruction: text,
        symbol: instruction.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()),
        location: location.map(|location| Source::from_path(location.file.clone())),
        line: location.and_then(|location| location.line).map(i64::from),
        column: location
            .and_then(|location| location.column)
            .filter(|&column| column > 0)
            .map(i64::from),
        presentation_hint: None,
    }
}

/// The placeholder row for an address whose memory could not be read. An address outside
/// the address space is shown wrapped to 64 bits.
fn invalid(row: i128) -> DisassembledInstruction
{
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "wraps on purpose")]
    let at = row as u64;
    DisassembledInstruction {
        address: address(at),
        instruction_bytes: None,
        instruction: "??".to_owned(),
        symbol: None,
        location: None,
        line: None,
        column: None,
        presentation_hint: Some(DisassembledInstructionPresentationHint::Invalid),
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn references_are_hex_or_decimal()
    {
        assert_eq!(parse_reference("0x0000000000010000"), Ok(0x1_0000));
        assert_eq!(parse_reference("65536"), Ok(0x1_0000));
        assert!(parse_reference("pc").is_err());
    }

    #[test]
    fn runs_skip_rows_outside_the_address_space()
    {
        let rows: Vec<i128> = vec![-8, -4, 0, 4, 8];
        assert_eq!(runs(&rows, 4), vec![(0, 3)]);
        let top = i128::from(u64::MAX) - 7;
        assert_eq!(runs(&[top, top + 4, top + 8], 4), vec![(u64::MAX - 7, 2)]);
    }
}
