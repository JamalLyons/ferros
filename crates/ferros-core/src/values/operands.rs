//! The operands on a stopped source line: the substrings of `let d = c.limits.max -
//! c.limits.min;` that a `print` path can evaluate, so a stop can show both sides of a
//! failed subtraction without the agent asking for each.
//!
//! [`candidates`] scans the line with a small tokenizer that knows Rust's surface syntax
//! (string, char and raw string literals, lifetimes, numbers, comments) and returns the
//! longest runs matching the subset of the [`Path`] grammar a source line can contain: an
//! identifier or `::` name, then `.field`, `.0` or `[literal]` segments, after any prefix
//! `*`. A run ends before a `(` or `!` (a call or macro): the method name is dropped, its
//! receiver kept, and a bare function or macro name is no operand. Keywords are not
//! names, a `*` after an operand is multiplication, and every run must also pass
//! [`Path::parse`], so the session evaluates exactly what `print` would. Runs are
//! deduplicated and kept in source order; the session evaluates at most
//! [`MAX_OPERANDS`] whose root names a variable.
//!
//! Nothing here reads the target: evaluation is the read-only path evaluator.

use super::format::FormattedValue;
use super::path::{Path, PathError};

/// The most operands one source line yields.
pub const MAX_OPERANDS: usize = 6;

/// The most candidate runs scanned from one line; longer lines are generated code.
const MAX_CANDIDATES: usize = 32;

/// One operand on a source line and its value in the frame's scope.
#[derive(Debug, Clone)]
pub struct SourceOperand
{
    /// The path as written on the line, reparsed.
    pub path: Path,
    /// The rendered value, or why the path could not be evaluated.
    pub value: Result<FormattedValue, PathError>,
}

/// Rust's strict and reserved keywords that cannot name a variable. `self` is a variable.
const KEYWORDS: &[&str] = &[
    "as", "async", "await", "box", "break", "const", "continue", "crate", "dyn", "else", "enum", "extern", "false", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "Self", "static",
    "struct", "super", "trait", "true", "type", "union", "unsafe", "use", "where", "while", "yield",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok<'a>
{
    /// An identifier or keyword.
    Ident(&'a str),
    /// A number literal.
    Number(&'a str),
    /// A string or char literal, as written.
    Literal(&'a str),
    /// One punctuation character, `::` as `':'`.
    Punct(char),
    /// `::`.
    PathSep,
}

/// Tokens of `line` with their byte spans. Whitespace, lifetimes and a trailing `//`
/// comment are dropped. An unterminated literal ends the scan.
fn tokenize(line: &str) -> Vec<(Tok<'_>, usize, usize)>
{
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        let ch = tail(line, i).chars().next().unwrap_or(' ');
        let len = ch.len_utf8();
        if ch.is_whitespace() {
            i += len;
            continue;
        }
        if tail(line, i).starts_with("//") {
            break;
        }
        if tail(line, i).starts_with("/*") {
            match tail(line, i + 2).find("*/") {
                Some(end) => i += 2 + end + 2,
                None => break,
            }
            continue;
        }
        if let Some(end) = raw_string_end(line, i) {
            tokens.push((Tok::Literal(span(line, start, end)), start, end));
            i = end;
            continue;
        }
        if ch == '"' || (ch == 'b' && bytes.get(i + 1) == Some(&b'"')) {
            let open = if ch == 'b' { i + 1 } else { i };
            let Some(end) = quoted_end(line, open, '"') else {
                break;
            };
            tokens.push((Tok::Literal(span(line, start, end)), start, end));
            i = end;
            continue;
        }
        if ch == '\'' || (ch == 'b' && bytes.get(i + 1) == Some(&b'\'')) {
            let open = if ch == 'b' { i + 1 } else { i };
            match char_literal_end(line, open) {
                Some(end) => {
                    tokens.push((Tok::Literal(span(line, start, end)), start, end));
                    i = end;
                }
                // A lifetime or label: skip the quote and its name.
                None => i = ident_end(line, open + 1),
            }
            continue;
        }
        if ch.is_ascii_digit() {
            let end = number_end(line, i);
            tokens.push((Tok::Number(span(line, start, end)), start, end));
            i = end;
            continue;
        }
        if ch == '_' || ch.is_alphabetic() {
            let end = ident_end(line, i);
            tokens.push((Tok::Ident(span(line, start, end)), start, end));
            i = end;
            continue;
        }
        if tail(line, i).starts_with("::") {
            tokens.push((Tok::PathSep, start, i + 2));
            i += 2;
            continue;
        }
        tokens.push((Tok::Punct(ch), start, i + len));
        i += len;
    }
    tokens
}

/// `line` from byte `start`; the scanner only splits at character boundaries.
fn tail(line: &str, start: usize) -> &str
{
    line.get(start..).unwrap_or_default()
}

/// `line[start..end]`; the scanner only splits at character boundaries.
fn span(line: &str, start: usize, end: usize) -> &str
{
    line.get(start..end).unwrap_or_default()
}

fn ident_end(line: &str, start: usize) -> usize
{
    tail(line, start)
        .char_indices()
        .find(|&(_, ch)| !(ch == '_' || ch.is_alphanumeric()))
        .map_or(line.len(), |(offset, _)| start + offset)
}

/// A number literal's end: word characters, and a fractional part or exponent sign.
fn number_end(line: &str, start: usize) -> usize
{
    let bytes = line.as_bytes();
    let mut i = ident_end(line, start);
    // `1.5`, but not `1..2` or `t.0.1` (handled by the caller as a field index).
    if bytes.get(i) == Some(&b'.') && bytes.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i = ident_end(line, i + 1);
    }
    if matches!(bytes.get(i), Some(b'+' | b'-')) && matches!(bytes.get(i - 1), Some(b'e' | b'E')) {
        let hex = tail(line, start).starts_with("0x");
        if !hex {
            i = ident_end(line, i + 1);
        }
    }
    i
}

/// The end of a quoted literal whose opening `quote` is at `open`.
fn quoted_end(line: &str, open: usize, quote: char) -> Option<usize>
{
    let mut escaped = false;
    for (offset, ch) in tail(line, open + 1).char_indices() {
        if !escaped && ch == quote {
            return Some(open + 1 + offset + ch.len_utf8());
        }
        escaped = !escaped && ch == '\\';
    }
    None
}

/// The end of a char literal opening at `open`, or `None` for a lifetime.
fn char_literal_end(line: &str, open: usize) -> Option<usize>
{
    let rest = tail(line, open + 1);
    let mut chars = rest.char_indices();
    let (_, first) = chars.next()?;
    if first == '\\' {
        return quoted_end(line, open, '\'');
    }
    let (offset, next) = chars.next()?;
    (next == '\'').then_some(open + 1 + offset + 1)
}

/// The end of a raw string `r"…"`, `r#"…"#` or `br#"…"#` starting at `start`.
fn raw_string_end(line: &str, start: usize) -> Option<usize>
{
    let rest = tail(line, start);
    let rest = rest.strip_prefix('b').unwrap_or(rest);
    let rest = rest.strip_prefix('r')?;
    let hashes = rest.bytes().take_while(|&b| b == b'#').count();
    if rest.as_bytes().get(hashes) != Some(&b'"') {
        return None;
    }
    let body_start = line.len() - rest.len() + hashes + 1;
    let closing = format!("\"{}", "#".repeat(hashes));
    // Prefixes such as `br` and `r` must start a token, not end an identifier.
    if start > 0
        && span(line, 0, start)
            .chars()
            .next_back()
            .is_some_and(|ch| ch == '_' || ch.is_alphanumeric())
    {
        return None;
    }
    let end = tail(line, body_start).find(&closing)?;
    Some(body_start + end + closing.len())
}

/// Whether a token ends an operand, so a following `*` is multiplication.
fn ends_operand(token: Option<&Tok<'_>>) -> bool
{
    match token {
        Some(Tok::Ident(name)) => !KEYWORDS.contains(name) || matches!(*name, "self" | "true" | "false"),
        Some(Tok::Number(_) | Tok::Literal(_) | Tok::Punct(')' | ']' | '}' | '?')) => true,
        _ => false,
    }
}

/// The path-like runs on `line`, in source order without repeats, each the text
/// [`Path::parse`] accepted.
pub(crate) fn candidates(line: &str) -> Vec<Path>
{
    let tokens = tokenize(line);
    let mut found: Vec<Path> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    let mut i = 0;
    while i < tokens.len() && found.len() < MAX_CANDIDATES {
        if let Some(end) = type_end(&tokens, i) {
            i = end;
            continue;
        }
        let Some((end, run)) = run_at(&tokens, i) else {
            i += 1;
            continue;
        };
        if let Some((from, to)) = run
            && let Ok(path) = Path::parse(span(line, from, to))
        {
            let text = path.to_string();
            if !seen.contains(&text) {
                seen.push(text);
                found.push(path);
            }
        }
        i = end.max(i + 1);
    }
    found
}

/// The run starting at token `i`: the index after its last token, and its byte span
/// when it is an operand. `None` when no run starts here.
fn run_at(tokens: &[(Tok<'_>, usize, usize)], i: usize) -> Option<(usize, Option<(usize, usize)>)>
{
    let mut j = i;
    // Prefix `*`s, only where an operand cannot precede them.
    while matches!(tokens.get(j), Some((Tok::Punct('*'), ..))) {
        j += 1;
    }
    if j > i && i > 0 && ends_operand(tokens.get(i - 1).map(|(tok, ..)| tok)) {
        return None;
    }
    let Some(&(Tok::Ident(name), _, mut to)) = tokens.get(j) else {
        return None;
    };
    let after_dot = i > 0 && matches!(tokens[i - 1].0, Tok::Punct('.'));
    if KEYWORDS.contains(&name) || after_dot {
        // A keyword, or a field of something that is not an operand (`f().x`).
        return Some((j + 1, None));
    }
    let start = tokens[i].1;
    j += 1;
    // `a::b::c`.
    while let (Some((Tok::PathSep, ..)), Some(&(Tok::Ident(segment), _, end))) = (tokens.get(j), tokens.get(j + 1)) {
        if KEYWORDS.contains(&segment) {
            break;
        }
        to = end;
        j += 2;
    }
    // A call, macro or turbofish on the name itself: no operand; scan its arguments.
    if is_call_or_macro(tokens, j) {
        return Some((j, None));
    }
    loop {
        match (tokens.get(j), tokens.get(j + 1)) {
            (Some((Tok::Punct('.'), ..)), Some(&(Tok::Ident(field), _, end))) => {
                if KEYWORDS.contains(&field) || is_call_or_macro(tokens, j + 2) {
                    // `.await`, or a method call: the receiver is the operand.
                    break;
                }
                to = end;
                j += 2;
            }
            (Some((Tok::Punct('.'), ..)), Some(&(Tok::Number(index), _, end))) => {
                // `t.0`, or `t.0.1` tokenized as the float `0.1`.
                if !index.bytes().all(|b| b.is_ascii_digit() || b == b'.') || index.ends_with('.') {
                    break;
                }
                to = end;
                j += 2;
            }
            (Some((Tok::Punct('['), ..)), Some(&(Tok::Number(_) | Tok::Literal(_) | Tok::Ident("true" | "false"), ..))) => {
                let close = j + 2;
                let close = match tokens.get(close) {
                    Some((Tok::Punct(']'), ..)) => close,
                    _ => break,
                };
                to = tokens[close].2;
                j = close + 1;
            }
            (Some((Tok::Punct('['), ..)), Some((Tok::Punct('-'), ..))) => {
                let close = j + 3;
                match (tokens.get(j + 2), tokens.get(close)) {
                    (Some((Tok::Number(_), ..)), Some((Tok::Punct(']'), _, end))) => {
                        to = *end;
                        j = close + 1;
                    }
                    _ => break,
                }
            }
            _ => break,
        }
    }
    Some((j, Some((start, to))))
}

/// The index after a type that starts at or after token `i` and is no operand: the
/// generic arguments of a turbofish (`::<u8>`) and the type after `as`.
fn type_end(tokens: &[(Tok<'_>, usize, usize)], i: usize) -> Option<usize>
{
    match (tokens.get(i), tokens.get(i + 1)) {
        (Some((Tok::PathSep, ..)), Some((Tok::Punct('<'), ..))) => {
            let mut depth = 0_usize;
            for (offset, (token, ..)) in tokens[i + 1..].iter().enumerate() {
                match token {
                    Tok::Punct('<') => depth += 1,
                    Tok::Punct('>') => {
                        depth -= 1;
                        if depth == 0 {
                            return Some(i + 1 + offset + 1);
                        }
                    }
                    _ => {}
                }
            }
            Some(tokens.len())
        }
        (Some((Tok::Ident("as"), ..)), Some((Tok::Ident(_), ..))) => {
            let mut j = i + 2;
            while let (Some((Tok::PathSep, ..)), Some((Tok::Ident(_), ..))) = (tokens.get(j), tokens.get(j + 1)) {
                j += 2;
            }
            Some(j)
        }
        _ => None,
    }
}

/// Whether token `j` opens a call, a macro invocation (`!` not part of `!=`) or a
/// turbofish (`::<`).
fn is_call_or_macro(tokens: &[(Tok<'_>, usize, usize)], j: usize) -> bool
{
    match tokens.get(j) {
        Some((Tok::Punct('('), ..)) => true,
        Some((Tok::Punct('!'), _, end)) => !matches!(tokens.get(j + 1), Some((Tok::Punct('='), start, _)) if start == end),
        Some((Tok::PathSep, ..)) => matches!(tokens.get(j + 1), Some((Tok::Punct('<'), ..))),
        _ => false,
    }
}

#[cfg(test)]
mod tests
{
    use super::candidates;

    fn texts(line: &str) -> Vec<String>
    {
        candidates(line).iter().map(ToString::to_string).collect()
    }

    #[test]
    fn subtraction_yields_both_sides()
    {
        assert_eq!(
            texts("    let diff = c.limits.max - c.limits.min;"),
            ["diff", "c.limits.max", "c.limits.min"]
        );
        assert_eq!(texts("a.b - c.d"), ["a.b", "c.d"]);
    }

    #[test]
    fn shadowed_names_appear_once()
    {
        assert_eq!(texts("let x = x + x * 2;"), ["x"]);
        assert_eq!(texts("let x = x.len + x.len;"), ["x", "x.len"]);
    }

    #[test]
    fn calls_stop_at_the_parenthesis()
    {
        assert_eq!(texts("let n = v.len() + w.items.iter().count();"), ["n", "v", "w.items"]);
        assert_eq!(texts("compute(a.b, *p)"), ["a.b", "*p"]);
        assert_eq!(texts("Vec::new()"), Vec::<String>::new());
        assert_eq!(texts("s.parse::<u8>()"), ["s"]);
        assert_eq!(texts("make().field"), Vec::<String>::new());
        assert_eq!(texts("fut.await"), ["fut"]);
    }

    #[test]
    fn macros_yield_nothing_but_their_operands()
    {
        assert_eq!(texts(r#"panic!("boom {value} {}", 7);"#), Vec::<String>::new());
        assert_eq!(texts("unreachable!()"), Vec::<String>::new());
        assert_eq!(texts(r##"println!(r#"a.b "x" {}"#, 'c');"##), Vec::<String>::new());
        assert_eq!(texts("assert_eq!(a.b, c[0]);"), ["a.b", "c[0]"]);
        assert_eq!(texts("if a != b { return; }"), ["a", "b"]);
    }

    #[test]
    fn index_literals_are_part_of_the_path()
    {
        assert_eq!(
            texts("v[2] + grid[1][0] + m[\"key\"] + k['c'] + s[-1] + f[true]"),
            ["v[2]", "grid[1][0]", "m[\"key\"]", "k['c']", "s[-1]", "f[true]"]
        );
        assert_eq!(texts("v[i] + w[0..2]"), ["v", "i", "w"]);
        assert_eq!(texts("t.0 + u.1.2"), ["t.0", "u.1.2"]);
    }

    #[test]
    fn prefix_star_is_a_dereference_and_infix_star_multiplies()
    {
        assert_eq!(texts("let y = *p.q * r;"), ["y", "*p.q", "r"]);
        assert_eq!(texts("**rr"), ["**rr"]);
    }

    #[test]
    fn keywords_literals_lifetimes_and_comments_are_skipped()
    {
        assert_eq!(
            texts("for item in &mut self.items { let s: &'a str = \"x.y\"; } // z.w"),
            ["item", "self.items", "s", "str"]
        );
        assert_eq!(texts("1.5e-3 + 0x1f + 2_u8 as u32 + n as std::os::raw::c_int"), ["n"]);
        assert_eq!(texts("config::LIMIT - total"), ["config::LIMIT", "total"]);
        assert_eq!(texts(""), Vec::<String>::new());
    }
}
