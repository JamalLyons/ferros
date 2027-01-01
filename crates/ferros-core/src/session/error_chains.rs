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
//! The error itself has to agree where that leaves room for another one: when the call only
//! is inside the expression, and when a function of the program between the two passed the
//! error on without `?`, which may have handled it and failed on its own. It then needs the
//! type the last `?` made of it and, when that did not convert it, has to read the same.

use std::collections::HashMap;

#[cfg(doc)]
use super::ErrorCatchMode;
use super::error_returns::is_made_by_question_mark;
use super::{FrameKey, FrameScopeId, Session, SourcePosition};
use crate::types::origin::normalize_path;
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
        let (chain, locals) = self.with_stopped_process(|session| {
            let chain = last.filter(|last| session.goes_on(&last.hit, &hit)).map(|last| last.chain);
            let locals = match hit.user {
                UserFrame::At(index, _) if chain.is_none() => session.error_locals(thread, index),
                _ => Vec::new(),
            };
            (chain, locals)
        });
        let (position, key) = match &hit.user {
            UserFrame::At(index, position) => {
                let key = self.with_stopped_process(|session| session.frame_key_for(thread, *index));
                (position.clone(), key.ok().flatten())
            }
            _ => (hit.stack.first().map(Place::position).unwrap_or_default(), None),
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
    fn goes_on(&self, last: &Hit, next: &Hit) -> bool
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
        if starts_it && between.iter().all(|place| place.origin == FrameOrigin::Std) {
            return true;
        }
        let same_error = match (&last.types, &next.types) {
            (Some((from, to)), Some((passed, _))) => {
                let unchanged = last.error.is_available() && last.error.text == next.error.text;
                to == passed && (from != to || unchanged)
            }
            _ => false,
        };
        (starts_it || is_inside) && same_error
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
