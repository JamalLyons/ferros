//! State inspection: `registers`, `memory`.

use ferros_core::Address;
use ferros_protocol::ResponseData;
use ferros_protocol::params::MemoryParams;
use ferros_protocol::payloads::{Memory as MemoryData, RegisterSet};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, no_args, parse_address, parse_number};
use crate::repl::Ctx;
use crate::repl::output::DEFAULT_MEMORY_LEN;

/// Largest `memory` read, so a typo cannot ask for gigabytes.
const MAX_MEMORY_LEN: u64 = 1 << 20;

/// `registers`: the selected thread's registers.
pub struct Registers;

impl ReplCommand for Registers
{
    fn names(&self) -> &'static [&'static str]
    {
        &["registers", "regs"]
    }

    fn summary(&self) -> &'static str
    {
        "show the selected thread's registers"
    }

    fn help(&self) -> &'static str
    {
        "registers (alias: regs)\n\nPrint pc, sp, fp, lr, cpsr and x0..x28 of the selected thread, one per \
         line as '<name> <value>'."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("registers", args)?;
        let registers = ctx.controller().registers()?;
        // The registers read are the selected thread's, so one is selected.
        let thread = ctx.status()?.selected_thread.map_or(0, ferros_core::ThreadId::raw);
        Ok(ResponseData::Registers(RegisterSet::new(
            ferros_core::ThreadId::new(thread),
            &registers,
        )))
    }
}

/// `memory <address> [len]`: a hexdump.
pub struct Memory;

impl ReplCommand for Memory
{
    fn names(&self) -> &'static [&'static str]
    {
        &["memory", "x"]
    }

    fn summary(&self) -> &'static str
    {
        "hexdump memory: memory <address> [len]"
    }

    fn help(&self) -> &'static str
    {
        "memory <address> [len] (alias: x)\n\nRead len bytes (default 64) at address and print them 16 per row \
         with their ASCII text. Numbers are 0x-prefixed hex or decimal; the address may start with '*'. \
         Breakpoint traps are hidden: the original bytes are shown."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let mut words = args.split_whitespace();
        let address = parse_address(words.next().ok_or_else(|| CommandError::invalid("usage: memory <address> [len]"))?)?;
        let len = match words.next() {
            Some(text) => parse_number(text)?,
            None => DEFAULT_MEMORY_LEN as u64,
        };
        if words.next().is_some() {
            return Err(CommandError::invalid("usage: memory <address> [len]"));
        }
        read_memory(ctx, address, len)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        let params: MemoryParams = decode("memory", args)?;
        read_memory(
            ctx,
            Address::from(params.address),
            params.length.unwrap_or(DEFAULT_MEMORY_LEN as u64),
        )
    }
}

/// Read `len` bytes at `address`.
fn read_memory(ctx: &mut Ctx<'_>, address: Address, len: u64) -> CommandResult
{
    if len == 0 || len > MAX_MEMORY_LEN {
        return Err(CommandError::invalid(format!("length must be between 1 and {MAX_MEMORY_LEN}")));
    }
    let len = usize::try_from(len).map_err(|_| CommandError::invalid("length too large"))?;
    let bytes = ctx.controller().read_memory(address, len)?;
    Ok(ResponseData::Memory(MemoryData::new(address, &bytes)))
}
