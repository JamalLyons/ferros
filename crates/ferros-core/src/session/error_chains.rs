//! What `catch err` records: errors on their way up, each as one chain (see `error_returns`).
//!
//! [`ErrorCatchMode::Record`] notes each hit and runs on. An error that passes through several
//! functions makes one [`ErrorChain`]. A hit goes on with the thread's last one only if that
//! came from inside the very call whose result this `?` handles, which takes three things:
//!
//! - The `?` is in a caller of the function of the last hit: the frames have the same
//!   [`FrameKey`].
//! - Every frame outside it is the same, at the same instruction. A [`FrameKey`] alone is not
//!   enough: the next call of a function can have the stack address of the last.
//! - That caller was then in a call of the expression the `?` is on. The compiler gives `?` the
//!   position its whole expression starts at. A call that starts there too (`low()?`,
//!   `low().map_err(..)?`) is the one. Another call is in the expression if it is not before
//!   that position in the source and not after the `?` in the code, as the one in
//!   `low().await?`. Without a column this is not known, and a new chain starts. Code of `std`
//!   that passes errors on for its caller, as `collect` does, has no such expression.
//!
//! The error has to be the same one as well: it needs the type the last `?` made of it, and
//! when that did not convert it, it has to read the same. Without this, an error that `or_else`
//! handled could be taken for the one of the next time round a loop. An expression that changes
//! the error on the way (`map_err`, or `context` as `anyhow` has it) is known by the calls in
//! it, and is let off if no function of the program is between the two and nothing it calls
//! can replace the error.
//!
//! An error passed on inside `std` has no value to compare, as `std` comes without variable
//! information. Its type is enough, and the chain shows the program's call of `std` only once.
//!
//! When the error cannot be read, in an optimized build or one without variable information, a
//! new chain starts. An error that went up through several functions is then several chains,
//! one after the other, and never one chain of two errors.
//!
//! What is left is an error that was handled, and another of the same type from the same
//! expression: one that reads the same, or after a conversion with `From`, whose result is not
//! seen.

use std::collections::HashMap;

#[cfg(doc)]
use super::ErrorCatchMode;
use super::error_returns::is_made_by_question_mark;
use super::{FrameKey, FrameScopeId, Session, SourcePosition};
use crate::symbols::functions::normalize;
use crate::types::origin::{is_std_symbol, normalize_path};
use crate::types::{Address, FrameKind, FrameOrigin, SymbolName, ThreadId};
use crate::values::format::{FormatOptions, FormattedValue};

/// Most errors recorded in one run of a program.
pub const MAX_ERROR_HITS: usize = 256;

/// Most frames an [`ErrorChain`] keeps: the last ones.
pub const MAX_ERROR_CHAIN_FRAMES: usize = 8;

/// Most variables kept of the frame a chain starts in.
pub const MAX_ERROR_LOCALS: usize = 32;

/// Most hits without a frame of the program's own in one recorded run. They are not recorded,
/// but each one stops the program for a moment.
const MAX_FOREIGN_HITS: usize = 1024;

/// What turns one error into another, and never an `Ok` into an error.
const MAPPERS: &[&str] = &["map_err", "context", "with_context", "wrap_err", "wrap_err_with"];

/// What can put another error in the place of one.
const RECOVERERS: &[&str] = &["or", "or_else"];

/// Most code looked through for one of [`MAPPERS`].
const MAX_EXPRESSION_CODE: usize = 1024;

/// How much of a recorded variable is shown.
const LOCAL_OPTIONS: FormatOptions = FormatOptions {
    max_depth: 4,
    max_elements: 8,
};

/// One error on its way up through the functions that passed it on with `?`.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErrorChain
{
    /// The thread it happened on.
    pub thread: ThreadId,
    /// Where it was passed on, from the first `?` outwards: the last
    /// [`MAX_ERROR_CHAIN_FRAMES`] of them, and at least one.
    pub frames: Vec<ErrorChainFrame>,
    /// How many frames came before the first one in `frames`.
    pub omitted: usize,
    /// The variables of the function the chain started in, at its `?`: at most
    /// [`MAX_ERROR_LOCALS`]. That function is `frames[0]`, unless `omitted` is not zero.
    pub locals: Vec<ErrorLocal>,
}

/// A function of the program that passed an error on.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErrorChainFrame
{
    /// The function and the line of its `?`, or of its call that failed inside a library. The
    /// function with the `?` itself when a frame of the program's may be missing.
    pub position: SourcePosition,
    /// The error as it came to this `?`, before a conversion with `From`.
    pub error: FormattedValue,
    /// Which call of the function it was, if that is known.
    pub key: Option<FrameKey>,
}

/// A variable of the function an [`ErrorChain`] started in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErrorLocal
{
    /// Its name.
    pub name: String,
    /// Its value and type.
    pub value: FormattedValue,
}

/// A frame at a hit, for the next one to be compared with.
#[derive(Debug, Clone)]
pub(super) struct Place
{
    pub(super) cfa: Option<Address>,
    /// The instruction its code is looked up at: for a caller, its call.
    pub(super) pc: Address,
    pub(super) kind: FrameKind,
    pub(super) symbol: Option<SymbolName>,
    /// File, line and column, when all are known.
    pub(super) at: Option<(String, u32, u32)>,
    pub(super) origin: FrameOrigin,
}

impl Place
{
    fn position(&self) -> SourcePosition
    {
        SourcePosition {
            function: self.symbol.as_ref().map(|symbol| symbol.display_name().to_owned()),
            file: self.at.as_ref().map(|(file, ..)| normalize_path(file)),
            line: self.at.as_ref().map(|(_, line, _)| *line),
        }
    }
}

/// A thread at a `?` that passes an error up.
pub(super) struct Hit
{
    pub(super) error: FormattedValue,
    /// Types of the error before and after the conversion, when the function's name says so.
    pub(super) types: Option<(String, String)>,
    /// The function with the `?` and its callers.
    pub(super) stack: Vec<Place>,
    pub(super) user: UserFrame,
}

/// The innermost frame of the program's own code.
pub(super) enum UserFrame
{
    At(usize, SourcePosition),
    /// There is none.
    None,
    /// A frame may be missing from the stack.
    Unknown,
}

/// What the next hit of a thread is compared with.
struct LastHit
{
    /// Index into [`ErrorRecord::chains`].
    chain: usize,
    hit: Hit,
}

/// What was recorded in one run.
#[derive(Default)]
pub(super) struct ErrorRecord
{
    /// In the order they started, over all threads.
    chains: Vec<ErrorChain>,
    last: HashMap<ThreadId, LastHit>,
    pub(super) recorded: usize,
    foreign: usize,
    /// There was more to record.
    pub(super) truncated: bool,
}

impl ErrorRecord
{
    /// Only these threads can go on with what they passed up last.
    pub(super) fn retain_threads(&mut self, threads: &[ThreadId])
    {
        self.last.retain(|thread, _| threads.contains(thread));
    }
}

impl Session
{
    /// The errors recorded in this run, or in the last one if it has ended, in the order they
    /// were first passed up ([`ErrorCatchMode::Record`]).
    #[must_use]
    pub fn error_chains(&self) -> &[ErrorChain]
    {
        &self.error_returns.record.chains
    }

    pub(super) fn record_error(&mut self, thread: ThreadId, hit: Hit)
    {
        let state = &mut self.error_returns.record;
        if matches!(hit.user, UserFrame::None) {
            state.foreign += 1;
            state.truncated |= state.foreign > MAX_FOREIGN_HITS;
            return;
        }
        if state.recorded == MAX_ERROR_HITS {
            state.truncated = true;
            return;
        }
        state.recorded += 1;
        let last = state.last.remove(&thread);
        let chain = last.filter(|last| self.goes_on(&last.hit, &hit)).map(|last| last.chain);
        let (position, key, locals) = match &hit.user {
            UserFrame::At(index, position) => {
                let key = self.frame_key_for(thread, *index).ok().flatten();
                let locals = if chain.is_none() {
                    self.error_locals(thread, *index)
                } else {
                    Vec::new()
                };
                (position.clone(), key, locals)
            }
            _ => {
                let position = hit.stack.first().map(Place::position);
                (position.unwrap_or_default(), None, Vec::new())
            }
        };
        let frame = ErrorChainFrame {
            position,
            error: hit.error.clone(),
            key,
        };
        let chains = &mut self.error_returns.record.chains;
        let chain = match chain {
            Some(index) => {
                let chain = &mut chains[index];
                // A `?` inside a library and the one on its result are one place of the program.
                if frame.key.is_some() && chain.frames.last().is_some_and(|last| last.key == frame.key) {
                    chain.frames.pop();
                }
                chain.frames.push(frame);
                if chain.frames.len() > MAX_ERROR_CHAIN_FRAMES {
                    chain.frames.remove(0);
                    chain.omitted += 1;
                }
                index
            }
            None => {
                chains.push(ErrorChain {
                    thread,
                    frames: vec![frame],
                    omitted: 0,
                    locals,
                });
                chains.len() - 1
            }
        };
        self.error_returns.record.last.insert(thread, LastHit { chain, hit });
    }

    /// Whether `next` passes on what `last` passed up (see the module documentation).
    fn goes_on(&mut self, last: &Hit, next: &Hit) -> bool
    {
        let Some((question, outside)) = next.stack.split_first() else {
            return false;
        };
        let scope = self.place_scope(question);
        let is_caller = |place: &&Place| {
            question.cfa.is_some() && place.cfa == question.cfa && scope.is_some() && self.place_scope(place) == scope
        };
        let Some(caller) = last.stack.iter().skip(1).position(|place| is_caller(&place)) else {
            return false;
        };
        let (between, rest) = last.stack[1..].split_at(caller);
        let same = |(a, b): (&Place, &Place)| a.cfa == b.cfa && a.pc == b.pc;
        if !rest[1..].iter().zip(outside).all(same) {
            return false;
        }
        let call = &rest[0];
        let starts_it = question.at.is_some() && call.at == question.at;
        let is_inside = match (&question.at, &call.at) {
            _ if question.origin == FrameOrigin::Std => true,
            (Some((file, line, column)), Some((of_call, call_line, call_column))) => {
                file == of_call && (line, column) <= (call_line, call_column) && call.pc < question.pc
            }
            _ => false,
        };
        if !starts_it && !is_inside {
            return false;
        }
        let same_error = match (&last.types, &next.types) {
            (Some((from, to)), Some((passed, _))) => {
                // Precompiled `std` does not say what its variables are.
                let unknown = last.stack[0].origin == FrameOrigin::Std && !last.error.is_available();
                let unchanged = last.error.is_available() && last.error.text == next.error.text;
                to == passed && (from != to || unchanged || unknown)
            }
            _ => false,
        };
        same_error || (between.iter().all(|place| place.origin == FrameOrigin::Std) && self.maps_error(call.pc, question.pc))
    }

    /// Whether the code after the call at `call`, up to the `?` at `question`, changes the error
    /// and cannot put another one in its place: it calls one of [`MAPPERS`], and nothing else
    /// but code of `std` that is none of [`RECOVERERS`].
    fn maps_error(&mut self, call: Address, question: Address) -> bool
    {
        let size = question.value().checked_sub(call.value());
        let size = size.and_then(|size| usize::try_from(size).ok());
        let Some(size) = size.filter(|size| *size <= MAX_EXPRESSION_CODE) else {
            return false;
        };
        let (Ok(arch), Ok(code)) = (self.arch(), self.read_memory(call, size)) else {
            return false;
        };
        let Some(own) = self.symbols.symbolicate(call).map(|found| found.frames.len()) else {
            return false;
        };
        let mut maps = false;
        let mut offset = 0;
        while let Some(rest) = code.get(offset..).filter(|rest| !rest.is_empty()) {
            let at = call + offset as u64;
            let Ok(instruction) = arch.decode_instruction(at, rest) else {
                return false;
            };
            let length = instruction.length.max(1);
            let is_call = rest
                .get(..length)
                .is_some_and(|bytes| arch.call_return_address(at, bytes).is_some());
            // The frame of a called function is its own, and an inlined one has a frame here.
            let mut names = Vec::new();
            if is_call && offset > 0 {
                let called = instruction.branch_target.and_then(|target| self.symbols.symbolicate(target));
                let Some(called) = called.and_then(|found| found.frames.into_iter().next_back()) else {
                    return false;
                };
                names.push(called.symbol);
            }
            let here = self.symbols.symbolicate(at).map(|found| found.frames).unwrap_or_default();
            let inlined = here.len().saturating_sub(own);
            names.extend(here.into_iter().take(inlined).map(|frame| frame.symbol));
            for name in &names {
                let path = normalize(name.display_name()).unwrap_or_default();
                let last = path.last().map(String::as_str).unwrap_or_default();
                let is_mapper = MAPPERS.contains(&last);
                if RECOVERERS.contains(&last) || !(is_mapper || is_std_symbol(name.display_name())) {
                    return false;
                }
                maps |= is_mapper;
            }
            offset += length;
        }
        maps
    }

    fn place_scope(&self, place: &Place) -> Option<FrameScopeId>
    {
        self.frame_scope(place.pc, place.kind, place.symbol.as_ref())
    }

    fn error_locals(&mut self, thread: ThreadId, frame: usize) -> Vec<ErrorLocal>
    {
        let variables = self.frame_variables_for(thread, frame).unwrap_or_else(|error| {
            tracing::debug!("no variables where an error was passed up: {error}");
            Vec::new()
        });
        let shown = variables.iter().filter(|variable| !is_made_by_question_mark(variable));
        let shown = shown.take(MAX_ERROR_LOCALS).collect::<Vec<_>>();
        shown
            .into_iter()
            .map(|variable| ErrorLocal {
                name: variable.name.clone(),
                value: self.format_variable(variable, LOCAL_OPTIONS),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::types::SymbolLanguage;

    /// What a frame shows when the program's own one may be missing.
    #[test]
    fn a_place_is_the_function_with_the_question_mark()
    {
        let name = SymbolName::from_debug_info("app::f".to_owned(), None, SymbolLanguage::Rust);
        let mut place = Place {
            cfa: None,
            pc: Address::new(0x1000),
            kind: FrameKind::Physical,
            symbol: Some(name),
            at: Some(("/w/./main.rs".to_owned(), 7, 3)),
            origin: FrameOrigin::User,
        };
        let position = place.position();
        assert_eq!(position.function.as_deref(), Some("app::f"));
        assert_eq!((position.file.as_deref(), position.line), (Some("/w/main.rs"), Some(7)));
        place.at = None;
        assert_eq!(place.position().line, None);

        // A thread that has ended goes on with nothing, whoever has its id next.
        let hit = Hit {
            error: FormattedValue::unavailable(None, "gone"),
            types: None,
            stack: vec![place],
            user: UserFrame::Unknown,
        };
        let (ended, alive) = (ThreadId::new(1), ThreadId::new(2));
        let mut record = ErrorRecord::default();
        record.last.insert(ended, LastHit { chain: 0, hit });
        record.retain_threads(&[ended, alive]);
        assert_eq!(record.last.len(), 1);
        record.retain_threads(&[alive]);
        assert_eq!(record.last.len(), 0);
    }
}
