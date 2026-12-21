//! DWARF types, variable scopes, breakpoint value conditions and log messages, a source line's operands, statics, storage locations, value formatting, value
//! trees whose children load on demand, read-only queries over collections, and the Rust releases whose standard library
//! layouts the formatter knows.

pub(crate) mod condition;
pub(crate) mod format;
#[cfg(any(test, fuzzing))]
pub mod fuzz;
pub(crate) mod location;
pub(crate) mod operands;
pub(crate) mod path;
pub(crate) mod pretty;
pub(crate) mod query;
pub(crate) mod release;
pub(crate) mod scope;
pub(crate) mod statics;
pub(crate) mod tree;
pub(crate) mod types;

use once_cell::sync::OnceCell;

use crate::symbols::SourceLookupError;

/// What the value reader keeps for one [`BinaryImage`](crate::symbols::BinaryImage): its
/// type table and static index, each built on first use (see [`types`] and [`statics`]).
///
/// It lives in the image's extension slot, so `symbols` holds it without naming it, and it
/// shares the image's lifetime: the session drops or keeps it exactly when it drops or
/// keeps the image (`session::images`), and a refreshed image starts with an empty one.
/// A failure to load the DWARF sections is cached like a table.
#[derive(Default)]
pub(crate) struct ImageValues
{
    types: OnceCell<std::result::Result<std::sync::Arc<types::TypeTable>, SourceLookupError>>,
    statics: OnceCell<std::result::Result<statics::StaticIndex, SourceLookupError>>,
}

pub use self::condition::{CompareOp, LogMessage, ValueCondition};
pub use self::format::{FormatOptions, FormattedValue, format_rust_type_name, format_rust_type_names};
pub use self::location::{DwarfError, Unavailable, ValueLocation, VariableValue};
pub use self::operands::{MAX_OPERANDS, SourceOperand};
pub use self::path::{Path, PathError};
pub use self::pretty::CoroutineState;
pub use self::query::{
    BudgetExceeded, BudgetLimit, MAX_VARIANT_BUCKETS, Query, QueryBudget, QueryError, QueryOptions, QueryOutput, QueryValue,
    VariantCount,
};
pub use self::scope::{Variable, VariableKind};
pub use self::statics::Static;
pub use self::tree::{ChildKind, MAX_PAGE, ValueChildren, ValueHandle, ValueNode};
