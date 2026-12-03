//! DWARF types, variable scopes, statics, storage locations, value formatting, value
//! trees whose children load on demand, and the Rust releases whose standard library
//! layouts the formatter knows.

pub mod format;
pub mod location;
pub mod path;
pub mod pretty;
pub mod release;
pub mod scope;
pub mod statics;
pub mod tree;
pub mod types;
