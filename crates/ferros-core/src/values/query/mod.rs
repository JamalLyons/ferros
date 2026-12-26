//! Read-only queries over a value: a `print` path followed by pipeline stages that the
//! debugger evaluates against target memory, so a front end can filter, project and count
//! a collection without printing it. The grammar and parser are in `parse`; evaluation is
//! in `eval`; `Session::query` runs one in the current stop.
//!
//! The grammar:
//!
//! ```text
//! query    := path ( '|' stage )*
//! stage    := 'len' | 'keys' | 'count' | 'min' | 'max' | 'variants'
//!           | 'first' integer
//!           | 'slice' integer? '..' integer?
//!           | 'map' relpath
//!           | 'where' relpath? op literal
//!           | 'where' relpath? 'is' variant
//! relpath  := '.' | '*'* ( '.' postfix | '[' postfix )
//! ```
//!
//! `path` is a `print` path (see `values/path`). A `relpath` is a path relative to each
//! element: `.name`, `.0.id`, `[2]`, `*` (the element dereferenced), or `.` for the
//! element itself. `op` and `literal` are those of a breakpoint condition (see
//! `values/condition`): `==`, `!=`, `<`, `<=`, `>`, `>=` against an integer, `true`,
//! `false`, a char or a string. `variant` is a variant name (`Err`, or `Result::Err`, of
//! which the last segment is compared).
//!
//! What each stage does:
//!
//! - `len`: the number of elements of the value, read from its header without visiting
//!   them; after another stage, the number of elements that reached it. For text (`String`,
//!   `&str`, `PathBuf` and the like) it is the length in bytes, as Rust's `len()` returns, a
//!   C string's without its NUL terminator. For a raw slice pointer it is the length the
//!   pointer holds. Every other stage is an error on those two: text has no elements, and a
//!   raw slice may dangle, so its elements are not read.
//! - `keys`: the names of the elements: a map's keys, a struct's field names, `[n]` for a
//!   sequence.
//! - `first n`, `slice a..b`: elements by position. As the first stage they select source
//!   positions directly, so `slice 2990..3000` reads ten elements.
//! - `map relpath`: each element's value at `relpath`. An element where it fails is kept,
//!   unavailable, with the reason.
//! - `where relpath op literal`: the elements whose value at `relpath` compares true.
//!   `where relpath is Variant`: those whose enum value at `relpath` holds that variant.
//!   An element where the path, the read or the comparison fails is skipped and counted.
//! - `count`: how many elements reached it.
//! - `min`, `max`: the element with the least or greatest integer, bool, char or string
//!   value; ties keep the first.
//! - `variants`: how many elements hold each enum variant, for the first
//!   [`MAX_VARIANT_BUCKETS`] variant names seen, then one `other` count.
//!
//! `len`, `keys`, `count`, `min`, `max` and `variants` end a query. A query with no stage
//! is the value itself, as a tree node.
//!
//! Elements are what a value tree expands the value to (see `values/tree`): a sequence's
//! elements, a map's values named by key, a set's keys, a struct's fields. A reference,
//! `Box`, `Rc`, `Arc` or live `Weak` to a collection is followed first, and so are a `Mutex`,
//! `RwLock` or its guard, a set `OnceCell` or `OnceLock`, and a `Cow`.
//! A value that has no elements is an error that names its type, never an empty collection:
//! a scalar, an atomic, a null pointer, a `Weak` whose value was dropped.
//! A standard library value whose layout the printers do not know is an error: its raw
//! fields are not its elements.
//!
//! A query only reads memory: it calls no target function and does no arithmetic. Every
//! walk is held to a [`QueryBudget`] (by default 100,000 elements visited, 16 MiB read and
//! 250 ms). On overrun, the result so far comes back with [`BudgetExceeded`]: which limit,
//! and a cursor, the source position of the first element not visited, which a repeat of
//! the query passes as [`QueryOptions::start`] to go on. A sequence whose links repeat or
//! whose length is corrupt is cut by these budgets or by the tree's own traversal limits,
//! never followed forever.
//!
//! # Map of this file
//!
//! - `---- Parsed query ----`: `MAX_VARIANT_BUCKETS`, `Query`, `Stage`, `RelPath`, `Filter`.
//! - `---- Options and results ----`: `QueryBudget`, `QueryOptions`, `BudgetLimit`,
//!   `BudgetExceeded`, `QueryOutput`, `QueryValue`, `VariantCount`.
//! - `---- QueryError ----`: parse and evaluation errors, naming the failing stage.

mod eval;
mod parse;

use std::fmt;
use std::time::Duration;

pub(crate) use self::eval::{Output, run};
use super::condition::{CompareOp, Literal};
use super::format::FormatOptions;
use super::path::Path;
use super::tree::ValueNode;

// ---- Parsed query ----
/// The most distinct variant names `variants` counts one by one; the rest share `other`.
pub const MAX_VARIANT_BUCKETS: usize = 32;

/// A parsed query: a `print` path and its stages (see the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query
{
    path: Path,
    stages: Vec<Stage>,
    /// Each stage as written, for `Display` and errors.
    stage_texts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Stage
{
    Len,
    Keys,
    First(u64),
    Slice(u64, Option<u64>),
    Map(RelPath),
    Where(Filter),
    Count,
    Min,
    Max,
    Variants,
}

impl Stage
{
    /// Whether the stage ends a query.
    const fn is_terminal(&self) -> bool
    {
        matches!(
            self,
            Self::Len | Self::Keys | Self::Count | Self::Min | Self::Max | Self::Variants
        )
    }
}

/// A path relative to an element; `None` is the element itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RelPath
{
    path: Option<Path>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Filter
{
    Compare(RelPath, CompareOp, Literal),
    Is(RelPath, String),
}

impl Query
{
    /// The path of the value the stages apply to.
    #[must_use]
    pub const fn path(&self) -> &Path
    {
        &self.path
    }
}

impl fmt::Display for Query
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{}", self.path)?;
        for stage in &self.stage_texts {
            write!(f, " | {stage}")?;
        }
        Ok(())
    }
}

// ---- Options and results ----
/// The most a query may visit, read and take before it stops with a partial result.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueryBudget
{
    /// Elements visited from the source collection.
    pub max_visited: u64,
    /// Bytes read from target memory, by the walk and by formatting results.
    pub max_bytes: u64,
    /// Time spent walking.
    pub max_time: Duration,
}

impl QueryBudget
{
    /// 100,000 elements, 16 MiB and 250 ms.
    pub const DEFAULT: Self = Self {
        max_visited: 100_000,
        max_bytes: 16 * 1024 * 1024,
        max_time: Duration::from_millis(250),
    };
}

impl Default for QueryBudget
{
    fn default() -> Self
    {
        Self::DEFAULT
    }
}

/// How to run a query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct QueryOptions
{
    /// Limits for the summaries of the values a query returns.
    pub format: FormatOptions,
    /// Limits for the walk.
    pub budget: QueryBudget,
    /// The source position to start the walk at: a [`BudgetExceeded::cursor`] from an
    /// earlier run. Counters of a `first` or `slice` stage after the first stage start over.
    pub start: u64,
}

/// Which budget a query ran out of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BudgetLimit
{
    /// [`QueryBudget::max_visited`].
    Elements,
    /// [`QueryBudget::max_bytes`].
    Bytes,
    /// [`QueryBudget::max_time`].
    Time,
}

impl BudgetLimit
{
    /// The limit's name: `elements`, `bytes` or `time`.
    #[must_use]
    pub const fn as_str(self) -> &'static str
    {
        match self {
            Self::Elements => "elements",
            Self::Bytes => "bytes",
            Self::Time => "time",
        }
    }
}

/// A query stopped by its budget, with the result so far.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BudgetExceeded
{
    /// The limit reached.
    pub limit: BudgetLimit,
    /// The source position of the first element not visited.
    pub cursor: u64,
}

/// What a query found.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct QueryOutput
{
    /// The result, partial when [`budget_exceeded`](Self::budget_exceeded) or
    /// [`incomplete`](Self::incomplete) is set.
    pub value: QueryValue,
    /// Elements visited from the source collection.
    pub visited: u64,
    /// Elements the source collection holds, or the length `len` answers for text or a raw
    /// slice pointer.
    pub total: Option<u64>,
    /// Set when a budget stopped the walk.
    pub budget_exceeded: Option<BudgetExceeded>,
    /// Elements a `where`, `min`, `max` or `variants` stage skipped because their value
    /// could not be read or compared.
    pub skipped: u64,
    /// Why the first skipped element was skipped.
    pub first_error: Option<String>,
    /// Why the source could not be walked to its end, such as links that repeat.
    pub incomplete: Option<String>,
}

/// A query's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryValue
{
    /// A query with no stages: the value itself.
    Node(ValueNode),
    /// `len` or `count`.
    Count(u64),
    /// `keys`.
    Keys(Vec<String>),
    /// The elements after `first`, `slice`, `map` and `where`, named by source position
    /// or key.
    Nodes(Vec<ValueNode>),
    /// `min` or `max`: `None` when no element could be ordered.
    Extreme(Option<ValueNode>),
    /// `variants`: a count per variant name in first-seen order, and the elements whose
    /// variant was past [`MAX_VARIANT_BUCKETS`] names.
    Variants
    {
        /// Counts by variant name.
        counts: Vec<VariantCount>,
        /// Elements of any other variant.
        other: u64,
    },
}

/// How many elements hold one variant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantCount
{
    /// The variant's name.
    pub name: String,
    /// Elements that hold it.
    pub count: u64,
}

// ---- QueryError ----
/// Why a query could not be parsed or evaluated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryError
{
    /// The failing stage as written, when a stage failed.
    pub stage: Option<String>,
    /// What went wrong.
    pub reason: String,
}

impl QueryError
{
    pub(crate) fn new(reason: impl Into<String>) -> Self
    {
        Self {
            stage: None,
            reason: reason.into(),
        }
    }

    fn at(stage: &str, reason: impl Into<String>) -> Self
    {
        Self {
            stage: Some(stage.to_owned()),
            reason: reason.into(),
        }
    }
}

impl fmt::Display for QueryError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match &self.stage {
            Some(stage) => write!(f, "`{stage}`: {}", self.reason),
            None => f.write_str(&self.reason),
        }
    }
}

impl std::error::Error for QueryError {}
