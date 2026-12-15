//! Tokenize `print <path>` text and build a [`super::Path`].
//!
//! # Map of this file
//!
//! - `---- Parser ----`: `MAX_TOKENS`, `Path::parse`, `Path::root`, `Path::is_variable`, `Token`,
//!   `tokenize`, `is_name_start`, `word_end`, `name_end`, `qualifier_end`, `unexpected`, `Parser`,
//!   `parse_index`, `parse_quoted`, `parse_field_index`.
//! - `---- Tests ----`: unit tests in `mod tests`.

use std::fmt;

use super::{Expr, IndexLiteral, Path, PathError};

// ---- Parser ----
const MAX_TOKENS: usize = 256;

impl Path
{
    /// Parse `text`.
    ///
    /// # Errors
    ///
    /// A [`crate::values::PathError`] naming the token that is not part of the grammar, including
    /// function calls and operators.
    pub fn parse(text: &str) -> Result<Self, PathError>
    {
        let tokens = tokenize(text)?;
        // The parser and evaluator recurse once per token at most.
        if tokens.len() > MAX_TOKENS {
            return Err(PathError::syntax(format!("path is longer than {MAX_TOKENS} tokens")));
        }
        let mut parser = Parser { tokens, next: 0 };
        let expr = parser.path()?;
        if let Some(&(token, column)) = parser.tokens.get(parser.next) {
            return Err(unexpected(token, column));
        }
        Ok(Self { expr })
    }

    /// The variable the path starts from.
    #[must_use]
    pub fn root(&self) -> &str
    {
        let mut expr = &self.expr;
        loop {
            match expr {
                Expr::Variable(name) => return name,
                Expr::Field(base, _) | Expr::Index(base, ..) | Expr::Deref(base) => expr = base,
            }
        }
    }

    /// Whether the path is only a variable name.
    #[must_use]
    pub const fn is_variable(&self) -> bool
    {
        matches!(self.expr, Expr::Variable(_))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a>
{
    Name(&'a str),
    Integer(&'a str),
    Quoted(&'a str),
    Dot,
    Star,
    OpenParen,
    CloseParen,
    OpenBracket,
    CloseBracket,
    Other(char),
}

impl fmt::Display for Token<'_>
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Name(text) | Self::Integer(text) | Self::Quoted(text) => f.write_str(text),
            Self::Dot => f.write_str("."),
            Self::Star => f.write_str("*"),
            Self::OpenParen => f.write_str("("),
            Self::CloseParen => f.write_str(")"),
            Self::OpenBracket => f.write_str("["),
            Self::CloseBracket => f.write_str("]"),
            Self::Other(ch) => write!(f, "{ch}"),
        }
    }
}

/// Tokens with their 1-based column.
fn tokenize(text: &str) -> Result<Vec<(Token<'_>, usize)>, PathError>
{
    let mut tokens = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.next() {
        let column = text.get(..start).unwrap_or_default().chars().count() + 1;
        let token = match ch {
            ch if ch.is_whitespace() => continue,
            '.' => Token::Dot,
            '*' => Token::Star,
            '(' => Token::OpenParen,
            ')' => Token::CloseParen,
            '[' => Token::OpenBracket,
            ']' => Token::CloseBracket,
            '"' | '\'' => {
                let mut escaped = false;
                let end = chars.find_map(|(offset, next)| {
                    if !escaped && next == ch {
                        return Some(offset + 1);
                    }
                    escaped = !escaped && next == '\\';
                    None
                });
                let end = end.ok_or_else(|| PathError::syntax(format!("unterminated literal at column {column}")))?;
                Token::Quoted(token_text(text, start..end, column)?)
            }
            ch if ch.is_ascii_digit() => {
                let end = word_end(text, start);
                while chars.next_if(|&(next, _)| next < end).is_some() {}
                Token::Integer(token_text(text, start..end, column)?)
            }
            ch if is_name_start(ch)
                || matches!(ch, '<' | '{')
                || (ch == ':' && text.get(start..).is_some_and(|rest| rest.starts_with("::"))) =>
            {
                match name_end(text, start) {
                    Some(end) => {
                        while chars.next_if(|&(next, _)| next < end).is_some() {}
                        Token::Name(token_text(text, start..end, column)?)
                    }
                    None => Token::Other(ch),
                }
            }
            other => Token::Other(other),
        };
        tokens.push((token, column));
    }
    if tokens.is_empty() {
        return Err(PathError::syntax("expected a variable name"));
    }
    Ok(tokens)
}

/// The text of the token at `range`, which the tokenizer found on character boundaries.
fn token_text(text: &str, range: std::ops::Range<usize>, column: usize) -> Result<&str, PathError>
{
    text.get(range)
        .ok_or_else(|| PathError::syntax(format!("invalid token at column {column}")))
}

fn is_name_start(ch: char) -> bool
{
    ch == '_' || ch.is_alphabetic()
}

/// The end of the run of identifier characters at `start`.
fn word_end(text: &str, start: usize) -> usize
{
    text.get(start..)
        .unwrap_or_default()
        .char_indices()
        .find(|&(_, ch)| !(ch.is_alphanumeric() || ch == '_'))
        .map_or(text.len(), |(offset, _)| start + offset)
}

/// The end of the name at `start`: identifiers and legacy impl namespaces joined by `::`.
/// An optional leading `::` or impl qualifier must be followed by a valid segment.
fn name_end(text: &str, start: usize) -> Option<usize>
{
    let segment = |at: usize| {
        let rest = text.get(at..)?;
        if rest.starts_with(is_name_start) {
            return Some(word_end(text, at));
        }
        let (digits, tail) = rest.strip_prefix("{impl#")?.split_once('}')?;
        (!digits.is_empty() && digits.chars().all(|ch| ch.is_ascii_digit())).then_some(text.len() - tail.len())
    };
    let rest = text.get(start..)?;
    let mut end = if rest.starts_with("::") {
        segment(start + 2)?
    } else if rest.starts_with('<') {
        let close = qualifier_end(text, start)?;
        text.get(close..)?.starts_with("::").then_some(())?;
        segment(close + 2)?
    } else {
        segment(start)?
    };
    while text.get(end..).is_some_and(|rest| rest.starts_with("::"))
        && let Some(next) = segment(end + 2)
    {
        end = next;
    }
    Some(end)
}

/// The end of the `<...>` at `start`, just after the `>` that balances its `<`.
fn qualifier_end(text: &str, start: usize) -> Option<usize>
{
    let mut depth = 0_usize;
    for (offset, ch) in text.get(start..)?.char_indices() {
        match ch {
            '<' => depth += 1,
            // Not the `>` of a return type's `->`, as in `<fn() -> u8 as app::Unit>`.
            '>' if !text.get(..start + offset).is_some_and(|before| before.ends_with('-')) => {
                depth -= 1;
                if depth == 0 {
                    return Some(start + offset + 1);
                }
            }
            _ => {}
        }
    }
    None
}

fn unexpected(token: Token<'_>, column: usize) -> PathError
{
    let detail = match token {
        Token::Other('+' | '-' | '/' | '%' | '&' | '|' | '^' | '!' | '<' | '>' | '=' | '?') => {
            ": operators are not supported"
        }
        Token::OpenParen => ": function calls are not supported",
        _ => "",
    };
    PathError::syntax(format!("unexpected `{token}` at column {column}{detail}"))
}

struct Parser<'a>
{
    tokens: Vec<(Token<'a>, usize)>,
    next: usize,
}

impl<'a> Parser<'a>
{
    fn peek(&self) -> Option<Token<'a>>
    {
        self.tokens.get(self.next).map(|&(token, _)| token)
    }

    fn take(&mut self) -> Result<(Token<'a>, usize), PathError>
    {
        let token = self
            .tokens
            .get(self.next)
            .copied()
            .ok_or_else(|| PathError::syntax("unexpected end of path"))?;
        self.next += 1;
        Ok(token)
    }

    fn path(&mut self) -> Result<Expr, PathError>
    {
        if self.peek() == Some(Token::Star) {
            self.next += 1;
            return Ok(Expr::Deref(Box::new(self.path()?)));
        }
        self.postfix()
    }

    fn postfix(&mut self) -> Result<Expr, PathError>
    {
        let mut expr = self.primary()?;
        loop {
            match self.peek() {
                Some(Token::Dot) => {
                    self.next += 1;
                    let name = match self.take()? {
                        // `::` belongs only to the root: a field name is one identifier.
                        (Token::Name(name), column) if name.contains("::") => {
                            return Err(PathError::syntax(format!(
                                "unexpected `{name}` at column {column}: a field name has no `::`"
                            )));
                        }
                        (Token::Name(name), _) if name.starts_with(is_name_start) => name.to_owned(),
                        (Token::Integer(index), column) => {
                            parse_field_index(index, column)?;
                            index.to_owned()
                        }
                        (token, column) => return Err(unexpected(token, column)),
                    };
                    expr = Expr::Field(Box::new(expr), name);
                }
                Some(Token::OpenBracket) => {
                    self.next += 1;
                    let (index, literal) = self.index_literal()?;
                    match self.take()? {
                        (Token::CloseBracket, _) => {}
                        (token, column) => return Err(unexpected(token, column)),
                    }
                    expr = Expr::Index(Box::new(expr), index, literal);
                }
                Some(Token::OpenParen) => {
                    let (token, column) = self.take()?;
                    return Err(unexpected(token, column));
                }
                _ => return Ok(expr),
            }
        }
    }

    fn index_literal(&mut self) -> Result<(IndexLiteral, String), PathError>
    {
        let (token, column) = self.take()?;
        let index = match token {
            Token::Integer(text) => IndexLiteral::Integer {
                magnitude: parse_index(text, column, false)?,
                negative: false,
            },
            Token::Other('-') => {
                let (next, next_column) = self.take()?;
                let Token::Integer(text) = next else {
                    return Err(unexpected(next, next_column));
                };
                let index = IndexLiteral::Integer {
                    magnitude: parse_index(text, next_column, true)?,
                    negative: true,
                };
                return Ok((index, format!("-{text}")));
            }
            Token::Name("true") => IndexLiteral::Bool(true),
            Token::Name("false") => IndexLiteral::Bool(false),
            Token::Quoted(text) => parse_quoted(text, column)?,
            _ => {
                return Err(PathError::syntax(format!(
                    "unexpected `{token}` at column {column}: expected an index or map key literal"
                )));
            }
        };
        Ok((index, token.to_string()))
    }

    fn primary(&mut self) -> Result<Expr, PathError>
    {
        match self.take()? {
            (Token::Name(name), _) => Ok(Expr::Variable(name.to_owned())),
            (Token::OpenParen, _) => {
                let expr = self.path()?;
                match self.take()? {
                    (Token::CloseParen, _) => Ok(expr),
                    (token, column) => Err(unexpected(token, column)),
                }
            }
            (token @ Token::Integer(_), column) => Err(PathError::syntax(format!(
                "unexpected `{token}` at column {column}: a path starts with a variable name"
            ))),
            (token, column) => Err(unexpected(token, column)),
        }
    }
}

/// An integer literal used as a positional index or a map key.
fn parse_index(text: &str, column: usize, negative: bool) -> Result<u128, PathError>
{
    let invalid = || PathError::syntax(format!("invalid index `{text}` at column {column}"));
    let (radix, digits) = match text.get(..2) {
        Some("0x") => (16, text.get(2..).ok_or_else(invalid)?),
        Some("0o") => (8, text.get(2..).ok_or_else(invalid)?),
        Some("0b") => (2, text.get(2..).ok_or_else(invalid)?),
        _ => (10, text),
    };
    let suffixless = if negative { None } else { digits.strip_suffix("usize") };
    let digits = suffixless.unwrap_or(digits);
    // No digit in any radix is `u` or `i`, so either starts another integer suffix.
    if let Some(suffix) = digits.find(['u', 'i']).and_then(|start| digits.get(start..)) {
        return Err(PathError::syntax(format!(
            "invalid index `{text}` at column {column}: an index is a usize, so `{suffix}` is not a valid suffix"
        )));
    }
    let digits: String = digits.chars().filter(|&ch| ch != '_').collect();
    // from_str_radix accepts a leading `+`; require digits only.
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_digit(radix)) {
        return Err(invalid());
    }
    let magnitude = u128::from_str_radix(&digits, radix).map_err(|_| invalid())?;
    if suffixless.is_some() && magnitude > u128::from(u64::MAX) {
        return Err(invalid());
    }
    Ok(magnitude)
}

/// Decode the quoted key without treating its contents as path tokens.
fn parse_quoted(text: &str, column: usize) -> Result<IndexLiteral, PathError>
{
    let invalid = || PathError::syntax(format!("invalid quoted map key at column {column}"));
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
            ch if !ch.is_control() => ch,
            _ => return Err(invalid()),
        };
        value.push(ch);
    }
    if text.starts_with('\'') {
        let mut chars = value.chars();
        match (chars.next(), chars.next()) {
            (Some(ch), None) => Ok(IndexLiteral::Char(ch)),
            _ => Err(invalid()),
        }
    } else {
        Ok(IndexLiteral::String(value))
    }
}

/// A tuple field index: plain decimal digits, as Rust requires after `.`.
fn parse_field_index(text: &str, column: usize) -> Result<u64, PathError>
{
    text.parse()
        .map_err(|_| PathError::syntax(format!("invalid field index `{text}` at column {column}")))
}

// ---- Tests ----
#[cfg(test)]
mod tests
{
    use super::super::{Expr, IndexLiteral, Path, PathError};

    fn parsed(text: &str) -> String
    {
        Path::parse(text)
            .unwrap_or_else(|error| panic!("{text}: {error}"))
            .to_string()
    }

    fn rejected(text: &str) -> String
    {
        Path::parse(text).expect_err(text).to_string()
    }

    #[test]
    fn parses_fields_indexes_and_dereferences()
    {
        assert_eq!(parsed("p"), "p");
        assert_eq!(parsed("p.inner.x"), "p.inner.x");
        assert_eq!(parsed("v[2]"), "v[2]");
        assert_eq!(parsed("*boxed"), "*boxed");
        assert_eq!(parsed("t.1"), "t.1");
        assert_eq!(parsed("t.0.1"), "t.0.1");
        assert_eq!(parsed("(*r).name"), "(*r).name");
        assert_eq!(parsed(" ( * r ) . name "), "(*r).name");
        assert_eq!(parsed("**pp"), "**pp");
        assert_eq!(parsed("*a.b[3]"), "*a.b[3]");
        assert_eq!(parsed("((v))[0]"), "v[0]");
        assert_eq!(parsed("grid[1][2]"), "grid[1][2]");
        assert_eq!(parsed("λ_1"), "λ_1");
    }

    #[test]
    fn a_qualified_name_is_one_root()
    {
        let path = Path::parse("app::config::LIMIT").unwrap();
        assert!(path.is_variable());
        assert_eq!(path.root(), "app::config::LIMIT");
        let path = Path::parse("app::TABLE[2]").unwrap();
        assert_eq!(path.root(), "app::TABLE");
        assert_eq!(path.to_string(), "app::TABLE[2]");
        assert_eq!(Path::parse("(*app::P).x").unwrap().root(), "app::P");
        assert_eq!(Path::parse("::app::LIMIT").unwrap().root(), "::app::LIMIT");
        let path = Path::parse("<app::Meters as app::Unit>::f::X.0").unwrap();
        assert_eq!(path.root(), "<app::Meters as app::Unit>::f::X");
        assert_eq!(path.to_string(), "<app::Meters as app::Unit>::f::X.0");
        assert_eq!(
            Path::parse("*<alloc::vec::Vec<_> as app::Unit>::f::P").unwrap().root(),
            "<alloc::vec::Vec<_> as app::Unit>::f::P"
        );
        assert_eq!(
            Path::parse("<fn() -> u8 as app::Unit>::f::X").unwrap().root(),
            "<fn() -> u8 as app::Unit>::f::X"
        );
        assert_eq!(
            rejected("<app::Meters>"),
            "unexpected `<` at column 1: operators are not supported"
        );
        assert_eq!(
            rejected("<app::Meters::X"),
            "unexpected `<` at column 1: operators are not supported"
        );
        assert_eq!(rejected("<a>::1"), "unexpected `<` at column 1: operators are not supported");
        assert_eq!(rejected("a < b"), "unexpected `<` at column 3: operators are not supported");
        assert_eq!(rejected("::"), "unexpected `:` at column 1");
        assert_eq!(rejected("app::"), "unexpected `:` at column 4");
        assert_eq!(rejected("app::1"), "unexpected `:` at column 4");
        assert_eq!(rejected("a:b"), "unexpected `:` at column 2");
        assert_eq!(rejected("s.a::b"), "unexpected `a::b` at column 3: a field name has no `::`");
        assert_eq!(
            rejected("app::S.x::y"),
            "unexpected `x::y` at column 8: a field name has no `::`"
        );
    }

    #[test]
    fn legacy_impl_names_are_root_segments()
    {
        let path = Path::parse("(*::app::{impl#123}::f::X).0").unwrap();
        assert_eq!(path.root(), "::app::{impl#123}::f::X");
        assert_eq!(path.to_string(), "(*::app::{impl#123}::f::X).0");
        assert_eq!(parsed("{impl#123}::f::X"), "{impl#123}::f::X");

        for text in [
            "app::{impl#}::f::X",
            "app::{impl#-1}::f::X",
            "app::{impl#１２}::f::X",
            "app::{impl#1::f::X",
            "app::{scope#1}::f::X",
            "app::{impl#1}suffix::f::X",
            "x.{impl#1}",
        ] {
            assert!(Path::parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn dereference_binds_looser_than_postfix_operators()
    {
        let path = Path::parse("*a.b").unwrap();
        assert!(matches!(&path.expr, Expr::Deref(inner) if matches!(**inner, Expr::Field(..))));
        let path = Path::parse("(*a).b").unwrap();
        assert!(matches!(&path.expr, Expr::Field(base, _) if matches!(**base, Expr::Deref(_))));
        assert_eq!(path.root(), "a");
        assert!(!path.is_variable());
        assert!(Path::parse("a").unwrap().is_variable());
    }

    #[test]
    fn rejects_function_calls()
    {
        for text in ["f()", "v.len()", "x.y(1)", "(*r).name()"] {
            assert!(
                rejected(text).contains("function calls are not supported"),
                "{text}: {}",
                rejected(text)
            );
        }
    }

    #[test]
    fn rejects_operators()
    {
        for text in ["a + b", "a-1", "!flag", "&x", "a == b", "v[1+1]", "-x", "a/2", "x?"] {
            let error = rejected(text);
            assert!(error.starts_with("unexpected `"), "{text}: {error}");
        }
        assert!(rejected("a + b").contains("operators are not supported"));
        assert!(rejected("&x").contains("operators are not supported"));
        assert_eq!(rejected("a + b"), "unexpected `+` at column 3: operators are not supported");
    }

    #[test]
    fn rejects_malformed_paths()
    {
        assert_eq!(rejected(""), "expected a variable name");
        assert_eq!(rejected("   "), "expected a variable name");
        assert_eq!(rejected("a."), "unexpected end of path");
        assert_eq!(rejected("a["), "unexpected end of path");
        assert_eq!(rejected("(a"), "unexpected end of path");
        assert_eq!(rejected("a b"), "unexpected `b` at column 3");
        assert_eq!(rejected("a)"), "unexpected `)` at column 2");
        assert_eq!(
            rejected("a[]"),
            "unexpected `]` at column 3: expected an index or map key literal"
        );
        assert_eq!(
            rejected("v[i]"),
            "unexpected `i` at column 3: expected an index or map key literal"
        );
        assert_eq!(
            rejected("0"),
            "unexpected `0` at column 1: a path starts with a variable name"
        );
        assert_eq!(rejected("a: :b"), "unexpected `:` at column 2");
        assert_eq!(rejected("a.*"), "unexpected `*` at column 3");
        assert!(rejected("v[999999999999999999999999999999999999999]").starts_with("invalid index"));
        assert_eq!(rejected("t.1x"), "invalid field index `1x` at column 3");
        assert_eq!(rejected("t.0x1"), "invalid field index `0x1` at column 3");
        assert!(rejected("1.0").contains("starts with a variable name"));
    }

    #[test]
    fn parses_index_literals_as_rust_does()
    {
        let index = |text: &str| match Path::parse(text).unwrap_or_else(|error| panic!("{text}: {error}")).expr {
            Expr::Index(
                _,
                IndexLiteral::Integer {
                    magnitude,
                    negative: false,
                },
                _,
            ) => magnitude,
            expr => panic!("{text}: {expr:?}"),
        };
        assert_eq!(index("v[1_000]"), 1000);
        assert_eq!(index("v[0x10]"), 16);
        assert_eq!(index("v[0xfF]"), 255);
        assert_eq!(index("v[0o17]"), 15);
        assert_eq!(index("v[0b101]"), 5);
        assert_eq!(index("v[0x_1]"), 1);
        assert_eq!(index("v[007]"), 7);
        assert_eq!(index("v[18446744073709551615]"), u128::from(u64::MAX));
        assert_eq!(index("v[1usize]"), 1);
        assert_eq!(index("v[0x1f_usize]"), 31);
        // Errors name the segment as written.
        assert_eq!(parsed("v[0x10]"), "v[0x10]");
        assert_eq!(parsed("v[1_000]"), "v[1_000]");
        for text in [
            "v[0x]",
            "v[0b2]",
            "v[0o8]",
            "v[1a]",
            "v[0x_]",
            "v[0X1]",
            "v[1u8]",
            "v[0xusize]",
            "v[1_usize_]",
        ] {
            assert!(rejected(text).starts_with("invalid index"), "{text}: {}", rejected(text));
        }
        assert_eq!(rejected("v[0xg]"), "invalid index `0xg` at column 3");
        assert_eq!(
            rejected("v[1u8]"),
            "invalid index `1u8` at column 3: an index is a usize, so `u8` is not a valid suffix"
        );
        assert_eq!(
            rejected("v[2i32]"),
            "invalid index `2i32` at column 3: an index is a usize, so `i32` is not a valid suffix"
        );
        assert!(rejected("v[0x10000000000000000usize]").starts_with("invalid index"));
    }

    #[test]
    fn rejects_deeply_nested_paths()
    {
        let deep = format!("{}x", "*".repeat(100_000));
        assert_eq!(rejected(&deep), "path is longer than 256 tokens");
        let nested = format!("{}x{}", "(".repeat(100), ")".repeat(100));
        assert_eq!(parsed(&nested), "x");
    }

    #[test]
    fn errors_name_their_segment()
    {
        let path = Path::parse("(*r).items[4]").unwrap();
        let Expr::Index(base, ..) = &path.expr else {
            panic!("{path:?}");
        };
        assert_eq!(PathError::at(&path.expr, "out").to_string(), "`(*r).items[4]`: out");
        assert_eq!(PathError::at(base, "missing").to_string(), "`(*r).items`: missing");
    }

    #[test]
    fn multibyte_text_next_to_delimiters_is_parsed_or_rejected_without_panicking()
    {
        // Every slice in the tokenizer is char-boundary checked: user text with multibyte
        // characters beside quotes, `::`, `<...>` and digits must come back as Ok or Err.
        assert_eq!(parsed("é::λ.ü"), "é::λ.ü");
        assert_eq!(parsed("m[\"日本\"]"), "m[\"日本\"]");
        assert!(rejected("1é").contains("column"));
        for text in [
            "\"é",
            "'é",
            "é::",
            "::é",
            "<é as λ>::ü",
            "<é",
            "v[0xé]",
            "v[1é]",
            "v[1uλ]",
            "m['é']",
            "λ->é",
        ] {
            let _ = Path::parse(text);
        }
    }
}
