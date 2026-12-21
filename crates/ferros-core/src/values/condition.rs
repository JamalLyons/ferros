//! Breakpoint value conditions (`<path> <op> <literal>`) and logpoint messages
//! (`text {path} text`), parsed here and judged against a value the path layer selected.
//!
//! The condition grammar:
//!
//! ```text
//! condition := path op literal
//! op        := '==' | '!=' | '<' | '<=' | '>' | '>='
//! literal   := integer | '-' integer | 'true' | 'false' | char | string
//! integer   := decimal, 0x hex, 0o octal or 0b binary, with underscore separators
//! char      := one Unicode scalar in single quotes
//! string    := UTF-8 text in double quotes
//! ```
//!
//! `path` is a `print` path (see `values/path`). The operator is the last one outside
//! quotes and brackets, so a qualified static such as `<a::B as a::C>::f::X` still parses.
//! Quoted literals support `\n`, `\r`, `\t`, `\0`, `\\`, `\'` and `\"`.
//!
//! An integer literal compares with a signed or unsigned integer of any width, by value;
//! `true` and `false` with a `bool`; a char literal with a `char`; a string literal with a
//! `String`, `&str` or `&mut str` (byte-wise, as Rust orders strings; at most the first
//! 1,024 bytes of the target's text are read). Any other type, or a literal of the wrong
//! kind, is an evaluation error. There are no function calls, arithmetic or other
//! expressions.
//!
//! A log message is text with `{path}` holes, each rendered as `print <path>` renders it;
//! `{{` and `}}` are literal braces.
//!
//! # Map of this file
//!
//! - `---- Value conditions ----`: `CompareOp`, `ValueCondition`, `Literal`, `split_operator`,
//!   `parse_literal`, `parse_integer`, `parse_quoted`.
//! - `---- Comparison ----`: `compare_place`, `read_scalar`, `compare_integer`, `integer_order`.
//! - `---- Log messages ----`: `LogMessage`, `LogSegment`.
//! - `---- Tests ----`: unit tests in `mod tests`.

use std::cmp::Ordering;
use std::fmt;

use gimli::RunTimeEndian;

use super::format::unsigned;
use super::path::{Path, Place, Storage};
use super::pretty::decode_string;
use super::types::{BaseEncoding, TypeKind, TypeTable};
use crate::error::Result as DebuggerResult;
use crate::types::Address;

/// The longest string literal a condition accepts, in bytes: the most the target's text is
/// read for a comparison.
const MAX_STRING_LITERAL: usize = 1024;

// ---- Value conditions ----
/// A comparison operator of a [`ValueCondition`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompareOp
{
    /// `==`
    Equal,
    /// `!=`
    NotEqual,
    /// `<`
    Less,
    /// `<=`
    LessOrEqual,
    /// `>`
    Greater,
    /// `>=`
    GreaterOrEqual,
}

impl CompareOp
{
    /// The operator as written.
    #[must_use]
    pub const fn as_str(self) -> &'static str
    {
        match self {
            Self::Equal => "==",
            Self::NotEqual => "!=",
            Self::Less => "<",
            Self::LessOrEqual => "<=",
            Self::Greater => ">",
            Self::GreaterOrEqual => ">=",
        }
    }

    /// Whether `ordering` (the value against the literal) satisfies the operator.
    pub(crate) const fn holds(self, ordering: Ordering) -> bool
    {
        match self {
            Self::Equal => ordering.is_eq(),
            Self::NotEqual => ordering.is_ne(),
            Self::Less => ordering.is_lt(),
            Self::LessOrEqual => ordering.is_le(),
            Self::Greater => ordering.is_gt(),
            Self::GreaterOrEqual => ordering.is_ge(),
        }
    }
}

impl fmt::Display for CompareOp
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str(self.as_str())
    }
}

/// A breakpoint condition: a value the path selects, compared with a literal. A
/// breakpoint with one stops only when the comparison holds at the hit (see the module
/// documentation for the grammar and the types it compares).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValueCondition
{
    path: Path,
    op: CompareOp,
    literal: Literal,
    /// The literal as written, for `Display`.
    literal_text: String,
}

/// A condition's literal: also a query's `where` literal and a scalar `min` or `max` read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Literal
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

impl Literal
{
    const fn kind(&self) -> &'static str
    {
        match self {
            Self::Integer { .. } => "an integer",
            Self::Bool(_) => "a bool",
            Self::Char(_) => "a char",
            Self::String(_) => "a string",
        }
    }

    /// Order two literals of the same kind; `None` across kinds.
    pub(crate) fn order(&self, other: &Self) -> Option<Ordering>
    {
        match (self, other) {
            (
                &Self::Integer { magnitude, negative },
                &Self::Integer {
                    magnitude: other_magnitude,
                    negative: other_negative,
                },
            ) => Some(integer_order((negative, magnitude), (other_negative, other_magnitude))),
            (Self::Bool(left), Self::Bool(right)) => Some(left.cmp(right)),
            (Self::Char(left), Self::Char(right)) => Some(left.cmp(right)),
            (Self::String(left), Self::String(right)) => Some(left.cmp(right)),
            _ => None,
        }
    }
}

impl ValueCondition
{
    /// Parse `<path> <op> <literal>`.
    ///
    /// # Errors
    ///
    /// Why `text` is not a condition: no operator, a path the `print` grammar rejects, or
    /// a literal that is not an integer, `true`, `false`, a char or a string.
    pub fn parse(text: &str) -> Result<Self, String>
    {
        let text = text.trim();
        let (left, op, right) = split_operator(text).ok_or_else(|| {
            format!("expected `<path> <op> <literal>` with an operator ==, !=, <, <=, > or >=, got `{text}`")
        })?;
        let left = left.trim();
        let right = right.trim();
        if left.is_empty() {
            return Err(format!("expected a path before `{op}`"));
        }
        if right.is_empty() {
            return Err(format!("expected a literal after `{op}`"));
        }
        let path = Path::parse(left).map_err(|error| format!("invalid path `{left}`: {error}"))?;
        let literal = parse_literal(right)?;
        Ok(Self {
            path,
            op,
            literal,
            literal_text: right.to_owned(),
        })
    }

    /// The path of the value compared.
    #[must_use]
    pub const fn path(&self) -> &Path
    {
        &self.path
    }

    /// The comparison operator.
    #[must_use]
    pub const fn op(&self) -> CompareOp
    {
        self.op
    }

    /// Compare the value at `place` (what [`Self::path`] selected) with the literal.
    pub(crate) fn holds(
        &self,
        place: &Place,
        types: &TypeTable,
        endian: RunTimeEndian,
        read: &mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
    ) -> Result<bool, String>
    {
        compare_place(place, &self.literal, types, endian, read).map(|ordering| self.op.holds(ordering))
    }
}

impl fmt::Display for ValueCondition
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        write!(f, "{} {} {}", self.path, self.op, self.literal_text)
    }
}

/// Split `text` at its last comparison operator outside quotes and brackets.
pub(crate) fn split_operator(text: &str) -> Option<(&str, CompareOp, &str)>
{
    let bytes = text.as_bytes();
    let mut found = None;
    let mut depth = 0_usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == open {
                quote = None;
            }
            index += 1;
            continue;
        }
        let next = bytes.get(index + 1).copied();
        let (op, len) = match (byte, next) {
            (b'"' | b'\'', _) => {
                quote = Some(byte);
                index += 1;
                continue;
            }
            (b'[', _) => {
                depth += 1;
                index += 1;
                continue;
            }
            (b']', _) => {
                depth = depth.saturating_sub(1);
                index += 1;
                continue;
            }
            (b'=', Some(b'=')) => (Some(CompareOp::Equal), 2),
            (b'!', Some(b'=')) => (Some(CompareOp::NotEqual), 2),
            (b'<', Some(b'=')) => (Some(CompareOp::LessOrEqual), 2),
            (b'>', Some(b'=')) => (Some(CompareOp::GreaterOrEqual), 2),
            // `->` inside a qualifier's function type is not an operator.
            (b'>', _) if index > 0 && bytes[index - 1] == b'-' => (None, 1),
            (b'<', _) => (Some(CompareOp::Less), 1),
            (b'>', _) => (Some(CompareOp::Greater), 1),
            _ => (None, 1),
        };
        if let Some(op) = op
            && depth == 0
        {
            found = Some((index, op, len));
        }
        index += len;
    }
    let (at, op, len) = found?;
    Some((text.get(..at)?, op, text.get(at + len..)?))
}

pub(crate) fn parse_literal(text: &str) -> Result<Literal, String>
{
    match text {
        "true" => return Ok(Literal::Bool(true)),
        "false" => return Ok(Literal::Bool(false)),
        _ => {}
    }
    if text.starts_with('"') || text.starts_with('\'') {
        return parse_quoted(text);
    }
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest.trim_start()),
        None => (false, text),
    };
    let magnitude = parse_integer(digits)
        .ok_or_else(|| format!("invalid literal `{text}`: expected an integer, true, false, a 'char' or a \"string\""))?;
    Ok(Literal::Integer {
        magnitude,
        negative: negative && magnitude != 0,
    })
}

fn parse_integer(text: &str) -> Option<u128>
{
    let (radix, digits) = match text.get(..2) {
        Some("0x") => (16, text.get(2..)?),
        Some("0o") => (8, text.get(2..)?),
        Some("0b") => (2, text.get(2..)?),
        _ => (10, text),
    };
    let digits: String = digits.chars().filter(|&ch| ch != '_').collect();
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_digit(radix)) {
        return None;
    }
    u128::from_str_radix(&digits, radix).ok()
}

fn parse_quoted(text: &str) -> Result<Literal, String>
{
    let invalid = || format!("invalid quoted literal `{text}`");
    let open = text.chars().next().ok_or_else(invalid)?;
    if text.len() < 2 || !text.ends_with(open) {
        return Err(invalid());
    }
    let mut value = String::new();
    let mut chars = text.get(1..text.len() - 1).ok_or_else(invalid)?.chars();
    while let Some(ch) = chars.next() {
        let ch = match ch {
            '\\' => match chars.next() {
                Some('n') => '\n',
                Some('r') => '\r',
                Some('t') => '\t',
                Some('0') => '\0',
                Some(ch @ ('\\' | '\'' | '"')) => ch,
                _ => return Err(invalid()),
            },
            ch if ch == open => return Err(invalid()),
            ch => ch,
        };
        value.push(ch);
    }
    if open == '\'' {
        let mut chars = value.chars();
        return match (chars.next(), chars.next()) {
            (Some(ch), None) => Ok(Literal::Char(ch)),
            _ => Err(format!("a char literal holds one character: `{text}`")),
        };
    }
    if value.len() > MAX_STRING_LITERAL {
        return Err(format!("a string literal holds at most {MAX_STRING_LITERAL} bytes"));
    }
    Ok(Literal::String(value))
}

// ---- Comparison ----
/// Order the value at `place` against `literal`.
pub(crate) fn compare_place(
    place: &Place,
    literal: &Literal,
    types: &TypeTable,
    endian: RunTimeEndian,
    read: &mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
) -> Result<Ordering, String>
{
    let id = types.strip_aliases(place.ty);
    let ty = types.get(id).ok_or("the value's type is unknown")?;
    let name = ty.name.clone().unwrap_or_else(|| "<unnamed>".to_owned());
    let mismatch = |expected: &str| format!("cannot compare {name} with {}; expected {expected}", literal.kind());
    let load = |read: &mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>| -> Result<Vec<u8>, String> {
        match &place.storage {
            Storage::Bytes(bytes, _) => Ok(bytes.clone()),
            Storage::Memory(address) => {
                let size = ty
                    .size
                    .and_then(|size| usize::try_from(size).ok())
                    .ok_or_else(|| format!("the size of {name} is unknown"))?;
                read(*address, size).map_err(|error| error.to_string())
            }
        }
    };
    if matches!(name.as_str(), "alloc::string::String" | "&str" | "&mut str") {
        let Literal::String(expected) = literal else {
            return Err(mismatch("a \"string\" literal"));
        };
        let bytes = load(read)?;
        let text = decode_string(&bytes, id, types, endian, &mut |address, len| read(address, len).ok())
            .ok_or_else(|| format!("cannot read the text of {name}"))?;
        return Ok(text.as_str().cmp(expected.as_str()));
    }
    let TypeKind::Base(encoding) = ty.kind else {
        return Err(format!(
            "unsupported type {name}: a condition compares an integer, bool, char or string"
        ));
    };
    let bytes = load(read)?;
    let bits = unsigned(&bytes, endian).ok_or_else(|| format!("cannot read {name}"))?;
    match encoding {
        BaseEncoding::Boolean => {
            let Literal::Bool(expected) = literal else {
                return Err(mismatch("true or false"));
            };
            let value = match bits {
                0 => false,
                1 => true,
                _ => return Err(format!("invalid bool value {bits:#x}")),
            };
            Ok(value.cmp(expected))
        }
        BaseEncoding::Char => {
            let Literal::Char(expected) = literal else {
                return Err(mismatch("a 'char' literal"));
            };
            let value = u32::try_from(bits)
                .ok()
                .and_then(char::from_u32)
                .ok_or_else(|| format!("invalid char value {bits:#x}"))?;
            Ok(value.cmp(expected))
        }
        BaseEncoding::Signed | BaseEncoding::SignedChar | BaseEncoding::Unsigned | BaseEncoding::UnsignedChar => {
            let &Literal::Integer { magnitude, negative } = literal else {
                return Err(mismatch("an integer literal"));
            };
            let signed = matches!(encoding, BaseEncoding::Signed | BaseEncoding::SignedChar);
            Ok(compare_integer(bits, bytes.len(), signed, magnitude, negative))
        }
        BaseEncoding::Float => Err(format!("floating-point values ({name}) cannot be compared")),
        BaseEncoding::Other(_) => Err(format!(
            "unsupported type {name}: a condition compares an integer, bool, char or string"
        )),
    }
}

/// The value at `place` as a literal: an integer of any width, a `bool`, a `char`, or the
/// text of a `String`, `&str` or `&mut str` (at most [`MAX_STRING_LITERAL`] bytes kept,
/// as a condition compares).
pub(crate) fn read_scalar(
    place: &Place,
    types: &TypeTable,
    endian: RunTimeEndian,
    read: &mut dyn FnMut(Address, usize) -> DebuggerResult<Vec<u8>>,
) -> Result<Literal, String>
{
    let id = types.strip_aliases(place.ty);
    let ty = types.get(id).ok_or("the value's type is unknown")?;
    let name = ty.name.clone().unwrap_or_else(|| "<unnamed>".to_owned());
    let bytes = match &place.storage {
        Storage::Bytes(bytes, _) => bytes.clone(),
        Storage::Memory(address) => {
            let size = ty
                .size
                .and_then(|size| usize::try_from(size).ok())
                .ok_or_else(|| format!("the size of {name} is unknown"))?;
            read(*address, size).map_err(|error| error.to_string())?
        }
    };
    if matches!(name.as_str(), "alloc::string::String" | "&str" | "&mut str") {
        let mut text = decode_string(&bytes, id, types, endian, &mut |address, len| read(address, len).ok())
            .ok_or_else(|| format!("cannot read the text of {name}"))?;
        if text.len() > MAX_STRING_LITERAL {
            let mut end = MAX_STRING_LITERAL;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            text.truncate(end);
        }
        return Ok(Literal::String(text));
    }
    let TypeKind::Base(encoding) = ty.kind else {
        return Err(format!("unsupported type {name}: expected an integer, bool, char or string"));
    };
    let bits = unsigned(&bytes, endian).ok_or_else(|| format!("cannot read {name}"))?;
    match encoding {
        BaseEncoding::Boolean => match bits {
            0 => Ok(Literal::Bool(false)),
            1 => Ok(Literal::Bool(true)),
            _ => Err(format!("invalid bool value {bits:#x}")),
        },
        BaseEncoding::Char => u32::try_from(bits)
            .ok()
            .and_then(char::from_u32)
            .map(Literal::Char)
            .ok_or_else(|| format!("invalid char value {bits:#x}")),
        BaseEncoding::Signed | BaseEncoding::SignedChar => {
            let width = u32::try_from(bytes.len() * 8).unwrap_or(128).clamp(1, 128);
            let shift = 128 - width;
            #[expect(clippy::cast_possible_wrap, reason = "reinterpreting the sign-extended bits")]
            let value = ((bits << shift) as i128) >> shift;
            Ok(Literal::Integer {
                magnitude: value.unsigned_abs(),
                negative: value < 0,
            })
        }
        BaseEncoding::Unsigned | BaseEncoding::UnsignedChar => Ok(Literal::Integer {
            magnitude: bits,
            negative: false,
        }),
        BaseEncoding::Float => Err(format!("floating-point values ({name}) cannot be compared")),
        BaseEncoding::Other(_) => Err(format!("unsupported type {name}: expected an integer, bool, char or string")),
    }
}

/// Order an integer of `size` bytes holding `bits` against the literal `±magnitude`.
fn compare_integer(bits: u128, size: usize, signed: bool, magnitude: u128, negative: bool) -> Ordering
{
    let width = u32::try_from(size * 8).unwrap_or(128).clamp(1, 128);
    let (value_negative, value_magnitude) = if signed {
        let shift = 128 - width;
        #[expect(clippy::cast_possible_wrap, reason = "reinterpreting the sign-extended bits")]
        let value = ((bits << shift) as i128) >> shift;
        (value < 0, value.unsigned_abs())
    } else {
        (false, bits)
    };
    integer_order((value_negative, value_magnitude), (negative, magnitude))
}

/// Order two integers given as sign and magnitude (zero is never negative).
fn integer_order(left: (bool, u128), right: (bool, u128)) -> Ordering
{
    match (left.0, right.0) {
        (false, false) => left.1.cmp(&right.1),
        (true, true) => right.1.cmp(&left.1),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
    }
}

// ---- Log messages ----
/// A logpoint's message: text with `{path}` holes. A breakpoint with one prints it at
/// each hit (that its conditions allow) and does not stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogMessage
{
    segments: Vec<LogSegment>,
    /// The template as written, for `Display`.
    text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LogSegment
{
    Text(String),
    Value(Path),
}

/// One piece of a rendered log message, for the session to fill in.
pub(crate) enum LogPiece<'a>
{
    Text(&'a str),
    Value(&'a Path),
}

impl LogMessage
{
    /// Parse a template: text with `{path}` holes, `{{` and `}}` for literal braces.
    ///
    /// # Errors
    ///
    /// An unbalanced brace, an empty hole, or a hole whose path the `print` grammar
    /// rejects.
    pub fn parse(text: &str) -> Result<Self, String>
    {
        let mut segments = Vec::new();
        let mut literal = String::new();
        let mut chars = text.char_indices().peekable();
        while let Some((start, ch)) = chars.next() {
            match ch {
                '{' if chars.next_if(|&(_, next)| next == '{').is_some() => literal.push('{'),
                '}' if chars.next_if(|&(_, next)| next == '}').is_some() => literal.push('}'),
                '{' => {
                    let end = chars
                        .find(|&(_, next)| next == '}')
                        .map(|(end, _)| end)
                        .ok_or_else(|| format!("unclosed `{{` at column {}", start + 1))?;
                    let inner = text
                        .get(start + 1..end)
                        .ok_or_else(|| format!("unclosed `{{` at column {}", start + 1))?
                        .trim();
                    if inner.is_empty() {
                        return Err(format!("empty `{{}}` at column {}", start + 1));
                    }
                    let path = Path::parse(inner).map_err(|error| format!("invalid path `{inner}`: {error}"))?;
                    if !literal.is_empty() {
                        segments.push(LogSegment::Text(std::mem::take(&mut literal)));
                    }
                    segments.push(LogSegment::Value(path));
                }
                '}' => return Err(format!("unmatched `}}` at column {} (write `}}}}`)", start + 1)),
                ch => literal.push(ch),
            }
        }
        if !literal.is_empty() {
            segments.push(LogSegment::Text(literal));
        }
        Ok(Self {
            segments,
            text: text.to_owned(),
        })
    }

    /// The template's pieces in order.
    pub(crate) fn pieces(&self) -> impl Iterator<Item = LogPiece<'_>>
    {
        self.segments.iter().map(|segment| match segment {
            LogSegment::Text(text) => LogPiece::Text(text),
            LogSegment::Value(path) => LogPiece::Value(path),
        })
    }
}

impl fmt::Display for LogMessage
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.write_str(&self.text)
    }
}

// ---- Tests ----
#[cfg(test)]
mod tests
{
    use std::cmp::Ordering;

    use super::{CompareOp, Literal, LogMessage, LogPiece, ValueCondition, compare_integer};

    fn parsed(text: &str) -> (String, CompareOp, Literal)
    {
        let condition = ValueCondition::parse(text).expect(text);
        (condition.path.to_string(), condition.op, condition.literal)
    }

    #[test]
    fn parses_each_operator_and_literal_kind()
    {
        assert_eq!(
            parsed("i == 7"),
            (
                "i".into(),
                CompareOp::Equal,
                Literal::Integer {
                    magnitude: 7,
                    negative: false
                }
            )
        );
        assert_eq!(parsed("a.b!=true").1, CompareOp::NotEqual);
        assert_eq!(
            parsed("v[0] < -0x10").2,
            Literal::Integer {
                magnitude: 16,
                negative: true
            }
        );
        assert_eq!(parsed("x<=1_000").1, CompareOp::LessOrEqual);
        assert_eq!(parsed("x > 0b11").1, CompareOp::Greater);
        assert_eq!(parsed("x >= 0o7").1, CompareOp::GreaterOrEqual);
        assert_eq!(parsed("c == 'é'").2, Literal::Char('é'));
        assert_eq!(parsed(r#"name == "a \"b\" == c""#).2, Literal::String("a \"b\" == c".into()));
        assert_eq!(
            parsed("m[\"k<v\"] == false"),
            ("m[\"k<v\"]".into(), CompareOp::Equal, Literal::Bool(false))
        );
        assert_eq!(
            parsed("x == -0").2,
            Literal::Integer {
                magnitude: 0,
                negative: false
            }
        );
    }

    #[test]
    fn displays_as_written()
    {
        assert_eq!(ValueCondition::parse("  i==0x7 ").unwrap().to_string(), "i == 0x7");
    }

    #[test]
    fn rejects_malformed_conditions()
    {
        for text in [
            "i",
            "i = 7",
            "== 7",
            "i ==",
            "i == x",
            "i == 'ab'",
            "i == \"open",
            "f(x) == 1",
            "i == 1.5",
        ] {
            assert!(ValueCondition::parse(text).is_err(), "{text} should be rejected");
        }
    }

    #[test]
    fn integers_compare_by_value_across_signedness()
    {
        // -1 as an i8.
        assert_eq!(compare_integer(0xff, 1, true, 1, true), Ordering::Equal);
        assert_eq!(compare_integer(0xff, 1, true, 0, false), Ordering::Less);
        // 255 as a u8.
        assert_eq!(compare_integer(0xff, 1, false, 1, true), Ordering::Greater);
        assert_eq!(compare_integer(0xff, 1, false, 255, false), Ordering::Equal);
        assert_eq!(compare_integer(u128::MAX, 16, false, u128::MAX, false), Ordering::Equal);
        assert_eq!(compare_integer(u128::MAX, 16, true, 1, true), Ordering::Equal);
        assert_eq!(compare_integer(5, 8, true, 7, true), Ordering::Greater);
        assert_eq!(compare_integer(7, 8, false, 7, false), Ordering::Equal);
    }

    #[test]
    fn log_messages_split_text_and_paths()
    {
        let message = LogMessage::parse("i={i}, {{x}} {a.b[0]}!").expect("parse");
        let pieces: Vec<String> = message
            .pieces()
            .map(|piece| match piece {
                LogPiece::Text(text) => format!("T:{text}"),
                LogPiece::Value(path) => format!("V:{path}"),
            })
            .collect();
        assert_eq!(pieces, ["T:i=", "V:i", "T:, {x} ", "V:a.b[0]", "T:!"]);
        assert_eq!(message.to_string(), "i={i}, {{x}} {a.b[0]}!");
        for text in ["{", "}", "{}", "{ 1 }", "a {x"] {
            assert!(LogMessage::parse(text).is_err(), "{text} should be rejected");
        }
    }

    #[test]
    fn multibyte_text_next_to_delimiters_is_parsed_or_rejected_without_panicking()
    {
        // Every slice in the parser is char-boundary checked: user text with multibyte
        // characters beside quotes, braces and operators must come back as Ok or Err.
        assert_eq!(parsed("λ == 'é'").0, "λ");
        assert_eq!(parsed("s == \"日本\"").2, Literal::String("日本".to_owned()));
        for text in ["λ==", "==λ", "x == 'é", "x == \"é", "x == é\"", "x == 0xé", "é<é", "x->é > 1"] {
            let _ = ValueCondition::parse(text);
        }
        let message = LogMessage::parse("é{λ}ü").expect("multibyte template");
        assert_eq!(message.to_string(), "é{λ}ü");
        for text in ["{é", "é{", "{é}}", "{{é}"] {
            let _ = LogMessage::parse(text);
        }
    }
}
