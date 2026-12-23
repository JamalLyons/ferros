//! Rust token coloring for the Source pane.
//!
//! An in-house line tokenizer, with no syntax-highlighting crate. It marks comments, string
//! and character literals, keywords, numbers and lifetimes with theme roles. It does not
//! change the characters on the line. Block comments and strings (raw or not) carry their
//! state across lines, so a visible window stays correct when one of them started above it. Only that
//! window is turned into tokens; the lines above it are scanned for the carry alone.

use super::theme::Role;

/// Where a line ended, for the next line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Carry
{
    /// Ordinary code.
    Code,
    /// Inside a block comment, `depth` levels deep (`/*` opens one).
    Block
    {
        depth: u32
    },
    /// Inside a string (`"…"`, `b"…"`, `c"…"`) that runs onto the next line.
    Str,
    /// Inside a raw string closed by `"` and then `hashes` `#` characters.
    Raw
    {
        hashes: u8
    },
}

/// One colored range of a line, in byte offsets. Gaps are plain text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Token
{
    /// First byte of the range.
    pub start: usize,
    /// Byte after the last byte of the range.
    pub end: usize,
    /// What the range is.
    pub role: Role,
}

/// A place tokens are recorded, or ignored while scanning lines above the window.
trait Sink
{
    fn token(&mut self, start: usize, end: usize, role: Role);
}

impl Sink for Vec<Token>
{
    fn token(&mut self, start: usize, end: usize, role: Role)
    {
        if start < end {
            self.push(Token { start, end, role });
        }
    }
}

impl Sink for ()
{
    fn token(&mut self, _start: usize, _end: usize, _role: Role) {}
}

/// The colored ranges of `line`, and the carry into the next line.
#[must_use]
pub fn tokenize_line(line: &str, carry: Carry) -> (Vec<Token>, Carry)
{
    let mut tokens = Vec::new();
    let carry = scan(line, carry, &mut tokens);
    (tokens, carry)
}

/// The carry after `line`, without recording tokens.
#[must_use]
pub fn skip_line(line: &str, carry: Carry) -> Carry
{
    scan(line, carry, &mut ())
}

/// Tokens for each line of `window`. `before` is scanned only for the carry at the window's
/// first line (a block comment or raw string that started above the window).
#[must_use]
pub fn tokenize_window<'a>(
    before: impl IntoIterator<Item = &'a str>,
    window: impl IntoIterator<Item = &'a str>,
) -> Vec<Vec<Token>>
{
    let mut carry = Carry::Code;
    for line in before {
        carry = skip_line(line, carry);
    }
    let mut colored = Vec::new();
    for line in window {
        let (tokens, next) = tokenize_line(line, carry);
        colored.push(tokens);
        carry = next;
    }
    colored
}

/// How a span of a line ended.
enum Resume
{
    /// The rest of the line is `carry` (a block comment or raw string ran to the end).
    Done(Carry),
    /// Code resumes at this byte.
    At(usize),
}

fn scan(line: &str, carry: Carry, sink: &mut impl Sink) -> Carry
{
    match carry {
        Carry::Block { depth } => match scan_block(line, 0, depth, 0, sink) {
            Resume::Done(carry) => carry,
            Resume::At(at) => scan_code(line, at, sink),
        },
        Carry::Raw { hashes } => match scan_raw(line, 0, hashes, 0, sink) {
            Resume::Done(carry) => carry,
            Resume::At(at) => scan_code(line, at, sink),
        },
        Carry::Str => match scan_cooked(line, 0, 0, sink) {
            Resume::Done(carry) => carry,
            Resume::At(at) => scan_code(line, at, sink),
        },
        Carry::Code => scan_code(line, 0, sink),
    }
}

fn scan_code(line: &str, mut index: usize, sink: &mut impl Sink) -> Carry
{
    let bytes = line.as_bytes();
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'/') {
            sink.token(index, line.len(), Role::Comment);
            return Carry::Code;
        }
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            match scan_block(line, index + 2, 1, index, sink) {
                Resume::Done(carry) => return carry,
                Resume::At(at) => {
                    index = at;
                    continue;
                }
            }
        }
        if let Some(opened) = opened_literal(line, index) {
            match opened {
                Opened::Closed { end, role } => {
                    sink.token(index, end, role);
                    index = end;
                }
                Opened::Raw { hashes, content } => match scan_raw(line, content, hashes, index, sink) {
                    Resume::Done(carry) => return carry,
                    Resume::At(at) => index = at,
                },
                Opened::Cooked { content } => match scan_cooked(line, content, index, sink) {
                    Resume::Done(carry) => return carry,
                    Resume::At(at) => index = at,
                },
            }
            continue;
        }
        if bytes[index].is_ascii_digit() {
            index = scan_number(line, index, sink);
            continue;
        }
        if ident_start_at(line, index) {
            index = scan_ident(line, index, sink);
            continue;
        }
        index = bump(line, index);
    }
    Carry::Code
}

/// A literal starting at the byte `opened_literal` was asked about.
enum Opened
{
    /// A character literal or lifetime ending at `end` on this line.
    Closed
    {
        end: usize, role: Role
    },
    /// A raw string. `content` is the first byte after the opening quote; `"` then `hashes`
    /// `#` characters closes it, which may be on a later line.
    Raw
    {
        hashes: u8, content: usize
    },
    /// A string with escapes. `content` is the first byte after the opening quote; an unescaped
    /// `"` closes it, which may be on a later line.
    Cooked
    {
        content: usize
    },
}

/// A string, character, lifetime or raw string starting at `index`, when this byte starts one.
fn opened_literal(line: &str, index: usize) -> Option<Opened>
{
    let bytes = line.as_bytes();
    let mut cursor = index;
    if matches!(bytes.get(cursor), Some(&b'b' | &b'c')) {
        let next = bytes.get(cursor + 1).copied();
        if bytes[cursor] == b'b' && next == Some(b'\'') {
            let end = char_literal_end(line, cursor + 1)?;
            return Some(Opened::Closed { end, role: Role::String });
        }
        if matches!(next, Some(b'"' | b'r')) {
            cursor += 1;
        } else {
            return None;
        }
    }
    if bytes.get(cursor) == Some(&b'r') {
        return opened_raw(bytes, cursor);
    }
    if bytes.get(cursor) == Some(&b'"') {
        return Some(Opened::Cooked { content: cursor + 1 });
    }
    if bytes.get(cursor) == Some(&b'\'') {
        if let Some(end) = char_literal_end(line, cursor) {
            return Some(Opened::Closed { end, role: Role::String });
        }
        let end = lifetime_end(line, cursor)?;
        return Some(Opened::Closed {
            end,
            role: Role::Lifetime,
        });
    }
    None
}

/// A raw string whose `r` is at `r_at`: `r`, then `#`s, then `"`.
fn opened_raw(bytes: &[u8], r_at: usize) -> Option<Opened>
{
    let mut cursor = r_at + 1;
    let mut hashes: u32 = 0;
    while bytes.get(cursor) == Some(&b'#') {
        hashes += 1;
        cursor += 1;
        if hashes > u32::from(u8::MAX) {
            return None;
        }
    }
    if bytes.get(cursor) != Some(&b'"') {
        return None;
    }
    Some(Opened::Raw {
        hashes: u8::try_from(hashes).ok()?,
        content: cursor + 1,
    })
}

fn scan_raw(line: &str, from: usize, hashes: u8, token_start: usize, sink: &mut impl Sink) -> Resume
{
    if let Some(end) = find_raw_end(line, from, hashes) {
        sink.token(token_start, end, Role::String);
        Resume::At(end)
    } else {
        sink.token(token_start, line.len(), Role::String);
        Resume::Done(Carry::Raw { hashes })
    }
}

fn find_raw_end(line: &str, from: usize, hashes: u8) -> Option<usize>
{
    let bytes = line.as_bytes();
    let need = usize::from(hashes);
    let mut index = from;
    while index < bytes.len() {
        if bytes[index] == b'"' {
            let marks = index + 1;
            if bytes
                .get(marks..marks + need)
                .is_some_and(|tail| tail.iter().all(|byte| *byte == b'#'))
            {
                return Some(marks + need);
            }
        }
        index = bump(line, index);
    }
    None
}

fn scan_cooked(line: &str, from: usize, token_start: usize, sink: &mut impl Sink) -> Resume
{
    if let Some(end) = cooked_string_end(line, from) {
        sink.token(token_start, end, Role::String);
        Resume::At(end)
    } else {
        sink.token(token_start, line.len(), Role::String);
        Resume::Done(Carry::Str)
    }
}

/// The byte after the closing `"` of a string whose content starts at `from`, when it closes
/// on this line. A `\` at the end of the line escapes the newline, so the string goes on.
fn cooked_string_end(line: &str, from: usize) -> Option<usize>
{
    let bytes = line.as_bytes();
    let mut index = from;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 1;
            if index < bytes.len() {
                index = bump(line, index);
            }
            continue;
        }
        if bytes[index] == b'"' {
            return Some(index + 1);
        }
        index = bump(line, index);
    }
    None
}

/// The byte after a character literal that starts at `open` (`'`), when it is one.
fn char_literal_end(line: &str, open: usize) -> Option<usize>
{
    let bytes = line.as_bytes();
    let mut index = open + 1;
    if index >= bytes.len() || bytes[index] == b'\'' || bytes[index] == b'\n' {
        return None;
    }
    if bytes[index] == b'\\' {
        index = skip_escape(line, index)?;
    } else {
        index = bump(line, index);
    }
    if bytes.get(index) == Some(&b'\'') {
        Some(index + 1)
    } else {
        None
    }
}

fn skip_escape(line: &str, slash: usize) -> Option<usize>
{
    let bytes = line.as_bytes();
    match bytes.get(slash + 1)? {
        b'n' | b'r' | b't' | b'0' | b'\\' | b'\'' | b'"' | b'\n' => Some(slash + 2),
        b'x' if bytes.get(slash + 2).is_some_and(u8::is_ascii_hexdigit)
            && bytes.get(slash + 3).is_some_and(u8::is_ascii_hexdigit) =>
        {
            Some(slash + 4)
        }
        b'u' if bytes.get(slash + 2) == Some(&b'{') => {
            let mut index = slash + 3;
            let mut digits = 0;
            while bytes.get(index).is_some_and(u8::is_ascii_hexdigit) && digits < 6 {
                index += 1;
                digits += 1;
            }
            if digits >= 1 && bytes.get(index) == Some(&b'}') {
                Some(index + 1)
            } else {
                None
            }
        }
        _ => None,
    }
}

fn lifetime_end(line: &str, open: usize) -> Option<usize>
{
    let end = ident_end(line, open + 1);
    if end > open + 1 { Some(end) } else { None }
}

fn scan_block(line: &str, mut index: usize, mut depth: u32, token_start: usize, sink: &mut impl Sink) -> Resume
{
    let bytes = line.as_bytes();
    while index < bytes.len() {
        if bytes[index] == b'/' && bytes.get(index + 1) == Some(&b'*') {
            depth = depth.saturating_add(1);
            index += 2;
            continue;
        }
        if bytes[index] == b'*' && bytes.get(index + 1) == Some(&b'/') {
            index += 2;
            depth = depth.saturating_sub(1);
            if depth == 0 {
                sink.token(token_start, index, Role::Comment);
                return Resume::At(index);
            }
            continue;
        }
        index = bump(line, index);
    }
    sink.token(token_start, line.len(), Role::Comment);
    Resume::Done(Carry::Block { depth })
}

fn scan_number(line: &str, start: usize, sink: &mut impl Sink) -> usize
{
    let bytes = line.as_bytes();
    let mut index = start + 1;
    if bytes[start] == b'0'
        && let Some(marker) = bytes.get(start + 1).copied()
        && matches!(marker, b'x' | b'X' | b'o' | b'O' | b'b' | b'B')
    {
        index = start + 2;
        let digit = match marker {
            b'x' | b'X' => u8::is_ascii_hexdigit,
            b'b' | b'B' => |byte: &u8| matches!(byte, b'0' | b'1'),
            _ => |byte: &u8| byte.is_ascii_digit() && *byte < b'8',
        };
        while bytes.get(index).is_some_and(|byte| *byte == b'_' || digit(byte)) {
            index += 1;
        }
    } else {
        index = consume_digits(bytes, index);
        if bytes.get(index) == Some(&b'.') && bytes.get(index + 1).is_some_and(u8::is_ascii_digit) {
            index = consume_digits(bytes, index + 1);
        }
        if matches!(bytes.get(index), Some(b'e' | b'E')) {
            let mut exponent = index + 1;
            if matches!(bytes.get(exponent), Some(b'+' | b'-')) {
                exponent += 1;
            }
            if bytes.get(exponent).is_some_and(u8::is_ascii_digit) {
                index = consume_digits(bytes, exponent);
            }
        }
    }
    if ident_start_at(line, index) {
        index = ident_end(line, index);
    }
    sink.token(start, index, Role::Number);
    index
}

fn consume_digits(bytes: &[u8], mut index: usize) -> usize
{
    while bytes.get(index).is_some_and(|byte| byte.is_ascii_digit() || *byte == b'_') {
        index += 1;
    }
    index
}

fn scan_ident(line: &str, start: usize, sink: &mut impl Sink) -> usize
{
    let bytes = line.as_bytes();
    if bytes[start] == b'r' && bytes.get(start + 1) == Some(&b'#') && ident_start_at(line, start + 2) {
        // `r#fn` is an identifier, not the keyword `fn`.
        return ident_end(line, start + 2);
    }
    let end = ident_end(line, start);
    // The scanner only stops on char boundaries, so `get` always finds the identifier.
    if line.get(start..end).is_some_and(is_keyword) {
        sink.token(start, end, Role::Keyword);
    }
    end
}

fn ident_start_at(line: &str, index: usize) -> bool
{
    line.get(index..)
        .and_then(|rest| rest.chars().next())
        .is_some_and(|ch| ch == '_' || ch.is_alphabetic())
}

fn ident_end(line: &str, index: usize) -> usize
{
    let mut end = index;
    for ch in line.get(index..).unwrap_or_default().chars() {
        if ch != '_' && !ch.is_alphanumeric() {
            break;
        }
        end += ch.len_utf8();
    }
    end
}

fn bump(line: &str, index: usize) -> usize
{
    match line.as_bytes().get(index) {
        Some(byte) if *byte < 128 => index + 1,
        Some(_) => {
            index
                + line
                    .get(index..)
                    .and_then(|rest| rest.chars().next())
                    .map_or(1, char::len_utf8)
        }

        None => index,
    }
}

fn is_keyword(ident: &str) -> bool
{
    matches!(
        ident,
        "as" | "async"
            | "await"
            | "break"
            | "const"
            | "continue"
            | "crate"
            | "dyn"
            | "else"
            | "enum"
            | "extern"
            | "false"
            | "fn"
            | "for"
            | "gen"
            | "if"
            | "impl"
            | "in"
            | "let"
            | "loop"
            | "match"
            | "mod"
            | "move"
            | "mut"
            | "pub"
            | "ref"
            | "return"
            | "self"
            | "Self"
            | "static"
            | "struct"
            | "super"
            | "trait"
            | "true"
            | "try"
            | "type"
            | "unsafe"
            | "union"
            | "use"
            | "where"
            | "while"
    )
}

#[cfg(test)]
mod tests
{
    use std::time::{Duration, Instant};

    use super::*;

    fn texts<'a>(line: &'a str, tokens: &[Token]) -> Vec<(&'a str, Role)>
    {
        tokens
            .iter()
            .map(|token| (&line[token.start..token.end], token.role))
            .collect()
    }

    #[test]
    fn non_ascii_identifiers_and_literals_tokenize_whole()
    {
        let line = "let 日本 = \"é\"; fn ünï() {} // ü";
        let (tokens, carry) = tokenize_line(line, Carry::Code);
        assert_eq!(carry, Carry::Code);
        assert_eq!(
            texts(line, &tokens),
            vec![
                ("let", Role::Keyword),
                ("\"é\"", Role::String),
                ("fn", Role::Keyword),
                ("// ü", Role::Comment),
            ]
        );
        let line = "r#日 é_fn";
        let (tokens, _) = tokenize_line(line, Carry::Code);
        assert!(texts(line, &tokens).is_empty(), "{tokens:?}");
    }

    #[test]
    fn scanner_helpers_take_an_offset_inside_a_char()
    {
        // Offset 1 is inside `é`: nothing starts there, and a bump leaves it.
        assert!(!ident_start_at("é", 1));
        assert!(ident_start_at("xé", 1));
        assert!(!ident_start_at("é", 9));
        assert_eq!(bump("é", 1), 2);
        assert_eq!(bump("é日", 0), "é".len());
        assert_eq!(bump("é日", 2), "é日".len());
        assert_eq!(bump("é", 2), 2);
        assert_eq!(ident_end("é日 x", 0), "é日".len());
        assert_eq!(ident_end("é", 1), 1);
    }

    #[test]
    fn nested_block_comments_close_at_the_matching_depth()
    {
        let line = "/* a /* b */ a */ let y = 1;";
        let (tokens, carry) = tokenize_line(line, Carry::Code);
        assert_eq!(carry, Carry::Code);
        assert_eq!(
            texts(line, &tokens),
            vec![
                ("/* a /* b */ a */", Role::Comment),
                ("let", Role::Keyword),
                ("1", Role::Number),
            ]
        );
    }

    #[test]
    fn a_block_comment_above_the_window_still_colors_the_visible_lines()
    {
        let before = ["fn main() {", "/* outer /* inner"];
        let window = ["still", "*/ outer */ let x = 3; // tail"];
        let colored = tokenize_window(before, window);
        assert_eq!(texts(window[0], &colored[0]), vec![("still", Role::Comment)]);
        assert_eq!(
            texts(window[1], &colored[1]),
            vec![
                ("*/ outer */", Role::Comment),
                ("let", Role::Keyword),
                ("3", Role::Number),
                ("// tail", Role::Comment),
            ]
        );
    }

    #[test]
    fn raw_strings_ignore_quotes_until_their_hashes()
    {
        let line = "let s = r#\"a \" quote\"#;";
        let (tokens, carry) = tokenize_line(line, Carry::Code);
        assert_eq!(carry, Carry::Code);
        assert_eq!(
            texts(line, &tokens),
            vec![("let", Role::Keyword), ("r#\"a \" quote\"#", Role::String)]
        );
    }

    #[test]
    fn a_raw_string_carries_across_lines_until_its_closer()
    {
        let before = ["fn main() {", "    let s = r##\"one"];
        let window = ["\"# still", "two\"##;", "    let n = 1;"];
        let colored = tokenize_window(before, window);
        assert_eq!(colored.len(), window.len());
        assert_eq!(texts(window[0], &colored[0]), vec![("\"# still", Role::String)]);
        assert_eq!(texts(window[1], &colored[1]), vec![("two\"##", Role::String)]);
        assert_eq!(
            texts(window[2], &colored[2]),
            vec![("let", Role::Keyword), ("1", Role::Number)]
        );
    }

    #[test]
    fn a_quoted_character_is_not_a_lifetime()
    {
        let line = "fn f<'a>(c: char) { let c = 'a'; let n = '\\n'; let q = '\\''; }";
        let (tokens, carry) = tokenize_line(line, Carry::Code);
        assert_eq!(carry, Carry::Code);
        let got = texts(line, &tokens);
        assert!(got.contains(&("fn", Role::Keyword)));
        assert!(got.contains(&("'a", Role::Lifetime)), "{got:?}");
        assert!(got.contains(&("'a'", Role::String)), "{got:?}");
        assert!(got.contains(&("'\\n'", Role::String)), "{got:?}");
        assert!(got.contains(&("'\\''", Role::String)), "{got:?}");
        assert!(!got.iter().any(|(text, role)| *text == "'a'" && *role == Role::Lifetime));

        let bare = "value: &'a";
        let (tokens, _) = tokenize_line(bare, Carry::Code);
        assert_eq!(texts(bare, &tokens), vec![("'a", Role::Lifetime)]);
    }

    #[test]
    fn strings_and_line_comments_do_not_swallow_each_other()
    {
        let line = r#"let s = "a\"b // not"; // hi"#;
        let (tokens, carry) = tokenize_line(line, Carry::Code);
        assert_eq!(carry, Carry::Code);
        assert_eq!(
            texts(line, &tokens),
            vec![
                ("let", Role::Keyword),
                ("\"a\\\"b // not\"", Role::String),
                ("// hi", Role::Comment),
            ]
        );
    }

    #[test]
    fn a_raw_identifier_is_not_a_keyword_and_numbers_keep_their_suffix()
    {
        let line = "let r#fn = 0x1f + 1.5e-2 + 42usize + 0b1010;";
        let (tokens, _) = tokenize_line(line, Carry::Code);
        assert_eq!(
            texts(line, &tokens),
            vec![
                ("let", Role::Keyword),
                ("0x1f", Role::Number),
                ("1.5e-2", Role::Number),
                ("42usize", Role::Number),
                ("0b1010", Role::Number),
            ]
        );
        let (letter, _) = tokenize_line("letter iffy", Carry::Code);
        assert_eq!(letter, []);
    }

    #[test]
    fn byte_and_c_string_prefixes_are_part_of_the_literal()
    {
        let line = r##"b'a' b"hi" br#"x"# c"y""##;
        let (tokens, carry) = tokenize_line(line, Carry::Code);
        assert_eq!(carry, Carry::Code);
        assert_eq!(
            texts(line, &tokens),
            vec![
                ("b'a'", Role::String),
                ("b\"hi\"", Role::String),
                ("br#\"x\"#", Role::String),
                ("c\"y\"", Role::String)
            ]
        );
    }

    #[test]
    fn a_string_carries_across_lines_until_its_unescaped_quote()
    {
        let before = ["fn main() {", "    let s = \"one \\"];
        let window = ["    two /* not a comment", "    three\";", "    let n = 1;"];
        let colored = tokenize_window(before, window);
        assert_eq!(
            texts(window[0], &colored[0]),
            vec![("    two /* not a comment", Role::String)]
        );
        assert_eq!(texts(window[1], &colored[1]), vec![("    three\"", Role::String)]);
        assert_eq!(
            texts(window[2], &colored[2]),
            vec![("let", Role::Keyword), ("1", Role::Number)]
        );
        let (_, carry) = tokenize_line("let s = b\"x\\\\\";", Carry::Code);
        assert_eq!(carry, Carry::Code, "an escaped backslash does not escape the closing quote");
    }

    #[test]
    fn tokenizing_a_visible_window_of_a_long_file_stays_cheap()
    {
        let lines: Vec<String> = (0..5_000)
            .map(|index| format!("fn line_{index}() {{ let value = {index}; }} // note"))
            .collect();
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (before, window) = refs.split_at(4_960);
        // The design target is 1 ms. The bound is looser, and a try over it is repeated for a
        // while, so a machine other agents keep busy does not fail the test; work that grew
        // too large never gets under the bound.
        let bound = Duration::from_millis(50);
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut best = Duration::MAX;
        while best >= bound && Instant::now() < deadline {
            let started = Instant::now();
            let colored = std::hint::black_box(tokenize_window(before.iter().copied(), window.iter().copied()));
            best = best.min(started.elapsed());
            assert_eq!(colored.len(), window.len());
            assert!(
                colored
                    .iter()
                    .any(|tokens| tokens.iter().any(|token| token.role == Role::Keyword))
            );
        }
        assert!(best < bound, "the best try took {best:?}; target is under 1 ms");
    }
}
