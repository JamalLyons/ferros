//! DWARF types, variable scopes, statics, storage locations, value formatting, value
//! trees whose children load on demand, and the Rust releases whose standard library
//! layouts the formatter knows.

pub(crate) mod format;
pub(crate) mod location;
pub(crate) mod path;
pub(crate) mod pretty;
pub(crate) mod release;
pub(crate) mod scope;
pub(crate) mod statics;
pub(crate) mod tree;
pub(crate) mod types;

pub use self::format::FormatOptions;
pub use self::location::{Unavailable, ValueLocation, VariableValue};
pub use self::path::{Path, PathError};
pub use self::scope::{Variable, VariableKind};
pub use self::statics::Static;
pub use self::tree::{ChildKind, MAX_PAGE, ValueChildren, ValueHandle, ValueNode};
