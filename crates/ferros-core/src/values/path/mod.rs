//! Parse and evaluate `print <path>`: a variable followed by field access, indexing and
//! dereference. The grammar and parser are in `parse`; evaluation against a stopped
//! program is in `eval`.
//!
//! The grammar, loosest first:
//!
//! ```text
//! path    := '*' path | postfix
//! postfix := primary ( '.' identifier | '.' integer | '[' literal ']' )*
//! primary := name | '(' path ')'
//! name    := ( '::' | qualifier '::' )? segment ( '::' segment )*
//! segment := identifier | '{impl#' decimal digits '}'
//! qualifier := '<' any text with balanced '<' '>' '>'
//! literal := integer | '-' integer | 'true' | 'false' | char | string
//! integer := decimal, 0x hex, 0o octal or 0b binary, with underscore separators
//! char    := one Unicode scalar in single quotes
//! string  := UTF-8 text in double quotes
//! ```
//!
//! A name with `::` segments is a static's qualified name (`my_crate::config::LIMIT`). A
//! static in an impl method uses the name `globals` shows, such as
//! `<my_crate::Meters>::f::X`, `<my_crate::Meters as my_crate::Unit>::f::X`, or
//! `my_crate::{impl#0}::f::X` for a debuggee with legacy symbol names.
//!
//! As in Rust, `*a.b` dereferences `a.b`; write `(*a).b` to dereference `a` first. `.0`
//! selects a tuple or tuple-struct field. On a Rust enum, `.field` and `.0` select a field
//! of the active variant, read from the discriminant (an explicit tag or a niche) as the
//! enum printer does; a field only another variant has is an error naming both. `[n]`
//! indexes an array, a slice (`&[T]`, `Box<[T]>`, `*p` for a raw `*const [T]`), a `Vec`,
//! a `VecDeque` or `LinkedList` in logical order, a `BinaryHeap` in storage order, or
//! the bytes of a `String` or `str`. A `HashMap` or `BTreeMap` takes a key literal of the
//! map's key type: an integer (negative for signed keys), bool, char, or text for `&str`
//! and `String`. An unsigned literal can also end in `usize`. Quoted literals support
//! `\n`, `\r`, `\t`, `\0`, `\\`, `\'` and `\"`. Lookup compares target bytes without
//! running target code. A lookup walks at most 4,096 list nodes or map entries, scans
//! at most 64 KiB of hash control bytes, and accepts text keys up to 4,096 bytes.
//! Reaching a traversal limit reports an error when the requested item has yet to be found.
//!
//! `*` follows a reference, a raw pointer, a `Box`, an `Rc` or `Arc` (to its payload), a
//! live `Weak` (a dangling one is an error), a `Pin` (through the pointer it pins), a
//! `Cell` or `RefCell` (to the value inside) and a `Cow` (to the value it borrows or
//! owns). Dereferencing a slice, `Vec` or string gives its unsized contents, which can be
//! indexed but not printed alone. Field access and indexing look through all of these
//! except `Weak` and raw pointers, as Rust's auto-dereference does; a `Cow`'s `.0`
//! selects its variant's field unless the payload has its own `.0`. Raw pointers need an explicit `*`. There are no function
//! calls, operators or literals other than an index.
//!
//! Evaluation starts with the root's available bytes or its address in target memory.
//! Field access and array indexing can project an address without loading the enclosing
//! value. Evaluation reads metadata such as discriminants, pointers, container headers and
//! map keys as needed, and the caller formats the selected value.
//!
//! # Map of this file
//!
//! - `---- Parsed path ----`: `Path`, `Expr`, `IndexLiteral`, their `Display` and `write_base`.
//! - `---- PathError ----`: parse and evaluation errors, naming the failing segment.

mod eval;
mod parse;

use std::fmt;

pub(crate) use self::eval::{Place, Storage, evaluate};

// ---- Parsed path ----
/// A parsed `print` path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Path
{
    expr: Expr,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Expr
{
    Variable(String),
    Field(Box<Expr>, String),
    /// The index and its literal as written, so errors echo `v[0x10]`.
    Index(Box<Expr>, IndexLiteral, String),
    Deref(Box<Expr>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum IndexLiteral
{
    Integer
    {
        magnitude: u128,
        negative: bool,
    },
    Bool(bool),
    Char(char),
    String(String),
}

impl fmt::Display for Path
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        self.expr.fmt(f)
    }
}

impl fmt::Display for Expr
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Variable(name) => f.write_str(name),
            Self::Field(base, name) => {
                write_base(f, base)?;
                write!(f, ".{name}")
            }
            Self::Index(base, _, literal) => {
                write_base(f, base)?;
                write!(f, "[{literal}]")
            }
            Self::Deref(inner) => write!(f, "*{inner}"),
        }
    }
}

fn write_base(f: &mut fmt::Formatter<'_>, base: &Expr) -> fmt::Result
{
    match base {
        Expr::Deref(_) => write!(f, "({base})"),
        _ => fmt::Display::fmt(base, f),
    }
}

// ---- PathError ----
/// Why a path could not be parsed or evaluated. Evaluation errors name the segment that
/// failed, written as the path up to and including it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathError
{
    /// The failing prefix of the path, when evaluation failed.
    pub segment: Option<String>,
    /// What went wrong.
    pub reason: String,
    /// The value has no field of the requested name, so a wrapper's own field may apply.
    missing_field: bool,
}

impl PathError
{
    fn syntax(reason: impl Into<String>) -> Self
    {
        Self {
            segment: None,
            reason: reason.into(),
            missing_field: false,
        }
    }

    pub(crate) fn root(path: &Path, reason: impl Into<String>) -> Self
    {
        Self {
            segment: Some(path.root().to_owned()),
            reason: reason.into(),
            missing_field: false,
        }
    }

    fn at(expr: &Expr, reason: impl Into<String>) -> Self
    {
        Self {
            segment: Some(expr.to_string()),
            reason: reason.into(),
            missing_field: false,
        }
    }

    /// The value at `expr` has no field of the requested name.
    fn no_field(expr: &Expr, reason: impl Into<String>) -> Self
    {
        Self {
            missing_field: true,
            ..Self::at(expr, reason)
        }
    }
}

impl fmt::Display for PathError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match &self.segment {
            Some(segment) => write!(f, "`{segment}`: {}", self.reason),
            None => f.write_str(&self.reason),
        }
    }
}

impl std::error::Error for PathError {}
