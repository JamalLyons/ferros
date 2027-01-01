//! Evaluate a parsed query's stages over the value its path selected.
//!
//! The walk pages through the value's tree children (`values/tree`), so every collection
//! the tree expands is queryable, and checks the budget before each element. It only
//! reads target memory through the formatter, which counts the bytes.
//!
//! # Map of this file
//!
//! - `---- Outcome ----`: `Outcome`, `Output`, `run`.
//! - `---- Walk ----`: `PAGE`, `Walk`, `Item`, `Flow`, `Terminal`, the per-element stages and `test`.
//! - `---- Element helpers ----`: `collection`, `header_only`, `reader`, `eval_rel`, `variant_name`, `describe`, `failed`.

use std::time::Instant;

use super::parse::strip_element;
use super::{BudgetExceeded, BudgetLimit, Filter, MAX_VARIANT_BUCKETS, Query, QueryError, QueryOptions, RelPath, Stage};
use crate::error::DebuggerError;
use crate::values::condition::{Literal, compare_place, read_scalar};
use crate::values::format::{ValueFormatter, unavailable_text, unsigned};
use crate::values::path::{Place, evaluate};
use crate::values::pretty::{variant_for_tag, variant_label};
use crate::values::tree::{self, Described, HeaderContent};
use crate::values::types::{TypeKind, TypeTable};

// ---- Outcome ----
/// What [`run`] found, before the session names result nodes with handles.
pub(crate) struct Outcome
{
    pub(crate) value: Output,
    pub(crate) visited: u64,
    pub(crate) total: Option<u64>,
    pub(crate) exceeded: Option<BudgetExceeded>,
    pub(crate) skipped: u64,
    pub(crate) first_error: Option<String>,
    pub(crate) incomplete: Option<String>,
}

pub(crate) enum Output
{
    Root(Described),
    Count(u64),
    Keys(Vec<String>),
    Items(Vec<Described>),
    Extreme(Option<Described>),
    Variants(Vec<(String, u64)>, u64),
}

/// Run `query`'s stages over `root`, the place its path selected, read in `types`
/// through `formatter`.
///
/// # Errors
///
/// A [`QueryError`] when the value has no elements to walk.
pub(crate) fn run(
    query: &Query,
    root: Place,
    types: &TypeTable,
    options: &QueryOptions,
    formatter: &mut ValueFormatter<'_>,
) -> Result<Outcome, QueryError>
{
    let mut outcome = Outcome {
        value: Output::Count(0),
        visited: 0,
        total: None,
        exceeded: None,
        skipped: 0,
        first_error: None,
        incomplete: None,
    };
    if query.stages.is_empty() {
        outcome.value = Output::Root(tree::describe(query.path.to_string(), root, formatter));
        return Ok(outcome);
    }
    let only_len = matches!(query.stages.as_slice(), [Stage::Len]);
    let (source, total) = collection(root, types, formatter)
        .and_then(|(place, children)| {
            if let Some(content) = children.header().filter(|_| !only_len) {
                return Err(header_only(&place, content, types));
            }
            Ok((place, children.count()))
        })
        .map_err(|reason| QueryError::new(format!("`{}`: {reason}", query.path)))?;
    outcome.total = Some(total);
    if only_len {
        outcome.value = Output::Count(total);
        return Ok(outcome);
    }
    // A leading `first` or `slice` selects source positions without visiting the rest.
    let (low, high, stream) = match query.stages.split_first() {
        Some((Stage::First(n), rest)) => (0, *n, rest),
        Some((Stage::Slice(start, end), rest)) => (*start, end.unwrap_or(u64::MAX), rest),
        _ => (0, u64::MAX, query.stages.as_slice()),
    };
    let (stream, terminal) = match stream.split_last() {
        Some((last, rest)) if last.is_terminal() => (rest, Some(last)),
        _ => (stream, None),
    };
    let mut walk = Walk {
        types,
        stream,
        counters: vec![0; stream.len()],
        terminal: Terminal::new(terminal),
        skipped: 0,
        first_error: None,
    };
    let started = Instant::now();
    let base_bytes = formatter.bytes_read();
    let mut index = low.max(options.start);
    let high = high.min(total);
    'walk: while index < high {
        let count = usize::try_from((high - index).min(PAGE)).unwrap_or(1);
        let page = tree::query_children(&source, formatter)
            .ok_or_else(|| "the collection can no longer be read".to_owned())
            .and_then(|children| tree::page(children, index, count, formatter));
        let page = match page {
            Ok(page) if !page.is_empty() => page,
            Ok(_) => break,
            Err(reason) => {
                outcome.incomplete = Some(reason);
                break;
            }
        };
        for child in page {
            let limit = if outcome.visited >= options.budget.max_visited {
                Some(BudgetLimit::Elements)
            } else if formatter.bytes_read().saturating_sub(base_bytes) >= options.budget.max_bytes {
                Some(BudgetLimit::Bytes)
            } else if started.elapsed() >= options.budget.max_time {
                Some(BudgetLimit::Time)
            } else {
                None
            };
            if let Some(limit) = limit {
                outcome.exceeded = Some(BudgetExceeded { limit, cursor: index });
                break 'walk;
            }
            outcome.visited += 1;
            index += 1;
            let item = Item {
                name: child.name,
                value: Ok(child.place),
            };
            if walk.element(item, formatter) == Flow::Done {
                break 'walk;
            }
        }
    }
    outcome.value = walk.terminal.finish(formatter);
    outcome.skipped = walk.skipped;
    outcome.first_error = walk.first_error;
    Ok(outcome)
}

// ---- Walk ----
/// Elements read per page of the source.
const PAGE: u64 = 1024;

struct Walk<'q>
{
    types: &'q TypeTable,
    stream: &'q [Stage],
    /// Elements each `first` or `slice` stage has seen.
    counters: Vec<u64>,
    terminal: Terminal,
    skipped: u64,
    first_error: Option<String>,
}

/// An element on its way through the stages: its name and its value, or why `map` could
/// not select one.
struct Item
{
    name: String,
    value: Result<Place, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow
{
    Continue,
    /// No later element can pass a `first` or `slice` stage.
    Done,
}

enum Terminal
{
    /// Described as they pass, so the budget covers formatting them.
    Items(Vec<Described>),
    Count(u64),
    Keys(Vec<String>),
    Extreme
    {
        max: bool,
        best: Option<(Literal, Item)>,
    },
    Variants(Vec<(String, u64)>, u64),
}

impl Terminal
{
    fn new(stage: Option<&Stage>) -> Self
    {
        match stage {
            Some(Stage::Len | Stage::Count) => Self::Count(0),
            Some(Stage::Keys) => Self::Keys(Vec::new()),
            Some(Stage::Min) => Self::Extreme { max: false, best: None },
            Some(Stage::Max) => Self::Extreme { max: true, best: None },
            Some(Stage::Variants) => Self::Variants(Vec::new(), 0),
            _ => Self::Items(Vec::new()),
        }
    }

    fn finish(self, formatter: &mut ValueFormatter<'_>) -> Output
    {
        match self {
            Self::Items(items) => Output::Items(items),
            Self::Count(count) => Output::Count(count),
            Self::Keys(keys) => Output::Keys(keys),
            Self::Extreme { best, .. } => Output::Extreme(best.map(|(_, item)| describe(item, formatter))),
            Self::Variants(counts, other) => Output::Variants(counts, other),
        }
    }
}

impl Walk<'_>
{
    fn skip(&mut self, name: &str, reason: String)
    {
        self.skipped += 1;
        if self.first_error.is_none() {
            self.first_error = Some(format!("{name}: {reason}"));
        }
    }

    /// Pass one source element through the stages.
    fn element(&mut self, mut item: Item, formatter: &mut ValueFormatter<'_>) -> Flow
    {
        let mut done = false;
        for (stage, counter) in self.stream.iter().zip(self.counters.iter_mut()) {
            match stage {
                Stage::Map(rel) => {
                    item.value = item.value.and_then(|place| eval_rel(rel, place, self.types, formatter));
                }
                Stage::Where(filter) => {
                    let verdict = item
                        .value
                        .as_ref()
                        .map_err(Clone::clone)
                        .and_then(|place| test(filter, place, self.types, formatter));
                    match verdict {
                        Ok(true) => {}
                        Ok(false) => return Flow::Continue,
                        Err(reason) => {
                            self.skip(&item.name, reason);
                            return Flow::Continue;
                        }
                    }
                }
                Stage::First(n) => {
                    if *counter >= *n {
                        return Flow::Done;
                    }
                    *counter += 1;
                    done |= *counter == *n;
                }
                Stage::Slice(start, end) => {
                    let position = *counter;
                    if end.is_some_and(|end| position >= end) {
                        return Flow::Done;
                    }
                    *counter += 1;
                    if position < *start {
                        return Flow::Continue;
                    }
                    done |= end.is_some_and(|end| position + 1 >= end);
                }
                _ => {}
            }
        }
        self.consume(item, formatter);
        if done { Flow::Done } else { Flow::Continue }
    }

    /// Feed an element that passed every stage to the terminal stage.
    fn consume(&mut self, item: Item, formatter: &mut ValueFormatter<'_>)
    {
        let types = self.types;
        let reason = match &mut self.terminal {
            Terminal::Items(items) => {
                items.push(describe(item, formatter));
                return;
            }
            Terminal::Count(count) => {
                *count += 1;
                return;
            }
            Terminal::Keys(keys) => {
                keys.push(item.name);
                return;
            }
            Terminal::Extreme { max, best } => {
                let scalar = item.value.as_ref().map_err(Clone::clone).and_then(|place| {
                    let endian = formatter.endian();
                    let mut read = reader(formatter);
                    read_scalar(place, types, endian, &mut read)
                });
                match scalar {
                    Ok(scalar) => match best.as_ref().map(|(current, _)| scalar.order(current)) {
                        None => {
                            *best = Some((scalar, item));
                            return;
                        }
                        Some(Some(ordering)) => {
                            if (*max && ordering.is_gt()) || (!*max && ordering.is_lt()) {
                                *best = Some((scalar, item));
                            }
                            return;
                        }
                        Some(None) => "the value is of another kind than the first one ordered".to_owned(),
                    },
                    Err(reason) => reason,
                }
            }
            Terminal::Variants(counts, other) => {
                let name = item
                    .value
                    .as_ref()
                    .map_err(Clone::clone)
                    .and_then(|place| variant_name(place, types, formatter));
                match name {
                    Ok(name) => {
                        if let Some((_, count)) = counts.iter_mut().find(|(seen, _)| *seen == name) {
                            *count += 1;
                        } else if counts.len() < MAX_VARIANT_BUCKETS {
                            counts.push((name, 1));
                        } else {
                            *other += 1;
                        }
                        return;
                    }
                    Err(reason) => reason,
                }
            }
        };
        self.skip(&item.name, reason);
    }
}

/// Whether `place` passes `filter`.
fn test(filter: &Filter, place: &Place, types: &TypeTable, formatter: &mut ValueFormatter<'_>) -> Result<bool, String>
{
    match filter {
        Filter::Compare(rel, op, literal) => {
            let place = eval_rel(rel, place.clone(), types, formatter)?;
            let endian = formatter.endian();
            let mut read = reader(formatter);
            let ordering = compare_place(&place, literal, types, endian, &mut read)?;
            Ok(op.holds(ordering))
        }
        Filter::Is(rel, variant) => {
            let place = eval_rel(rel, place.clone(), types, formatter)?;
            Ok(variant_name(&place, types, formatter)? == *variant)
        }
    }
}

// ---- Element helpers ----
/// How many pointers a query follows to reach a collection or an enum.
const MAX_DEREFS: usize = 8;

/// The collection `place` leads to, after following pointers, locks and the like, and what it
/// expands to: zero children for an empty collection. A value without elements, or whose
/// layout the printers do not know, is an error, not an empty collection.
fn collection(
    mut place: Place,
    types: &TypeTable,
    formatter: &mut ValueFormatter<'_>,
) -> Result<(Place, tree::Children), String>
{
    for _ in 0..MAX_DEREFS {
        let scalar = types
            .get(types.strip_aliases(place.ty))
            .is_some_and(|ty| matches!(ty.kind, TypeKind::Base(_)));
        if scalar {
            return Err(tree::no_elements(&place, formatter));
        }
        let children = tree::query_children(&place, formatter);
        if let Some(reason) = tree::unreadable_elements(&place, children.as_ref(), formatter) {
            return Err(reason);
        }
        let Some(children) = children else {
            return Err(tree::no_elements(&place, formatter));
        };
        match children.followed() {
            Ok(next) => place = next,
            Err(children) => return Ok((place, children)),
        }
    }
    Err(format!("more than {MAX_DEREFS} pointers lead to the value"))
}

/// Why a stage other than `len` cannot use `place`, of which only a length is known.
fn header_only(place: &Place, content: HeaderContent, types: &TypeTable) -> String
{
    let name = types.get(place.ty).and_then(|ty| ty.name.clone());
    let name = name.as_deref().unwrap_or("the value");
    match content {
        HeaderContent::Text => format!("{name} is text, which has no elements; only `len` applies"),
        HeaderContent::RawSlice => {
            format!("{name} may dangle, so its elements are not read; only `len` applies")
        }
    }
}

/// A reader of target memory through `formatter`, as the path evaluator takes one.
fn reader<'f, 'a>(
    formatter: &'f mut ValueFormatter<'a>,
) -> impl FnMut(crate::types::Address, usize) -> crate::error::Result<Vec<u8>> + use<'f, 'a>
{
    move |address, len| {
        formatter
            .read_memory(address, len)
            .map_err(|reason| DebuggerError::InvalidArgument(reason.to_string()))
    }
}

/// The value at `rel` from `place`.
fn eval_rel(rel: &RelPath, place: Place, types: &TypeTable, formatter: &mut ValueFormatter<'_>) -> Result<Place, String>
{
    let Some(path) = &rel.path else {
        return Ok(place);
    };
    let endian = formatter.endian();
    let mut read = reader(formatter);
    evaluate(path, place, types, endian, &mut read).map_err(|error| strip_element(&error))
}

/// The name of the variant the enum at `place` holds, after following pointers to it.
fn variant_name(place: &Place, types: &TypeTable, formatter: &mut ValueFormatter<'_>) -> Result<String, String>
{
    let mut place = place.clone();
    for _ in 0..MAX_DEREFS {
        let id = types.strip_aliases(place.ty);
        let ty = types.get(id).ok_or("the value's type is unknown")?;
        match &ty.kind {
            TypeKind::Enum(layout) => {
                let tag = match &layout.discriminant {
                    Some(discriminant) => {
                        let [tag] = tree::fields(&place, std::slice::from_ref(discriminant), 0, types)
                            .try_into()
                            .map_err(|_| "the enum's discriminant layout is unknown".to_owned())?;
                        Some(tree::load(&tag.place, formatter).ok_or("the enum's discriminant cannot be read")?)
                    }
                    None => None,
                };
                let variant =
                    variant_for_tag(layout, tag.as_deref(), types, formatter.endian()).map_err(|error| error.to_string())?;
                return Ok(variant_label(variant, ty.name.as_deref(), types));
            }
            TypeKind::Enumeration(layout) => {
                let bytes = tree::load(&place, formatter).ok_or("the enum's value cannot be read")?;
                let raw = unsigned(&bytes, formatter.endian()).ok_or("the enum's value cannot be read")?;
                return layout
                    .enumerators
                    .iter()
                    .filter(|enumerator| enumerator.value == Some(raw))
                    .find_map(|enumerator| enumerator.name.clone())
                    .ok_or_else(|| format!("unknown variant: {raw:#x}"));
            }
            _ => {}
        }
        let pointee = tree::children(&place, formatter).and_then(tree::Children::into_pointee);
        let Some(pointee) = pointee else {
            let name = ty.name.clone().unwrap_or_else(|| "the value".to_owned());
            return Err(format!("{name} is not an enum"));
        };
        place = pointee;
    }
    Err(format!("more than {MAX_DEREFS} pointers lead to the value"))
}

/// A result node for `item`.
fn describe(item: Item, formatter: &mut ValueFormatter<'_>) -> Described
{
    match item.value {
        Ok(place) => tree::describe(item.name, place, formatter),
        Err(reason) => failed(item.name, &reason),
    }
}

/// A result node for an element whose value could not be selected.
fn failed(name: String, reason: &str) -> Described
{
    Described {
        name,
        type_name: None,
        summary: unavailable_text(reason),
        unavailable: Some(reason.to_owned()),
        address: None,
        data_address: None,
        children: None,
    }
}

#[cfg(test)]
mod tests;
