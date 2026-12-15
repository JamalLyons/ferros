//! Disassembly: `disassemble`.

use ferros_core::{Address, MAX_DISASSEMBLY};
use ferros_protocol::params::DisassembleParams;
use ferros_protocol::{Disassembly, ErrorCode, ResponseData};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, parse_address, parse_number};
use crate::repl::Ctx;

/// Instructions listed when no count is given.
pub const DEFAULT_INSTRUCTIONS: u64 = 16;

/// Functions fetched when looking a name up; more matches than this are ambiguous.
const FUNCTION_MATCHES: usize = 64;

/// Usage line for a malformed `disassemble`.
const USAGE: &str = "usage: disassemble [address | function | pc] [count]";

/// `disassemble [address | function] [count]`: instructions with `=>` at the pc.
pub struct Disassemble;

impl ReplCommand for Disassemble
{
    fn names(&self) -> &'static [&'static str]
    {
        &["disassemble", "dis"]
    }

    fn summary(&self) -> &'static str
    {
        "list instructions: disassemble [address | function] [count]"
    }

    fn help(&self) -> &'static str
    {
        "disassemble [address | function | pc] [count] (alias: dis)\n\nDecode count instructions (default 16, at most 4096) \
         starting at address, at the entry of function (a name or path as 'break' takes it), or at the selected frame's pc \
         when neither is given ('pc' names it explicitly, to pass a count). Each line is '<marker> <address> \
         <symbol+offset>: <mnemonic> <operands>'; the marker is '=>' at the selected frame's pc and blank elsewhere. A \
         'file:line' line precedes each run of instructions from one source line. Breakpoint traps are hidden: the original \
         instruction is shown."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let mut words = args.split_whitespace();
        let start = match words.next() {
            None | Some("pc" | "$pc") => Start::Pc,
            Some(word) if looks_like_address(word) => Start::Address(parse_address(word)?),
            Some(word) => Start::Function(word.to_owned()),
        };
        let count = words.next().map(parse_number).transpose()?;
        if words.next().is_some() {
            return Err(CommandError::invalid(USAGE));
        }
        disassemble(ctx, start, count)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        let params: DisassembleParams = decode("disassemble", args)?;
        let start = match (params.address, params.function) {
            (Some(_), Some(_)) => {
                return Err(CommandError::invalid("disassemble: give 'address' or 'function', not both"));
            }
            (Some(address), None) => Start::Address(Address::from(address)),
            (None, Some(function)) => Start::Function(function),
            (None, None) => Start::Pc,
        };
        disassemble(ctx, start, params.count)
    }
}

/// Where a listing starts.
enum Start
{
    /// The selected frame's pc.
    Pc,
    /// An address.
    Address(Address),
    /// A function's entry.
    Function(String),
}

/// Whether `word` is written as an address (`*0x...`, `0x...` or decimal) rather than a
/// function name.
fn looks_like_address(word: &str) -> bool
{
    word.starts_with('*') || word.starts_with(|c: char| c.is_ascii_digit())
}

/// `count` instructions (default [`DEFAULT_INSTRUCTIONS`]) from `start`.
fn disassemble(ctx: &mut Ctx<'_>, start: Start, count: Option<u64>) -> CommandResult
{
    let count = count.unwrap_or(DEFAULT_INSTRUCTIONS);
    let count = usize::try_from(count)
        .ok()
        .filter(|count| (1..=MAX_DISASSEMBLY).contains(count))
        .ok_or_else(|| CommandError::invalid(format!("the count must be between 1 and {MAX_DISASSEMBLY}")))?;
    let (address, pc) = match start {
        Start::Pc => {
            let pc = ctx.controller().selected_frame()?.pc;
            (pc, Some(pc))
        }
        // A listing elsewhere still marks the pc when it passes it.
        Start::Address(address) => (address, selected_pc(ctx)),
        Start::Function(name) => (function_entry(ctx, &name)?, selected_pc(ctx)),
    };
    let instructions = ctx.controller().disassemble(address, count)?;
    Ok(ResponseData::Disassembly(Disassembly::new(pc, &instructions)))
}

/// The selected frame's pc, when a frame is selected.
fn selected_pc(ctx: &mut Ctx<'_>) -> Option<Address>
{
    ctx.controller().selected_frame().ok().map(|frame| frame.pc)
}

/// The entry of the one function named `name`: an exact name or path, or else the one
/// path ending in `::name`.
fn function_entry(ctx: &mut Ctx<'_>, name: &str) -> Result<Address, CommandError>
{
    let (_, functions) = ctx.controller().functions(Some(name.to_owned()), 0, FUNCTION_MATCHES)?;
    let exact: Vec<_> = functions
        .iter()
        .filter(|function| function.path == name || function.name == name)
        .collect();
    let suffix = format!("::{name}");
    let matches = if exact.is_empty() {
        functions.iter().filter(|function| function.path.ends_with(&suffix)).collect()
    } else {
        exact
    };
    let mut entries: Vec<Address> = matches.iter().map(|function| function.entry).collect();
    entries.sort_unstable_by_key(|entry| entry.value());
    entries.dedup();
    match entries.as_slice() {
        [entry] => Ok(*entry),
        [] => Err(CommandError::new(
            ErrorCode::NotFound,
            format!("no function named '{name}' with debug info; give an address instead"),
        )),
        _ => {
            let names: Vec<&str> = matches.iter().take(8).map(|function| function.name.as_str()).collect();
            Err(CommandError::invalid(format!(
                "'{name}' names {} functions: {}",
                entries.len(),
                names.join(", ")
            )))
        }
    }
}
