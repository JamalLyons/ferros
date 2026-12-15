//! The driver's half of the Source pane's disassembly: decoding the instructions around the
//! selected frame's pc ([`Cmd::Disassemble`]).
//!
//! The listing starts at the pc's function when the pc is at most [`MAX_LEAD`] bytes into
//! it (its symbol offset says so), so the instructions before the pc show too; otherwise,
//! or without a symbol, it starts at the pc. It is decoded in chunks of [`CHUNK`]
//! instructions until [`AFTER`] instructions past the pc are listed. A chunk the target
//! cannot read whole (the end of a mapped range) is tried again a few instructions at a
//! time; what was decoded before stays.
//!
//! [`Cmd::Disassemble`]: crate::tui::msg::Cmd::Disassemble

use ferros_controller::{Address, Controller, DebuggerError, DisassembledInstruction};

use super::super::msg::Update;

/// The furthest into its function the pc may be for the listing to start at the function.
pub const MAX_LEAD: u64 = 4096;

/// Instructions listed after the pc.
pub const AFTER: usize = 128;

/// Instructions decoded per request.
const CHUNK: usize = 64;

/// Instructions decoded per request after a chunk failed.
const SMALL_CHUNK: usize = 4;

/// The instructions around `pc`. `None` when the program is not stopped: the pane asks again
/// at the next stop.
pub fn read(controller: &Controller, pc: u64) -> Option<Update>
{
    let stop_generation = controller.status().ok()?.stop_generation;
    let instructions = match listing(controller, pc) {
        Ok(instructions) => Ok(instructions),
        Err(DebuggerError::NotStopped) => return None,
        Err(error) => Err(error.to_string()),
    };
    Some(Update::Disassembly {
        stop_generation,
        pc,
        instructions,
    })
}

/// Decode from the function's start (when near) to [`AFTER`] instructions past `pc`.
fn listing(controller: &Controller, pc: u64) -> Result<Vec<DisassembledInstruction>, DebuggerError>
{
    let first = controller.disassemble(Address::new(pc), 1)?;
    let start = first
        .first()
        .and_then(|instruction| instruction.symbol_offset)
        .filter(|&offset| offset > 0 && offset <= MAX_LEAD)
        .map_or(pc, |offset| pc - offset);
    let listed = decode_from(controller, start, pc)?;
    // A start that does not decode onto the pc (data in the code, a wrong symbol size) is
    // dropped: the listing starts at the pc instead.
    if listed.iter().any(|instruction| instruction.address.value() == pc) {
        Ok(listed)
    } else {
        decode_from(controller, pc, pc)
    }
}

/// Decode from `start` until [`AFTER`] instructions past `pc`, or until the target cannot be
/// read further.
fn decode_from(controller: &Controller, start: u64, pc: u64) -> Result<Vec<DisassembledInstruction>, DebuggerError>
{
    let mut listed: Vec<DisassembledInstruction> = Vec::new();
    let mut at = start;
    // Bounds the loop even if decoding stops advancing.
    let most = usize::try_from(MAX_LEAD).unwrap_or(usize::MAX) + AFTER;
    while listed.len() < most {
        let past = listed.iter().filter(|instruction| instruction.address.value() > pc).count();
        if past >= AFTER {
            break;
        }
        let chunk = match controller.disassemble(Address::new(at), CHUNK) {
            Ok(chunk) => chunk,
            Err(DebuggerError::NotStopped) => return Err(DebuggerError::NotStopped),
            Err(error) => match controller.disassemble(Address::new(at), SMALL_CHUNK) {
                Ok(chunk) => chunk,
                Err(_) if !listed.is_empty() => break,
                Err(_) => return Err(error),
            },
        };
        let Some(last) = chunk.last() else {
            break;
        };
        let next = last.address.value().saturating_add(last.bytes.len().max(1) as u64);
        if next <= at {
            break;
        }
        at = next;
        listed.extend(chunk);
    }
    Ok(listed)
}
