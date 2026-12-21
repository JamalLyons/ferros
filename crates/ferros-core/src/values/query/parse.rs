//! Split query text into its path and stages and parse each stage.

use super::{Filter, Query, QueryError, RelPath, Stage};
use crate::values::condition::{Literal, parse_literal, split_operator};
use crate::values::path::{Path, PathError};

/// The root name a relative path is parsed under; evaluation ignores root names, and
/// errors drop it.
const ELEMENT: &str = "__element";

/// The most stages one query takes.
const MAX_STAGES: usize = 16;

impl Query
{
    /// Parse `path | stage | ...`.
    ///
    /// # Errors
    ///
    /// A [`QueryError`] naming the stage that is not part of the grammar, or a path the
    /// `print` grammar rejects.
    pub fn parse(text: &str) -> Result<Self, QueryError>
    {
        let mut parts = split_stages(text).into_iter();
        let path_text = parts.next().unwrap_or_default().trim();
        if path_text.is_empty() {
            return Err(QueryError::new("expected a path before the first `|`"));
        }
        let path =
            Path::parse(path_text).map_err(|error| QueryError::new(format!("invalid path `{path_text}`: {error}")))?;
        let mut stages = Vec::new();
        let mut stage_texts = Vec::new();
        for part in parts {
            let part = part.trim();
            if stages.len() == MAX_STAGES {
                return Err(QueryError::new(format!("a query takes at most {MAX_STAGES} stages")));
            }
            if stages.last().is_some_and(Stage::is_terminal) {
                let last = stage_texts.last().map_or("", String::as_str);
                return Err(QueryError::at(last, "ends a query; no stage can follow it"));
            }
            stages.push(parse_stage(part)?);
            stage_texts.push(part.to_owned());
        }
        Ok(Self {
            path,
            stages,
            stage_texts,
        })
    }
}

/// Split at each `|` outside quotes and brackets.
fn split_stages(text: &str) -> Vec<&str>
{
    let mut parts = Vec::new();
    let mut start = 0;
    let mut depth = 0_usize;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if let Some(open) = quote {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == open {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '(' => depth += 1,
            ']' | ')' => depth = depth.saturating_sub(1),
            '|' if depth == 0 => {
                parts.push(text.get(start..index).unwrap_or_default());
                start = index + 1;
            }
            _ => {}
        }
    }
    parts.push(text.get(start..).unwrap_or_default());
    parts
}

fn parse_stage(text: &str) -> Result<Stage, QueryError>
{
    if text.is_empty() {
        return Err(QueryError::new("empty stage after `|`"));
    }
    let (word, rest) = text
        .split_once(char::is_whitespace)
        .map_or((text, ""), |(word, rest)| (word, rest.trim()));
    let bare = |stage: Stage| {
        if rest.is_empty() {
            Ok(stage)
        } else {
            Err(QueryError::at(text, format!("`{word}` takes no argument")))
        }
    };
    match word {
        "len" => bare(Stage::Len),
        "keys" => bare(Stage::Keys),
        "count" => bare(Stage::Count),
        "min" => bare(Stage::Min),
        "max" => bare(Stage::Max),
        "variants" => bare(Stage::Variants),
        "first" => count(rest).map(Stage::First).map_err(|reason| QueryError::at(text, reason)),
        "slice" => slice(rest).map_err(|reason| QueryError::at(text, reason)),
        "map" => {
            if rest.is_empty() {
                return Err(QueryError::at(text, "expected a relative path such as `.name` after `map`"));
            }
            rel_path(rest).map(Stage::Map).map_err(|reason| QueryError::at(text, reason))
        }
        "where" => filter(rest).map(Stage::Where).map_err(|reason| QueryError::at(text, reason)),
        _ => Err(QueryError::at(
            text,
            format!("unknown stage `{word}`; expected len, keys, first, slice, map, where, count, min, max or variants"),
        )),
    }
}

/// A non-negative integer, as a literal is written.
fn count(text: &str) -> Result<u64, String>
{
    if text.is_empty() {
        return Err("expected a count".to_owned());
    }
    match parse_literal(text) {
        Ok(Literal::Integer {
            magnitude,
            negative: false,
        }) => u64::try_from(magnitude).map_err(|_| format!("`{text}` is too large")),
        _ => Err(format!("expected a non-negative integer, got `{text}`")),
    }
}

fn slice(text: &str) -> Result<Stage, String>
{
    let (start, end) = text
        .split_once("..")
        .ok_or_else(|| format!("expected a range `start..end`, got `{text}`"))?;
    let (start, end) = (start.trim(), end.trim());
    let start = if start.is_empty() { 0 } else { count(start)? };
    let end = if end.is_empty() { None } else { Some(count(end)?) };
    if end.is_some_and(|end| end < start) {
        return Err(format!("the range `{text}` ends before it starts"));
    }
    Ok(Stage::Slice(start, end))
}

/// A path relative to an element: `.`, or `*`s then `.field` or `[index]` postfixes.
pub(super) fn rel_path(text: &str) -> Result<RelPath, String>
{
    let text = text.trim();
    if text.is_empty() || text == "." {
        return Ok(RelPath { path: None });
    }
    let rest = text.trim_start_matches('*');
    let stars = "*".repeat(text.len() - rest.len());
    let rest = rest.trim_start();
    if !(rest.is_empty() || rest.starts_with('.') || rest.starts_with('[')) {
        return Err(format!(
            "a relative path starts with `.`, `[` or `*`, as in `.name` or `[0]`, got `{text}`"
        ));
    }
    let full = format!("{stars}{ELEMENT}{rest}");
    Path::parse(&full)
        .map(|path| RelPath { path: Some(path) })
        .map_err(|error| format!("invalid relative path `{text}`: {}", strip_element(&error)))
}

fn filter(text: &str) -> Result<Filter, String>
{
    if text.is_empty() {
        return Err("expected `<relpath> <op> <literal>` or `<relpath> is <Variant>` after `where`".to_owned());
    }
    if let Some((left, op, right)) = split_operator(text) {
        let right = right.trim();
        if right.is_empty() {
            return Err(format!("expected a literal after `{op}`"));
        }
        let literal = parse_literal(right)?;
        return Ok(Filter::Compare(rel_path(left)?, op, literal));
    }
    let (left, variant) = if let Some(variant) = text.strip_prefix("is ") {
        ("", variant)
    } else if let Some((left, variant)) = text.rsplit_once(" is ") {
        (left, variant)
    } else {
        return Err(format!(
            "expected `<relpath> <op> <literal>` with an operator ==, !=, <, <=, > or >=, or `<relpath> is <Variant>`, got \
             `{text}`"
        ));
    };
    let variant = variant.trim();
    let name = variant.rsplit("::").next().unwrap_or(variant);
    let valid = name.chars().next().is_some_and(|ch| ch.is_alphabetic() || ch == '_')
        && name.chars().all(|ch| ch.is_alphanumeric() || ch == '_');
    if !valid {
        return Err(format!("expected a variant name after `is`, got `{variant}`"));
    }
    Ok(Filter::Is(rel_path(left)?, name.to_owned()))
}

/// `error` with the synthetic element root removed from its segment.
pub(super) fn strip_element(error: &PathError) -> String
{
    match &error.segment {
        Some(segment) => format!("`{}`: {}", element_text(segment), error.reason),
        None => error.reason.clone(),
    }
}

/// A relative path's text as written, from its parsed form.
fn element_text(text: &str) -> String
{
    let text = text.replace(ELEMENT, "");
    if text.is_empty() { ".".to_owned() } else { text }
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::values::condition::CompareOp;

    fn stages(text: &str) -> Vec<Stage>
    {
        Query::parse(text).expect(text).stages
    }

    fn one(text: &str) -> Stage
    {
        let mut stages = stages(text);
        assert_eq!(stages.len(), 1, "{text}");
        stages.remove(0)
    }

    fn error(text: &str) -> String
    {
        Query::parse(text).expect_err(text).to_string()
    }

    #[test]
    fn parses_each_stage()
    {
        assert_eq!(stages("v"), []);
        assert_eq!(stages("v | len"), [Stage::Len]);
        assert_eq!(stages("m|keys"), [Stage::Keys]);
        assert_eq!(stages("v | first 0x10"), [Stage::First(16)]);
        assert_eq!(
            stages("v | slice 2..5 | slice ..3 | slice 4.."),
            [Stage::Slice(2, Some(5)), Stage::Slice(0, Some(3)), Stage::Slice(4, None)]
        );
        assert_eq!(stages("v | count"), [Stage::Count]);
        assert_eq!(stages("v | min"), [Stage::Min]);
        assert_eq!(stages("v | max"), [Stage::Max]);
        assert_eq!(stages("v | variants"), [Stage::Variants]);
        let Stage::Map(map) = one("v | map .inner.name") else {
            panic!("map");
        };
        assert_eq!(map.path.expect("a path").to_string(), format!("{ELEMENT}.inner.name"));
        let Stage::Map(deref) = one("v | map *") else {
            panic!("map");
        };
        assert_eq!(deref.path.expect("a path").to_string(), format!("*{ELEMENT}"));
        let Stage::Map(itself) = one("v | map .") else {
            panic!("map");
        };
        assert_eq!(itself.path, None);
    }

    #[test]
    fn parses_where_comparisons_and_variant_tests()
    {
        let Stage::Where(Filter::Compare(path, op, literal)) = one("v | where .id >= -3") else {
            panic!("compare");
        };
        assert_eq!(path.path.expect("path").to_string(), format!("{ELEMENT}.id"));
        assert_eq!(op, CompareOp::GreaterOrEqual);
        assert_eq!(
            literal,
            Literal::Integer {
                magnitude: 3,
                negative: true
            }
        );
        let Stage::Where(Filter::Compare(path, op, literal)) = one(r#"v | where == "a | b""#) else {
            panic!("compare itself");
        };
        assert_eq!(
            (path.path, op, literal),
            (None, CompareOp::Equal, Literal::String("a | b".into()))
        );
        assert_eq!(
            stages("m | where is Err | count"),
            [Stage::Where(Filter::Is(RelPath { path: None }, "Err".into())), Stage::Count]
        );
        let Stage::Where(Filter::Is(path, name)) = one("v | where .state is core::option::Option::Some") else {
            panic!("is");
        };
        assert_eq!(
            (path.path.expect("path").to_string(), name.as_str()),
            (format!("{ELEMENT}.state"), "Some")
        );
    }

    #[test]
    fn displays_the_query_as_written()
    {
        let query = Query::parse(" m |where is Err|  count ").expect("parse");
        assert_eq!(query.to_string(), "m | where is Err | count");
        assert_eq!(query.path().to_string(), "m");
    }

    #[test]
    fn rejects_malformed_queries()
    {
        assert_eq!(error("| len"), "expected a path before the first `|`");
        assert_eq!(error("v |"), "empty stage after `|`");
        assert_eq!(error("v | len | count"), "`len`: ends a query; no stage can follow it");
        assert_eq!(error("v | len 3"), "`len 3`: `len` takes no argument");
        assert_eq!(error("v | first"), "`first`: expected a count");
        assert_eq!(error("v | first -1"), "`first -1`: expected a non-negative integer, got `-1`");
        assert_eq!(
            error("v | slice 5..2"),
            "`slice 5..2`: the range `5..2` ends before it starts"
        );
        assert_eq!(error("v | slice 5"), "`slice 5`: expected a range `start..end`, got `5`");
        assert_eq!(
            error("v | map"),
            "`map`: expected a relative path such as `.name` after `map`"
        );
        assert!(
            error("v | map name").contains("a relative path starts with"),
            "{}",
            error("v | map name")
        );
        assert!(
            error("v | map .a(").contains("invalid relative path `.a(`"),
            "{}",
            error("v | map .a(")
        );
        assert!(error("v | where .x = 3").contains("expected `<relpath> <op> <literal>`"));
        assert_eq!(
            error("v | where is 3x"),
            "`where is 3x`: expected a variant name after `is`, got `3x`"
        );
        assert!(error("v | where .x == y").contains("invalid literal `y`"));
        assert!(error("v | sort").starts_with("`sort`: unknown stage `sort`"));
        assert!(error("v[ | len").starts_with("invalid path `v[ | len`"));
        let long = format!("v{}", " | first 1".repeat(MAX_STAGES + 1));
        assert_eq!(error(&long), format!("a query takes at most {MAX_STAGES} stages"));
    }

    #[test]
    fn multibyte_text_is_parsed_or_rejected_without_panicking()
    {
        for text in [
            "é | ü",
            "v | where .é == 'é'",
            "v | slice é..",
            "v | map .λ",
            "v | where é is λ",
            "v|é",
        ] {
            let _ = Query::parse(text);
        }
    }
}
