//! What `catch err` records: errors on their way up, each as one chain (see `error_returns`).
//!
//! [`ErrorCatchMode::Record`] notes each hit and runs on. An error that passes through several
//! functions makes one [`ErrorChain`]. Its first place is where the error is from, so two errors
//! in one chain would name the wrong place. A hit goes on with an earlier one only when it is
//! proven to be the same error, and starts a new chain otherwise. That two errors read the same
//! proves nothing: what fails once often fails the same way again while it is cleaned up.
//!
//! # The proof
//!
//! The earlier hit came from inside a call that the function with this `?` is still in:
//!
//! - The `?` is in a caller of the function of that hit: the frames have the same
//!   [`FrameKey`].
//! - Every frame outside it is the same, at the same instruction. A [`FrameKey`] alone is not
//!   enough: the next call of a function can have the stack address of the last.
//!
//! And the `Err` that call returned is the one that gets to this `?`, as it is or changed by a
//! method such as `map_err`. The code shows that (`error_paths`), for each function between the
//! two as well.
//!
//! Every error of a thread that can still go on is compared, not only the last: a guard that
//! fails when it is dropped does so after the error that is on its way.
//!
//! # What is not proven
//!
//! - Optimized code does not show what becomes of a returned value. So both functions with a `?`
//!   and every one between have to be known not to be optimized: an unoptimized program can call
//!   an optimized library.
//! - A choice between the call and the `?`, as in `match` or `if let`, also when it only takes
//!   the error out and returns it again.
//! - A function between that does more with the error than the methods of `Result` do.
//! - Without variable information there are no types. An error that goes straight to the
//!   next `?` still goes on. One that a function without `?` or a method hands on does not.
//! - An awaited error without a size (issue #1574).
//! - Instruction sets other than arm64.
//!
//! # `std`
//!
//! `collect` of an iterator of `Result`s keeps the error aside, where the code does not show it.
//! It is known to give the first one. So with nothing but the adapters in [`COLLECTS`] between, an
//! error of the same type that reads the same goes on.
//!
//! An error that was passed on inside `std` has no value, so there only its type is compared.
//! The chain has the program's call of `std` once, with the error that came out of it, so a
//! wrong match there names nothing wrong.
//!
//! # What can still be wrong
//!
//! - An error that a method made of another counts as the same one, whatever it says. With
//!   `second().map_err(|_| first)` the origin is that of `second`.
//! - The proof is that the value gets to the `?` if the call returns. After a panic that was
//!   caught it did not, and the same call can be made again (issue #1572).
//! - The proof takes no notice of `unsafe` code that writes to a `Result` through a raw pointer.

use std::collections::HashMap;

#[cfg(doc)]
use super::ErrorCatchMode;
use super::error_catch::{ErrorRecording, OwnCode};
use super::error_paths::Goal;
use super::error_returns::is_made_by_question_mark;
use super::{FrameKey, FrameScopeId, Session, SourcePosition};
use crate::symbols::functions::normalized_path;
use crate::types::origin::normalize_path;
use crate::types::{Address, FrameKind, FrameOrigin, SymbolName, ThreadId};
use crate::values::format::{FormatOptions, FormattedValue};

/// Most passes through `?` recorded in one run of a program. An error takes one for each function
/// that passes it on, so this is also the most chains there can be.
pub const MAX_ERROR_HITS: usize = 256;

/// Most frames an [`ErrorChain`] keeps: the last ones.
pub const MAX_ERROR_CHAIN_FRAMES: usize = 8;

/// Most errors of one thread that are kept to be compared with the next.
const MAX_OPEN_ERRORS: usize = 32;

/// What `collect` of an iterator of `Result`s is made of, for a `Vec`.
const COLLECTS: &[&str] = &[
    "core::iter::adapters::map::",
    "core::iter::adapters::GenericShunt::",
    TRY_PROCESS,
    "core::slice::iter::",
    "core::iter::traits::iterator::Iterator::",
    "core::iter::range::",
    "core::ops::range::Range::",
    "core::option::Option::map",
    "core::result::Result::from_iter",
    "alloc::vec::",
];

/// The adapter of `map`, whose functions are this type's when they have a frame of their own.
const MAP: &str = "core::iter::adapters::map::Map::";

/// The function that gives the first error of such an iterator.
const TRY_PROCESS: &str = "core::iter::adapters::try_process";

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
///
/// The places are of one error only if the program's code proves it. Otherwise the error goes on
/// as a new chain, so the first place of a chain is where the error was first passed up *as far as
/// that is proven*, and the chain before it can be the same error:
///
/// - Optimized code proves nothing. A `?` in it is a chain of its own, also when a program that is
///   not optimized calls it. The same goes for code of which that cannot be told.
/// - Without optimization, an error starts a new chain after a `match`, an `if let` or a function
///   of the program's own took it, even if it was returned unchanged. It goes on through calls,
///   `.await`, `collect`, and methods of `Result` such as `map_err`. With line tables only it
///   goes on from a call straight to the next `?`, and not through methods.
///
/// Two errors that read the same, as those of an operation and its cleanup, are not joined for
/// that. These cases can still join two errors:
///
/// - An error that a method made from another counts as the same one, as in `map_err(|_| Other)`.
///   That is so as well when it returns an error from before: the origin of
///   `second().map_err(|_| first)` is that of `second`.
/// - A panic that was caught ended the first error, and the same call from the same place then
///   returns another that was made without `?` (issue #1572).
/// - `unsafe` code writes another error over a `Result` through a raw pointer.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct ErrorChain
{
    /// The thread it happened on. An error that another thread or task is handed goes on there as
    /// a new chain.
    pub thread: ThreadId,
    /// Where it was passed on, from the first `?` outwards: the last
    /// [`MAX_ERROR_CHAIN_FRAMES`] of them, and at least one.
    pub frames: Vec<ErrorChainFrame>,
    /// How many frames came before the first one in `frames`.
    pub omitted: usize,
    /// The variables of the function the chain started in, at its `?`: at most
    /// [`MAX_ERROR_LOCALS`]. That function is `frames[0]`, unless `omitted` is not zero.
    pub locals: Vec<ErrorLocal>,
    /// How many more variables it has.
    pub omitted_locals: usize,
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
    /// Whether the function is inline where its `?` is.
    pub(super) is_optimized: bool,
}

impl Hit
{
    /// Whether `next` has the same error, as far as it reads.
    fn is_same(&self, next: &Self) -> bool
    {
        self.error.is_available() && self.error.type_name == next.error.type_name && self.error.text == next.error.text
    }

    /// Whether `next` has another error, if nothing but `?` changed the one here.
    fn is_different(&self, next: &Self) -> bool
    {
        let is_converted = self.types.as_ref().is_none_or(|(from, to)| from != to);
        !is_converted && self.error.is_available() && next.error.is_available() && !self.is_same(next)
    }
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

/// What the next hits of a thread are compared with.
struct OpenHit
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
    /// The errors of each thread that no `?` was seen to pass on yet, oldest first.
    open: HashMap<ThreadId, Vec<OpenHit>>,
    pub(super) recorded: usize,
    foreign: usize,
    /// There was more to record.
    pub(super) truncated: bool,
    /// The most places that had no trap at a time.
    pub(super) untrapped: usize,
    pub(super) recording: ErrorRecording,
    /// What is known about the program, also when nothing is recorded.
    pub(super) own_code: Option<OwnCode>,
}

impl ErrorRecord
{
    /// Only these threads can go on with what they passed up last.
    pub(super) fn retain_threads(&mut self, threads: &[ThreadId])
    {
        self.open.retain(|thread, _| threads.contains(thread));
    }
}

impl Session
{
    /// The errors recorded in this run, or in the last one if it has ended, in the order they
    /// were first passed up ([`ErrorCatchMode::Record`]). At a
    /// [`StopEvent::Exec`](crate::StopEvent::Exec) they are those of the old program, until the
    /// new one runs. An [`ErrorChainFrame::key`] is then of no use but to tell them apart: it
    /// names a call in the old program.
    #[must_use]
    pub fn error_chains(&self) -> &[ErrorChain]
    {
        &self.error_returns.shown().chains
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
        let mut open = state.open.remove(&thread).unwrap_or_default();
        let user = match &hit.user {
            UserFrame::At(index, _) => self.frame_key_for(thread, *index).ok().flatten(),
            _ => None,
        };
        let goes_on = open.iter().rposition(|last| self.goes_on(&last.hit, &hit));
        // Only when none is sure to be the one.
        let goes_on = goes_on.or_else(|| open.iter().rposition(|last| self.comes_out_of_std(last, &hit, user.as_ref())));
        let chain = goes_on.map(|index| open[index].chain);
        let (position, key, (locals, omitted_locals)) = match &hit.user {
            UserFrame::At(index, position) => {
                let locals = if chain.is_none() {
                    self.error_locals(thread, *index)
                } else {
                    (Vec::new(), 0)
                };
                (position.clone(), user, locals)
            }
            _ => {
                let position = hit.stack.first().map(Place::position);
                (position.unwrap_or_default(), None, (Vec::new(), 0))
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
                    omitted_locals,
                });
                chains.len() - 1
            }
        };
        // The function returns now, so what it called before has nothing to return to it any more.
        if let Some(question) = hit.stack.first() {
            let is_outside = |last: &OpenHit| !last.hit.stack.iter().any(|place| place.cfa == question.cfa);
            open.retain(is_outside);
        }
        if open.len() == MAX_OPEN_ERRORS {
            open.remove(0);
        }
        open.push(OpenHit { chain, hit });
        self.error_returns.record.open.insert(thread, open);
    }

    /// Whether `next` is sure to pass on what `last` passed up (see the module documentation).
    fn goes_on(&mut self, last: &Hit, next: &Hit) -> bool
    {
        let Some((between, call, question)) = self.call_between(last, next) else {
            return false;
        };
        let function = &last.stack[0];
        let mut places = between.iter().chain([function, question]);
        if next.is_optimized || !places.all(|place| self.is_plain_code(place)) {
            return false;
        }
        let mut is_changed = false;
        let mut callee = function;
        for place in between {
            let Some(kept) = self.keeps_error(callee, place, Goal::Caller) else {
                return self.is_collected(last, next, between, question);
            };
            is_changed |= kept.is_changed;
            callee = place;
        }
        let Some(kept) = self.keeps_error(callee, call, Goal::Question(question)) else {
            return self.is_collected(last, next, between, question);
        };
        // The code says that it is the same one. So has the value to.
        is_changed || kept.is_changed || !last.is_different(next)
    }

    /// The call in the function with the `?` of `next` that `last` came from inside of: the
    /// functions between that call and the one of `last`, innermost first, and the two places in
    /// the function. `None` when that is another call of the function, or none.
    fn call_between<'a>(&self, last: &'a Hit, next: &'a Hit) -> Option<(&'a [Place], &'a Place, &'a Place)>
    {
        let (question, outside) = next.stack.split_first()?;
        let scope = self.place_scope(question)?;
        question.cfa?;
        let is_caller = |place: &Place| place.cfa == question.cfa && self.place_scope(place).as_ref() == Some(&scope);
        let callers = last.stack.get(1..)?;
        let caller = callers.iter().position(is_caller)?;
        let same = |(a, b): (&Place, &Place)| a.cfa == b.cfa && a.pc == b.pc;
        let is_same_call = callers[caller + 1..].iter().zip(outside).all(same);
        is_same_call.then_some((&callers[..caller], &callers[caller], question))
    }

    /// Whether `last` is the error that `collect` gives for an iterator of `Result`s, and `next`
    /// passes it on for the program. `std` keeps it aside meanwhile, where the code does not show
    /// it. It does so for the first error, and ends with it, if nothing but these adapters is
    /// between the two.
    fn is_collected(&mut self, last: &Hit, next: &Hit, between: &[Place], question: &Place) -> bool
    {
        let is_in = |place: &Place, paths: &[&str]| {
            let path = place
                .symbol
                .as_ref()
                .and_then(|symbol| normalized_path(symbol.display_name()));
            path.is_some_and(|path| paths.iter().any(|known| path.starts_with(known)))
        };
        // Functions of the program hand the error to `std`.
        let adapters = between.iter().position(|place| is_in(place, COLLECTS));
        let Some((program, adapters)) = adapters.map(|first| between.split_at(first)) else {
            return false;
        };
        if !is_in(question, &[TRY_PROCESS]) || !adapters.iter().all(|place| is_in(place, COLLECTS)) {
            return false;
        }
        // With two, one can have put another error in the place of what the other gave it.
        if adapters.iter().filter(|place| is_in(place, &[MAP])).count() > 1 {
            return false;
        }
        let mut callee = &last.stack[0];
        for place in program {
            if self.keeps_error(callee, place, Goal::Caller).is_none() {
                return false;
            }
            callee = place;
        }
        last.is_same(next)
    }

    /// Whether `last` was passed on inside `std` for the call of the program whose error is
    /// `next`. `std` comes without variable information, and optimized, so only the type can be
    /// compared. The chain has nothing but that call, which `next` takes the place of, so it says
    /// nothing wrong if the two are not the same.
    fn comes_out_of_std(&mut self, last: &OpenHit, next: &Hit, user: Option<&FrameKey>) -> bool
    {
        let chain = &self.error_returns.record.chains[last.chain];
        let [only] = chain.frames.as_slice() else { return false };
        if user.is_none() || only.key.as_ref() != user || chain.omitted != 0 {
            return false;
        }
        let Some((between, call, question)) = self.call_between(&last.hit, next) else {
            return false;
        };
        let in_std = |place: &Place| place.origin == FrameOrigin::Std;
        let function = &last.hit.stack[0];
        if !in_std(function) || !between.iter().all(in_std) {
            return false;
        }
        match (&last.hit.types, &next.types) {
            (Some((_, made)), Some((passed, _))) => made == passed,
            // The older name mangling does not say the types.
            _ => {
                let callee = between.last().unwrap_or(function);
                self.keeps_error(callee, call, Goal::Question(question)).is_some()
            }
        }
    }

    pub(super) fn place_scope(&self, place: &Place) -> Option<FrameScopeId>
    {
        self.frame_scope(place.pc, place.kind, place.symbol.as_ref())
    }

    /// The first [`MAX_ERROR_LOCALS`] variables of a frame, and how many more it has.
    fn error_locals(&mut self, thread: ThreadId, frame: usize) -> (Vec<ErrorLocal>, usize)
    {
        let variables = self.frame_variables_for(thread, frame).unwrap_or_else(|error| {
            tracing::debug!("no variables where an error was passed up: {error}");
            Vec::new()
        });
        let shown = variables.iter().filter(|variable| !is_made_by_question_mark(variable));
        let mut shown = shown.collect::<Vec<_>>();
        let omitted = shown.len().saturating_sub(MAX_ERROR_LOCALS);
        shown.truncate(MAX_ERROR_LOCALS);
        let locals = shown
            .into_iter()
            .map(|variable| ErrorLocal {
                name: variable.name.clone(),
                value: self.format_variable(variable, LOCAL_OPTIONS),
            })
            .collect();
        (locals, omitted)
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
            is_optimized: false,
        };
        let (ended, alive) = (ThreadId::new(1), ThreadId::new(2));
        let mut record = ErrorRecord::default();
        record.open.insert(ended, vec![OpenHit { chain: 0, hit }]);
        record.retain_threads(&[ended, alive]);
        assert_eq!(record.open.len(), 1);
        record.retain_threads(&[alive]);
        assert_eq!(record.open.len(), 0);
    }
}
