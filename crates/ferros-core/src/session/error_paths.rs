//! What a thread can do after an error, read from the code (see `error_returns` and
//! `error_chains`).
//!
//! Two questions need the code: whether a second place is part of the same `?`, and whether the
//! `Err` a call returns is the one that the function with the call passes on. Both are answered
//! only when there is no other way for the thread to go.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use super::Session;
use super::error_chains::Place;
use crate::symbols::functions::normalize;
use crate::types::origin::is_std_symbol;
use crate::types::{Address, StackFrame, SymbolName};

/// Most instructions looked at for one question.
const MAX_INSTRUCTIONS: usize = 512;

/// Bytes of code read at a time.
const CHUNK: usize = 64;

/// The type with the methods in [`PASSES_ON`], and the method with which `?` looks at it.
const RESULT: [&str; 3] = ["core", "result", "Result"];
const BRANCH: &str = "branch";

/// Methods of a `Result` that return an `Err` for an `Err`, with the same error or one made
/// from it. Not `or`, `or_else` or `map_or_else`, which can put another in its place, and
/// not `ok` or `err`, after which there is no `Result`. The last four are those of `anyhow`
/// and `eyre`.
const PASSES_ON: &[&str] = &[
    "map",
    "map_err",
    "inspect",
    "inspect_err",
    "and_then",
    "context",
    "with_context",
    "wrap_err",
    "wrap_err_with",
];

/// Where the `Err` that a call returns has to end up.
#[derive(Clone, Copy)]
pub(super) enum Goal<'a>
{
    /// At the `?` of this place, in the same function.
    Question(&'a Place),
    /// With the caller of the function.
    Caller,
}

/// Code read from the program, without the session's traps.
#[derive(Default)]
struct Code
{
    chunks: HashMap<u64, Vec<u8>>,
}

impl Code
{
    fn instruction(&mut self, session: &mut Session, address: Address, length: usize) -> Option<Vec<u8>>
    {
        let base = address.value() / CHUNK as u64 * CHUNK as u64;
        let offset = usize::try_from(address.value() - base).ok()?;
        if offset + length > CHUNK {
            return session.read_memory(address, length).ok();
        }
        let chunk = match self.chunks.entry(base) {
            Entry::Occupied(known) => known.into_mut(),
            Entry::Vacant(new) => new.insert(session.read_memory(Address::new(base), CHUNK).ok()?),
        };
        chunk.get(offset..offset + length).map(<[u8]>::to_vec)
    }
}

impl Session
{
    /// Whether a thread at `from` is sure to come to `to`, if everything it calls on the way
    /// returns. It is not sure to after a choice.
    pub(super) fn surely_reaches(&mut self, from: Address, to: Address) -> bool
    {
        let Ok(arch) = self.arch() else { return false };
        let length = arch.trap_instruction().len();
        let (mut code, mut at) = (Code::default(), from);
        for _ in 0..MAX_INSTRUCTIONS {
            if at == to {
                return true;
            }
            let instruction = code.instruction(self, at, length);
            let next = instruction.and_then(|instruction| arch.successors(at, &instruction));
            match next.as_deref() {
                Some(&[next]) => at = next,
                _ => return false,
            }
        }
        false
    }

    /// Whether the `Err` that the call at `call` returns is sure to end up at `goal`, as it is or
    /// changed by a method in [`PASSES_ON`]. `polls` says that the call is the one an `.await`
    /// makes.
    ///
    /// Nothing else may be called on the way, and there may be no choice, such as that of a
    /// `match` that puts another error in the place of this one. An `.await` makes one itself,
    /// first and at its own position: the future is done or not. If it is not, the function
    /// returns, and polls again later.
    ///
    /// Only code that is not optimized is that plain: the compiler calls `branch` for a `?`, and
    /// gives that call the position of the `?`.
    pub(super) fn keeps_error(&mut self, call: &Place, polls: bool, goal: Goal<'_>) -> bool
    {
        let Ok(arch) = self.arch() else { return false };
        let length = arch.trap_instruction().len();
        let mut code = Code::default();
        let mut seen = HashSet::from([call.pc]);
        let mut next = vec![(call.pc + length as u64, false)];
        let mut arrives = false;
        while let Some((at, done)) = next.pop() {
            if !seen.insert(at) {
                continue;
            }
            let Some(instruction) = code.instruction(self, at, length).filter(|_| seen.len() < MAX_INSTRUCTIONS) else {
                return false;
            };
            match (self.called(at, &instruction), goal) {
                (Called::Method(name), Goal::Question(question)) if name == BRANCH => {
                    if question.at.is_none() || self.position_of(at) != question.at {
                        return false;
                    }
                    arrives = true;
                    continue;
                }
                (Called::Method(name), _) if PASSES_ON.contains(&name.as_str()) => {}
                // A future that is done, or what else the function has.
                (Called::Other(Some(name)), goal) if is_drop_glue(&name) && (polls || matches!(goal, Goal::Caller)) => {}
                (Called::Nothing, _) => {}
                _ => return false,
            }
            match arch.successors(at, &instruction).as_deref() {
                Some(&[only]) => next.push((only, done)),
                Some([]) => match goal {
                    Goal::Caller => arrives = true,
                    Goal::Question(_) if done => {}
                    Goal::Question(_) => return false,
                },
                Some(ways) if polls && !done && call.at.is_some() && self.position_of(at) == call.at => {
                    next.extend(ways.iter().map(|&way| (way, true)));
                }
                _ => return false,
            }
        }
        arrives
    }

    /// The file, line and column of the instruction at `address`, when all are known.
    fn position_of(&self, address: Address) -> Option<(String, u32, u32)>
    {
        let frames = self.symbols.symbolicate(address)?.frames;
        let location = frames.into_iter().next()?.location?;
        let column = location.column.filter(|column| *column != 0)?;
        Some((location.file, location.line?, column))
    }

    /// What `instruction` at `at` calls.
    fn called(&self, at: Address, instruction: &[u8]) -> Called
    {
        let Ok(arch) = self.arch() else {
            return Called::Other(None);
        };
        if arch.call_return_address(at, instruction).is_none() {
            return Called::Nothing;
        }
        let target = arch
            .decode_instruction(at, instruction)
            .ok()
            .and_then(|decoded| decoded.branch_target);
        // The last frame is the called function, and not one inlined at its start.
        let called = target.and_then(|target| self.symbols.symbolicate(target)?.frames.pop());
        let Some(name) = called.map(|frame| frame.symbol) else {
            return Called::Other(None);
        };
        let path = normalize(name.display_name()).unwrap_or_default();
        match path.split_last() {
            Some((method, owner)) if owner == RESULT => Called::Method(method.clone()),
            _ => Called::Other(Some(name)),
        }
    }
}

/// What an instruction calls.
enum Called
{
    /// It is no call.
    Nothing,
    /// A method of `core::result::Result`, also one of a trait.
    Method(String),
    /// Another function, if its name is known.
    Other(Option<SymbolName>),
}

fn last_segment(name: &SymbolName) -> Option<String>
{
    normalize(name.display_name())?.pop()
}

fn is_drop_glue(name: &SymbolName) -> bool
{
    is_std_symbol(name.display_name())
        && last_segment(name).is_some_and(|last| last == "drop_glue" || last == "drop_in_place")
}

/// Whether a call of `name` can be the one an `.await` makes: that of the body of an `async fn`
/// or block, which has the name of a closure (`{closure#0}`, or `{{closure}}` in the older name
/// mangling), or of a `Future::poll`.
pub(super) fn can_be_polled(name: &SymbolName) -> bool
{
    last_segment(name).is_some_and(|last| last == "poll" || last.trim_start_matches('{').starts_with("closure"))
}

/// Whether `frame` is of `Result::from_residual`. The name has no path when the debug
/// information gives it none.
pub(super) fn is_from_residual(frame: &StackFrame) -> bool
{
    let name = frame.symbol.as_ref().and_then(last_segment);
    name.is_some_and(|last| last == "from_residual")
}
