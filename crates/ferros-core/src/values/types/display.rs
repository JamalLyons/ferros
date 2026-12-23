//! Rust-source-style display names for DWARF types.
//!
//! DWARF records fully qualified type paths with explicit default generic arguments, such as
//! `alloc::vec::Vec<core::option::Option<alloc::string::String>, alloc::alloc::Global>`.
//! This module renders them the way a Rust programmer writes them (`Vec<Option<String>>`)
//! while keeping full paths whenever two shown types would otherwise collide.
//!
//! # Map of this file
//!
//! - `---- AST ----`: `TypeExpr`, `GenericArg`.
//! - `---- Parser ----`: `parse_type` and its helpers for references, pointers, brackets,
//!   tuples, function pointers, qualified paths, and nominal paths.
//! - `---- Delimiter scanning helpers ----`: `Nesting`, balanced delimiter and top-level
//!   splitting helpers.
//! - `---- Shortening and default-argument rules ----`: `effective_args`, default allocator
//!   and hasher detection, `candidate_short_path`, `well_known_short_path`.
//! - `---- Collision tracking and rendering ----`: `CollisionTable`, `render_type`.
//! - `---- Tests ----`: unit tests for `format_rust_type_name`, `format_rust_type_names`,
//!   and `display_type_name`.

use std::collections::HashMap;
#[cfg(any(test, feature = "test-util"))]
use std::fmt::Write as _;

#[cfg(any(test, feature = "test-util"))]
use super::model::{PointerKind, Type, TypeId, TypeKind};
#[cfg(any(test, feature = "test-util"))]
use super::{ALIAS_DEPTH, TypeTable};

/// Maximum depth when synthesizing a full name from unnamed [`TypeKind`] nodes.
#[cfg(any(test, feature = "test-util"))]
const DERIVE_DEPTH: usize = ALIAS_DEPTH;

/// Render one full DWARF type name in Rust-source style.
///
/// Drops default allocator and hasher arguments on standard library collections, shortens
/// Rust prelude and well-known standard library paths, and strips `crate_prefix` (the
/// debuggee's own crate namespace) when unambiguous. If two distinct nominal types within
/// `name` would shorten to the same spelling, both keep their full paths.
#[must_use]
pub fn format_rust_type_name(name: &str, crate_prefix: Option<&str>) -> String
{
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let normalized = normalize_crate_prefix(crate_prefix);
    let prefix = normalized.as_deref();
    let expr = parse_type(trimmed);
    let mut collisions = CollisionTable::default();
    collisions.collect(&expr, prefix);
    let mut out = String::with_capacity(trimmed.len());
    render_type(&expr, prefix, &collisions, &mut out);
    out
}

/// Render a batch of full DWARF type names in Rust-source style, avoiding collisions across
/// all shown types.
///
/// Whenever two distinct nominal paths appearing anywhere in `names` (including inside
/// generic arguments, references, slices, arrays, tuples or function pointers) would shorten
/// to the same name, both keep their full paths across the entire batch.
#[must_use]
pub fn format_rust_type_names<S: AsRef<str>>(names: &[S], crate_prefix: Option<&str>) -> Vec<String>
{
    let normalized = normalize_crate_prefix(crate_prefix);
    let prefix = normalized.as_deref();
    let parsed: Vec<Option<TypeExpr<'_>>> = names
        .iter()
        .map(|name| {
            let trimmed = name.as_ref().trim();
            (!trimmed.is_empty()).then(|| parse_type(trimmed))
        })
        .collect();
    let mut collisions = CollisionTable::default();
    for expr in parsed.iter().flatten() {
        collisions.collect(expr, prefix);
    }
    parsed
        .iter()
        .map(|expr| match expr {
            Some(expr) => {
                let mut out = String::new();
                render_type(expr, prefix, &collisions, &mut out);
                out
            }
            None => String::new(),
        })
        .collect()
}

/// Render a single [`Type`]'s name in Rust-source style.
///
/// Returns `None` when `ty` has no name. To also synthesize names for unnamed [`TypeKind`]s
/// from a [`TypeTable`], use [`rust_type_name`].
#[cfg(any(test, feature = "test-util"))]
#[must_use]
pub fn display_type_name(ty: &Type, crate_prefix: Option<&str>) -> Option<String>
{
    let name = ty.name.as_deref()?;
    Some(format_rust_type_name(name, crate_prefix))
}

/// Render a resolved type from `types` in Rust-source style.
///
/// Uses the type's DWARF name when present, or synthesizes one from its [`TypeKind`]
/// structure (arrays, pointers, tuples, functions, typedefs and qualifiers) before
/// shortening.
#[cfg(any(test, feature = "test-util"))]
#[must_use]
pub fn rust_type_name(types: &TypeTable, id: TypeId, crate_prefix: Option<&str>) -> Option<String>
{
    let full = full_type_name(types, id, DERIVE_DEPTH)?;
    Some(format_rust_type_name(&full, crate_prefix))
}

/// Render a batch of resolved types from `types` in Rust-source style, keeping full paths
/// when any two shown types would collide.
#[cfg(any(test, feature = "test-util"))]
#[must_use]
pub fn rust_type_names(types: &TypeTable, ids: &[TypeId], crate_prefix: Option<&str>) -> Vec<Option<String>>
{
    let full_names: Vec<Option<String>> = ids.iter().map(|&id| full_type_name(types, id, DERIVE_DEPTH)).collect();
    let present: Vec<&str> = full_names.iter().filter_map(Option::as_deref).collect();
    let shortened = format_rust_type_names(&present, crate_prefix);
    let mut iter = shortened.into_iter();
    full_names.into_iter().map(|full| full.and_then(|_| iter.next())).collect()
}

/// Obtain a full DWARF-style type name for `id` from `types`, synthesizing from [`TypeKind`]
/// when `ty.name` is `None`.
#[cfg(any(test, feature = "test-util"))]
fn full_type_name(types: &TypeTable, id: TypeId, depth: usize) -> Option<String>
{
    let ty = types.get(id)?;
    if let Some(name) = &ty.name {
        return Some(name.clone());
    }
    if depth == 0 {
        return None;
    }
    let next = depth - 1;
    match &ty.kind {
        TypeKind::Array(array) => {
            let mut name = array
                .element
                .and_then(|elem| full_type_name(types, elem, next))
                .unwrap_or_else(|| "?".to_owned());
            for length in array.lengths.iter().rev() {
                name = match length {
                    Some(length) => format!("[{name}; {length}]"),
                    None => format!("[{name}]"),
                };
            }
            Some(name)
        }
        TypeKind::Pointer(pointer) => {
            let pointee = pointer
                .pointee
                .and_then(|pointee| full_type_name(types, pointee, next))
                .unwrap_or_else(|| "()".to_owned());
            Some(match pointer.kind {
                PointerKind::Reference { mutable: true } => format!("&mut {pointee}"),
                PointerKind::Reference { mutable: false } => format!("&{pointee}"),
                PointerKind::Raw { mutable: false } => format!("*const {pointee}"),
                PointerKind::Raw { mutable: true } | PointerKind::Box | PointerKind::Other => {
                    format!("*mut {pointee}")
                }
            })
        }
        TypeKind::Tuple(composite) => {
            let elems: Vec<String> = composite
                .members
                .iter()
                .map(|member| {
                    member
                        .ty
                        .and_then(|ty| full_type_name(types, ty, next))
                        .unwrap_or_else(|| "?".to_owned())
                })
                .collect();
            Some(match elems.as_slice() {
                [] => "()".to_owned(),
                [only] => format!("({only},)"),
                _ => format!("({})", elems.join(", ")),
            })
        }
        TypeKind::Typedef(Some(target))
        | TypeKind::Qualified {
            target: Some(target), ..
        } => full_type_name(types, *target, next),
        TypeKind::Function(func) => {
            let params: Vec<String> = func
                .parameters
                .iter()
                .map(|param| {
                    param
                        .and_then(|ty| full_type_name(types, ty, next))
                        .unwrap_or_else(|| "?".to_owned())
                })
                .collect();
            let mut out = format!("fn({})", params.join(", "));
            if let Some(ret) = func.return_type.and_then(|ty| full_type_name(types, ty, next)) {
                let _ = write!(out, " -> {ret}");
            }
            Some(out)
        }
        _ => None,
    }
}

/// Normalize a caller-supplied crate prefix: trim whitespace and `::`, and convert `-` to
/// `_` because Rust DWARF crate namespaces use underscores.
fn normalize_crate_prefix(crate_prefix: Option<&str>) -> Option<String>
{
    let raw = crate_prefix?.trim();
    let trimmed = raw.trim_matches(':').trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(trimmed.replace('-', "_"))
}

// ---- AST ----

#[derive(Debug, Clone, PartialEq, Eq)]
enum TypeExpr<'a>
{
    Reference
    {
        lifetime: Option<&'a str>,
        mutable: bool,
        inner: Box<TypeExpr<'a>>,
    },
    RawPointer
    {
        mutable: bool,
        inner: Box<TypeExpr<'a>>,
    },
    Slice(Box<TypeExpr<'a>>),
    Array
    {
        element: Box<TypeExpr<'a>>,
        len: &'a str,
    },
    Tuple(Vec<TypeExpr<'a>>),
    Paren(Box<TypeExpr<'a>>),
    TraitObject(Vec<TypeExpr<'a>>),
    Function
    {
        prefix: &'a str,
        params: Vec<TypeExpr<'a>>,
        ret: Option<Box<TypeExpr<'a>>>,
    },
    QualifiedPath
    {
        self_ty: Box<TypeExpr<'a>>,
        trait_path: Box<TypeExpr<'a>>,
        assoc: &'a str,
    },
    Path
    {
        path: &'a str,
        args: Option<Vec<GenericArg<'a>>>,
        suffix: Option<&'a str>,
    },
    Raw(&'a str),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GenericArg<'a>
{
    Type(TypeExpr<'a>),
    Binding
    {
        name: &'a str,
        value: TypeExpr<'a>,
    },
}

// ---- Parser ----

fn parse_type(input: &str) -> TypeExpr<'_>
{
    let input = input.trim();
    if input.is_empty() {
        return TypeExpr::Raw("");
    }
    if let Some(rest) = input.strip_prefix('&') {
        return parse_reference(rest);
    }
    if let Some(rest) = input.strip_prefix("*const")
        && let Some(inner) = strip_keyword_space(rest)
    {
        return TypeExpr::RawPointer {
            mutable: false,
            inner: Box::new(parse_type(inner)),
        };
    }
    if let Some(rest) = input.strip_prefix("*mut")
        && let Some(inner) = strip_keyword_space(rest)
    {
        return TypeExpr::RawPointer {
            mutable: true,
            inner: Box::new(parse_type(inner)),
        };
    }
    if let Some(rest) = input.strip_prefix("dyn")
        && let Some(bounds) = strip_keyword_space(rest)
    {
        let parts = split_top_level(bounds, '+');
        if parts.len() > 1 || !parts.is_empty() {
            return TypeExpr::TraitObject(parts.into_iter().map(parse_type).collect());
        }
    }
    if let Some(expr) = try_parse_bracket(input) {
        return expr;
    }
    if let Some(expr) = try_parse_paren(input) {
        return expr;
    }
    if let Some(expr) = try_parse_fn(input) {
        return expr;
    }
    if let Some(expr) = try_parse_qualified_path(input) {
        return expr;
    }
    parse_path(input)
}

fn strip_keyword_space(rest: &str) -> Option<&str>
{
    let first = rest.chars().next()?;
    first.is_whitespace().then(|| rest.trim_start())
}

fn parse_reference(rest: &str) -> TypeExpr<'_>
{
    let mut rest = rest.trim_start();
    let mut lifetime = None;
    if rest.starts_with('\'') {
        let end = rest
            .char_indices()
            .skip(1)
            .find(|&(_, ch)| !ch.is_alphanumeric() && ch != '_')
            .map_or(rest.len(), |(idx, _)| idx);
        if end > 1
            && let Some(lt) = rest.get(..end)
            && let Some(after) = rest.get(end..)
            && let Some(after) = strip_keyword_space(after)
        {
            lifetime = Some(lt);
            rest = after;
        }
    }
    let (mutable, inner) = if let Some(after_mut) = rest.strip_prefix("mut")
        && let Some(after_mut) = strip_keyword_space(after_mut)
    {
        (true, after_mut)
    } else {
        (false, rest)
    };
    TypeExpr::Reference {
        lifetime,
        mutable,
        inner: Box::new(parse_type(inner)),
    }
}

fn try_parse_bracket(input: &str) -> Option<TypeExpr<'_>>
{
    if !input.starts_with('[') || !input.ends_with(']') {
        return None;
    }
    if find_matching_delim(input, 0, '[', ']') != Some(input.len() - 1) {
        return None;
    }
    let inner = input.get(1..input.len() - 1)?.trim();
    if let Some(semi) = find_top_level_char(inner, ';') {
        let elem = inner.get(..semi)?.trim();
        let len = inner.get(semi + 1..)?.trim();
        Some(TypeExpr::Array {
            element: Box::new(parse_type(elem)),
            len,
        })
    } else {
        Some(TypeExpr::Slice(Box::new(parse_type(inner))))
    }
}

fn try_parse_paren(input: &str) -> Option<TypeExpr<'_>>
{
    if !input.starts_with('(') || !input.ends_with(')') {
        return None;
    }
    if find_matching_delim(input, 0, '(', ')') != Some(input.len() - 1) {
        return None;
    }
    let inner = input.get(1..input.len() - 1)?.trim();
    if inner.is_empty() {
        return Some(TypeExpr::Tuple(Vec::new()));
    }
    if find_top_level_char(inner, ',').is_none() {
        return Some(TypeExpr::Paren(Box::new(parse_type(inner))));
    }
    let mut parts = split_top_level(inner, ',');
    if parts.last().is_some_and(|last| last.trim().is_empty()) {
        parts.pop();
    }
    Some(TypeExpr::Tuple(parts.into_iter().map(parse_type).collect()))
}

fn try_parse_fn(input: &str) -> Option<TypeExpr<'_>>
{
    let open = find_fn_open_paren(input)?;
    let close = find_matching_delim(input, open, '(', ')')?;
    let prefix = input.get(..open)?.trim_end();
    let params_str = input.get(open + 1..close)?.trim();
    let params = if params_str.is_empty() {
        Vec::new()
    } else {
        let mut parts = split_top_level(params_str, ',');
        if parts.last().is_some_and(|last| last.trim().is_empty()) {
            parts.pop();
        }
        parts.into_iter().map(parse_type).collect()
    };
    let tail = input.get(close + 1..)?.trim();
    let ret = if tail.is_empty() {
        None
    } else {
        let ret_str = tail.strip_prefix("->")?;
        Some(Box::new(parse_type(ret_str)))
    };
    Some(TypeExpr::Function { prefix, params, ret })
}

/// Return the byte offset of `(` if `input` starts with `[unsafe ] [extern ["ABI"] ] fn(`.
fn find_fn_open_paren(input: &str) -> Option<usize>
{
    let mut cursor = 0;
    let rest = input.get(cursor..)?;
    if let Some(after) = rest.strip_prefix("unsafe")
        && let Some(trimmed) = strip_keyword_space(after)
    {
        cursor = input.len() - trimmed.len();
    }
    let rest = input.get(cursor..)?;
    if let Some(after) = rest.strip_prefix("extern")
        && let Some(trimmed) = strip_keyword_space(after)
    {
        let after_abi = if let Some(quoted) = trimmed.strip_prefix('"') {
            let end_quote = quoted.find('"')?;
            quoted.get(end_quote + 1..)?.trim_start()
        } else {
            trimmed
        };
        cursor = input.len() - after_abi.len();
    }
    let rest = input.get(cursor..)?;
    let after_fn = rest.strip_prefix("fn")?;
    let trimmed = after_fn.trim_start();
    trimmed.starts_with('(').then_some(input.len() - trimmed.len())
}

fn try_parse_qualified_path(input: &str) -> Option<TypeExpr<'_>>
{
    if !input.starts_with('<') {
        return None;
    }
    let close = find_matching_angle(input, 0)?;
    let tail = input.get(close + 1..)?;
    let assoc = tail.strip_prefix("::")?;
    let inside = input.get(1..close)?;
    let as_pos = find_top_level_as(inside)?;
    let self_ty = inside.get(..as_pos)?.trim();
    let trait_path = inside.get(as_pos + 4..)?.trim();
    Some(TypeExpr::QualifiedPath {
        self_ty: Box::new(parse_type(self_ty)),
        trait_path: Box::new(parse_type(trait_path)),
        assoc,
    })
}

fn parse_path(input: &str) -> TypeExpr<'_>
{
    let trimmed = input.strip_prefix("::").unwrap_or(input);
    let Some(open) = find_top_level_char(trimmed, '<') else {
        return TypeExpr::Path {
            path: trimmed,
            args: None,
            suffix: None,
        };
    };
    let Some(close) = find_matching_angle(trimmed, open) else {
        return TypeExpr::Raw(input);
    };
    let Some(path) = trimmed.get(..open).map(str::trim) else {
        return TypeExpr::Raw(input);
    };
    let Some(args_str) = trimmed.get(open + 1..close) else {
        return TypeExpr::Raw(input);
    };
    let tail = trimmed.get(close + 1..).map(str::trim).unwrap_or("");
    let suffix = (!tail.is_empty()).then_some(tail);

    let mut raw_args = split_top_level(args_str, ',');
    if raw_args.last().is_some_and(|last| last.trim().is_empty()) {
        raw_args.pop();
    }
    let args = raw_args.into_iter().map(parse_generic_arg).collect();
    TypeExpr::Path {
        path,
        args: Some(args),
        suffix,
    }
}

fn parse_generic_arg(arg: &str) -> GenericArg<'_>
{
    let arg = arg.trim();
    if let Some(eq) = find_top_level_binding_eq(arg)
        && let Some(lhs) = arg.get(..eq).map(str::trim)
        && let Some(rhs) = arg.get(eq + 1..).map(str::trim)
        && !lhs.is_empty()
        && lhs.chars().all(|ch| ch.is_alphanumeric() || ch == '_')
    {
        return GenericArg::Binding {
            name: lhs,
            value: parse_type(rhs),
        };
    }
    GenericArg::Type(parse_type(arg))
}

// ---- Delimiter scanning helpers ----

#[derive(Default)]
struct Nesting
{
    angle: usize,
    paren: usize,
    bracket: usize,
    brace: usize,
    in_quotes: bool,
    prev: Option<char>,
}

impl Nesting
{
    fn is_top(&self) -> bool
    {
        !self.in_quotes && self.angle == 0 && self.paren == 0 && self.bracket == 0 && self.brace == 0
    }

    fn step(&mut self, ch: char)
    {
        if self.in_quotes {
            if ch == '"' && self.prev != Some('\\') {
                self.in_quotes = false;
            }
            self.prev = Some(ch);
            return;
        }
        match ch {
            '"' => self.in_quotes = true,
            '<' => self.angle += 1,
            '>' if self.prev != Some('-') => self.angle = self.angle.saturating_sub(1),
            '(' => self.paren += 1,
            ')' => self.paren = self.paren.saturating_sub(1),
            '[' => self.bracket += 1,
            ']' => self.bracket = self.bracket.saturating_sub(1),
            '{' => self.brace += 1,
            '}' => self.brace = self.brace.saturating_sub(1),
            _ => {}
        }
        self.prev = Some(ch);
    }
}

fn find_top_level_char(input: &str, target: char) -> Option<usize>
{
    let mut nest = Nesting::default();
    for (idx, ch) in input.char_indices() {
        if nest.is_top() && ch == target {
            return Some(idx);
        }
        nest.step(ch);
    }
    None
}

fn find_top_level_as(input: &str) -> Option<usize>
{
    let mut nest = Nesting::default();
    for (idx, ch) in input.char_indices() {
        if nest.is_top() && ch == ' ' && input.get(idx..).is_some_and(|rest| rest.starts_with(" as ")) {
            return Some(idx);
        }
        nest.step(ch);
    }
    None
}

fn find_top_level_binding_eq(input: &str) -> Option<usize>
{
    let mut nest = Nesting::default();
    let mut chars = input.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if nest.is_top() && ch == '=' {
            let next = chars.peek().map(|&(_, c)| c);
            if nest.prev != Some('!') && nest.prev != Some('<') && nest.prev != Some('>') && next != Some('=') {
                return Some(idx);
            }
        }
        nest.step(ch);
    }
    None
}

fn find_matching_delim(input: &str, open_idx: usize, open: char, close: char) -> Option<usize>
{
    let rest = input.get(open_idx..)?;
    let mut depth = 0_usize;
    let mut in_quotes = false;
    let mut prev = None;
    for (rel, ch) in rest.char_indices() {
        if in_quotes {
            if ch == '"' && prev != Some('\\') {
                in_quotes = false;
            }
            prev = Some(ch);
            continue;
        }
        if ch == '"' {
            in_quotes = true;
        } else if ch == open {
            depth += 1;
        } else if ch == close {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                return Some(open_idx + rel);
            }
        }
        prev = Some(ch);
    }
    None
}

fn find_matching_angle(input: &str, open_idx: usize) -> Option<usize>
{
    let rest = input.get(open_idx..)?;
    let mut depth = 0_usize;
    let mut paren = 0_usize;
    let mut bracket = 0_usize;
    let mut brace = 0_usize;
    let mut in_quotes = false;
    let mut prev = None;
    for (rel, ch) in rest.char_indices() {
        if in_quotes {
            if ch == '"' && prev != Some('\\') {
                in_quotes = false;
            }
            prev = Some(ch);
            continue;
        }
        match ch {
            '"' => in_quotes = true,
            '(' => paren += 1,
            ')' => paren = paren.saturating_sub(1),
            '[' => bracket += 1,
            ']' => bracket = bracket.saturating_sub(1),
            '{' => brace += 1,
            '}' => brace = brace.saturating_sub(1),
            '<' if paren == 0 && bracket == 0 && brace == 0 => depth += 1,
            '>' if paren == 0 && bracket == 0 && brace == 0 && prev != Some('-') => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return Some(open_idx + rel);
                }
            }
            _ => {}
        }
        prev = Some(ch);
    }
    None
}

fn split_top_level(input: &str, delimiter: char) -> Vec<&str>
{
    let mut parts = Vec::new();
    let mut nest = Nesting::default();
    let mut start = 0;
    for (idx, ch) in input.char_indices() {
        if nest.is_top() && ch == delimiter {
            if let Some(piece) = input.get(start..idx) {
                parts.push(piece.trim());
            }
            start = idx + ch.len_utf8();
        } else {
            nest.step(ch);
        }
    }
    if let Some(last) = input.get(start..) {
        parts.push(last.trim());
    }
    parts
}

// ---- Shortening and default-argument rules ----

/// Trim trailing default generic arguments (such as `alloc::alloc::Global` or `RandomState`)
/// from a standard library type's argument list.
fn effective_args<'a, 'b>(path: &str, args: &'b [GenericArg<'a>]) -> &'b [GenericArg<'a>]
{
    let mut end = args.len();
    // Drop trailing default allocator `alloc::alloc::Global` on alloc/hashbrown containers.
    if end >= 2
        && (path.starts_with("alloc::") || path.starts_with("hashbrown::"))
        && args.get(end - 1).is_some_and(is_default_allocator)
    {
        end -= 1;
    }
    // Drop trailing default hasher on `HashMap<K, V, S>` and `HashSet<T, S>`.
    let hasher_arity = match path {
        "std::collections::hash::map::HashMap" | "hashbrown::map::HashMap" => Some(3),
        "std::collections::hash::set::HashSet" | "hashbrown::set::HashSet" => Some(2),
        _ => None,
    };
    if let Some(arity) = hasher_arity
        && end == arity
        && args.get(end - 1).is_some_and(is_default_hasher)
    {
        end -= 1;
    }
    &args[..end]
}

fn is_default_allocator(arg: &GenericArg<'_>) -> bool
{
    matches!(
        arg,
        GenericArg::Type(TypeExpr::Path {
            path: "alloc::alloc::Global",
            args: None,
            suffix: None,
        })
    )
}

fn is_default_hasher(arg: &GenericArg<'_>) -> bool
{
    matches!(
        arg,
        GenericArg::Type(TypeExpr::Path {
            path: "std::hash::random::RandomState"
                | "std::collections::hash::map::RandomState"
                | "hashbrown::DefaultHashBuilder"
                | "foldhash::fast::RandomState",
            args: None,
            suffix: None,
        })
    )
}

/// Candidate Rust-source-style path for a canonical DWARF nominal path, before collision
/// checks.
fn candidate_short_path<'a>(path: &'a str, crate_prefix: Option<&str>) -> &'a str
{
    if let Some(short) = well_known_short_path(path) {
        return short;
    }
    if let Some(prefix) = crate_prefix
        && let Some(rest) = path.strip_prefix(prefix)
        && let Some(rest) = rest.strip_prefix("::")
        && !rest.is_empty()
    {
        return rest;
    }
    path
}

/// `Rc`, `Arc` or `Weak` when `path`, without generic arguments, names that standard library
/// type. Any module of `alloc` counts: Rust 1.101 moved them from `alloc::rc` and
/// `alloc::sync` to `alloc::rcs::rc` and `alloc::rcs::arc`.
pub(in crate::values) fn shared_pointer_name(path: &str) -> Option<&str>
{
    let (module, name) = path.strip_prefix("alloc::")?.rsplit_once("::")?;
    let in_module = module
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b':'));
    (in_module && matches!(name, "Rc" | "Arc" | "Weak")).then_some(name)
}

fn well_known_short_path(path: &str) -> Option<&str>
{
    let exact = match path {
        // Rust prelude types
        "core::option::Option" => "Option",
        "core::result::Result" => "Result",
        "alloc::vec::Vec" => "Vec",
        "alloc::string::String" => "String",
        "alloc::boxed::Box" => "Box",
        // Rust prelude traits (commonly seen in `dyn Trait + Send + Sync`)
        "core::marker::Send" => "Send",
        "core::marker::Sync" => "Sync",
        "core::marker::Copy" => "Copy",
        "core::marker::Sized" => "Sized",
        "core::marker::Unpin" => "Unpin",
        "core::clone::Clone" => "Clone",
        "core::ops::drop::Drop" => "Drop",
        "core::ops::function::Fn" => "Fn",
        "core::ops::function::FnMut" => "FnMut",
        "core::ops::function::FnOnce" => "FnOnce",
        "core::iter::traits::iterator::Iterator" => "Iterator",
        "core::iter::traits::collect::IntoIterator" => "IntoIterator",
        "core::default::Default" => "Default",
        "core::cmp::PartialEq" => "PartialEq",
        "core::cmp::Eq" => "Eq",
        "core::cmp::PartialOrd" => "PartialOrd",
        "core::cmp::Ord" => "Ord",
        // Well-known standard library containers, smart pointers, strings, paths, sync and cells
        "std::collections::hash::map::HashMap" | "hashbrown::map::HashMap" => "HashMap",
        "std::collections::hash::set::HashSet" | "hashbrown::set::HashSet" => "HashSet",
        "alloc::collections::btree::map::BTreeMap" => "BTreeMap",
        "alloc::collections::btree::set::BTreeSet" => "BTreeSet",
        "alloc::collections::vec_deque::VecDeque" => "VecDeque",
        "alloc::collections::linked_list::LinkedList" => "LinkedList",
        "alloc::collections::binary_heap::BinaryHeap" => "BinaryHeap",
        "alloc::borrow::Cow" => "Cow",
        "alloc::ffi::c_str::CString" => "CString",
        "core::ffi::c_str::CStr" => "CStr",
        "std::ffi::os_str::OsString" => "OsString",
        "std::ffi::os_str::OsStr" => "OsStr",
        "std::path::PathBuf" => "PathBuf",
        "std::path::Path" => "Path",
        "core::time::Duration" => "Duration",
        "std::time::Instant" => "Instant",
        "std::time::SystemTime" => "SystemTime",
        "core::cell::Cell" => "Cell",
        "core::cell::RefCell" => "RefCell",
        "core::cell::UnsafeCell" => "UnsafeCell",
        "core::cell::once::OnceCell" => "OnceCell",
        "std::sync::once_lock::OnceLock" => "OnceLock",
        "std::sync::poison::mutex::Mutex" | "std::sync::mutex::Mutex" | "std::sync::nonpoison::mutex::Mutex" => "Mutex",
        "std::sync::poison::rwlock::RwLock" | "std::sync::rwlock::RwLock" | "std::sync::nonpoison::rwlock::RwLock" => {
            "RwLock"
        }
        "core::pin::Pin" => "Pin",
        "core::marker::PhantomData" => "PhantomData",
        "core::mem::maybe_uninit::MaybeUninit" => "MaybeUninit",
        "core::mem::manually_drop::ManuallyDrop" => "ManuallyDrop",
        "core::ptr::non_null::NonNull" => "NonNull",
        "core::ops::range::Range" => "Range",
        "core::ops::range::RangeFrom" => "RangeFrom",
        "core::ops::range::RangeTo" => "RangeTo",
        "core::ops::range::RangeFull" => "RangeFull",
        "core::ops::range::RangeInclusive" => "RangeInclusive",
        "core::ops::range::RangeToInclusive" => "RangeToInclusive",
        "core::ops::control_flow::ControlFlow" => "ControlFlow",
        "core::num::nonzero::NonZero" => "NonZero",
        "core::num::wrapping::Wrapping" => "Wrapping",
        "core::num::saturating::Saturating" => "Saturating",
        _ => {
            if let Some(atomic) = path.strip_prefix("core::sync::atomic::")
                && atomic.starts_with("Atomic")
            {
                return Some(atomic);
            }
            return shared_pointer_name(path);
        }
    };
    Some(exact)
}

// ---- Collision tracking and rendering ----

/// Tracks candidate shortened names across all shown types so that any shortened name backed
/// by two distinct full paths falls back to the full path.
#[derive(Default)]
struct CollisionTable<'a>
{
    /// `short_name -> Some(full_path)` when unambiguous, `None` when two distinct full paths
    /// map to `short_name`.
    seen: HashMap<&'a str, Option<&'a str>>,
}

impl<'a> CollisionTable<'a>
{
    fn record(&mut self, full: &'a str, short: &'a str)
    {
        self.seen
            .entry(short)
            .and_modify(|existing| {
                if *existing != Some(full) {
                    *existing = None;
                }
            })
            .or_insert(Some(full));
    }

    fn collides(&self, short: &str) -> bool
    {
        matches!(self.seen.get(short), Some(None))
    }

    fn collect(&mut self, expr: &TypeExpr<'a>, crate_prefix: Option<&str>)
    {
        match expr {
            TypeExpr::Reference { inner, .. }
            | TypeExpr::RawPointer { inner, .. }
            | TypeExpr::Slice(inner)
            | TypeExpr::Array { element: inner, .. }
            | TypeExpr::Paren(inner) => self.collect(inner, crate_prefix),
            TypeExpr::Tuple(items) | TypeExpr::TraitObject(items) => {
                for item in items {
                    self.collect(item, crate_prefix);
                }
            }
            TypeExpr::Function { params, ret, .. } => {
                for param in params {
                    self.collect(param, crate_prefix);
                }
                if let Some(ret) = ret {
                    self.collect(ret, crate_prefix);
                }
            }
            TypeExpr::QualifiedPath { self_ty, trait_path, .. } => {
                self.collect(self_ty, crate_prefix);
                self.collect(trait_path, crate_prefix);
            }
            TypeExpr::Path { path, args, .. } => {
                let short = candidate_short_path(path, crate_prefix);
                self.record(path, short);
                if let Some(args) = args {
                    for arg in effective_args(path, args) {
                        match arg {
                            GenericArg::Type(ty) | GenericArg::Binding { value: ty, .. } => {
                                self.collect(ty, crate_prefix);
                            }
                        }
                    }
                }
            }
            TypeExpr::Raw(_) => {}
        }
    }
}

fn render_type(expr: &TypeExpr<'_>, crate_prefix: Option<&str>, collisions: &CollisionTable<'_>, out: &mut String)
{
    match expr {
        TypeExpr::Reference {
            lifetime,
            mutable,
            inner,
        } => {
            out.push('&');
            if let Some(lt) = lifetime {
                out.push_str(lt);
                out.push(' ');
            }
            if *mutable {
                out.push_str("mut ");
            }
            render_type(inner, crate_prefix, collisions, out);
        }
        TypeExpr::RawPointer { mutable, inner } => {
            out.push_str(if *mutable { "*mut " } else { "*const " });
            render_type(inner, crate_prefix, collisions, out);
        }
        TypeExpr::Slice(inner) => {
            out.push('[');
            render_type(inner, crate_prefix, collisions, out);
            out.push(']');
        }
        TypeExpr::Array { element, len } => {
            out.push('[');
            render_type(element, crate_prefix, collisions, out);
            out.push_str("; ");
            out.push_str(len);
            out.push(']');
        }
        TypeExpr::Tuple(items) => {
            out.push('(');
            for (index, item) in items.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                render_type(item, crate_prefix, collisions, out);
            }
            if items.len() == 1 {
                out.push(',');
            }
            out.push(')');
        }
        TypeExpr::Paren(inner) => {
            out.push('(');
            render_type(inner, crate_prefix, collisions, out);
            out.push(')');
        }
        TypeExpr::TraitObject(bounds) => {
            out.push_str("dyn ");
            for (index, bound) in bounds.iter().enumerate() {
                if index > 0 {
                    out.push_str(" + ");
                }
                render_type(bound, crate_prefix, collisions, out);
            }
        }
        TypeExpr::Function { prefix, params, ret } => {
            out.push_str(prefix);
            out.push('(');
            for (index, param) in params.iter().enumerate() {
                if index > 0 {
                    out.push_str(", ");
                }
                render_type(param, crate_prefix, collisions, out);
            }
            out.push(')');
            if let Some(ret) = ret {
                out.push_str(" -> ");
                render_type(ret, crate_prefix, collisions, out);
            }
        }
        TypeExpr::QualifiedPath {
            self_ty,
            trait_path,
            assoc,
        } => {
            out.push('<');
            render_type(self_ty, crate_prefix, collisions, out);
            out.push_str(" as ");
            render_type(trait_path, crate_prefix, collisions, out);
            out.push_str(">::");
            out.push_str(assoc);
        }
        TypeExpr::Path { path, args, suffix } => {
            let short = candidate_short_path(path, crate_prefix);
            let shown = if collisions.collides(short) { path } else { short };
            out.push_str(shown);
            if let Some(args) = args {
                let effective = effective_args(path, args);
                if !effective.is_empty() {
                    out.push('<');
                    for (index, arg) in effective.iter().enumerate() {
                        if index > 0 {
                            out.push_str(", ");
                        }
                        match arg {
                            GenericArg::Type(ty) => render_type(ty, crate_prefix, collisions, out),
                            GenericArg::Binding { name, value } => {
                                out.push_str(name);
                                out.push_str(" = ");
                                render_type(value, crate_prefix, collisions, out);
                            }
                        }
                    }
                    out.push('>');
                }
            }
            if let Some(suffix) = suffix {
                out.push_str(suffix);
            }
        }
        TypeExpr::Raw(raw) => out.push_str(raw),
    }
}

// ---- Tests ----

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::values::types::model::{BaseEncoding, DieOffset};

    #[test]
    fn nested_generics_vec_result_option_string()
    {
        let full = "alloc::vec::Vec<core::result::Result<core::option::Option<alloc::vec::Vec<u8, alloc::alloc::Global>>, \
                    alloc::string::String>, alloc::alloc::Global>";
        assert_eq!(format_rust_type_name(full, None), "Vec<Result<Option<Vec<u8>>, String>>");
    }

    #[test]
    fn vec_with_default_and_custom_allocator()
    {
        assert_eq!(
            format_rust_type_name("alloc::vec::Vec<i32, alloc::alloc::Global>", None),
            "Vec<i32>"
        );
        assert_eq!(
            format_rust_type_name("alloc::vec::Vec<u8, my_app::Arena>", Some("my_app")),
            "Vec<u8, Arena>"
        );
        assert_eq!(
            format_rust_type_name("alloc::vec::Vec<u8, other::Arena>", Some("my_app")),
            "Vec<u8, other::Arena>"
        );
    }

    #[test]
    fn hashmap_and_hashset_drop_default_hasher_and_allocator()
    {
        assert_eq!(
            format_rust_type_name(
                "std::collections::hash::map::HashMap<alloc::string::String, i32, std::hash::random::RandomState>",
                None
            ),
            "HashMap<String, i32>"
        );
        assert_eq!(
            format_rust_type_name(
                "std::collections::hash::map::HashMap<alloc::string::String, i32, std::collections::hash::map::RandomState>",
                None
            ),
            "HashMap<String, i32>"
        );
        assert_eq!(
            format_rust_type_name(
                "std::collections::hash::map::HashMap<alloc::string::String, i32, my_app::FxHasher>",
                Some("my_app")
            ),
            "HashMap<String, i32, FxHasher>"
        );
        assert_eq!(
            format_rust_type_name(
                "hashbrown::map::HashMap<alloc::string::String, u64, hashbrown::DefaultHashBuilder, alloc::alloc::Global>",
                None
            ),
            "HashMap<String, u64>"
        );
        assert_eq!(
            format_rust_type_name(
                "std::collections::hash::set::HashSet<alloc::string::String, std::hash::random::RandomState>",
                None
            ),
            "HashSet<String>"
        );
    }

    #[test]
    fn box_option_result_and_std_collections()
    {
        assert_eq!(
            format_rust_type_name("alloc::boxed::Box<my_app::Node, alloc::alloc::Global>", Some("my_app")),
            "Box<Node>"
        );
        assert_eq!(
            format_rust_type_name(
                "core::option::Option<alloc::boxed::Box<my_app::Node, alloc::alloc::Global>>",
                Some("my_app")
            ),
            "Option<Box<Node>>"
        );
        assert_eq!(
            format_rust_type_name("core::result::Result<usize, alloc::string::String>", None),
            "Result<usize, String>"
        );
        assert_eq!(
            format_rust_type_name(
                "alloc::collections::btree::map::BTreeMap<alloc::string::String, alloc::sync::Arc<my_app::State, \
                 alloc::alloc::Global>, alloc::alloc::Global>",
                Some("my_app")
            ),
            "BTreeMap<String, Arc<State>>"
        );
        // Rust 1.101 moved the shared pointers to `alloc::rcs`.
        for (full, short) in [
            ("alloc::rcs::rc::Rc<my_app::State, alloc::alloc::Global>", "Rc<State>"),
            ("alloc::rcs::arc::Arc<str, alloc::alloc::Global>", "Arc<str>"),
            ("alloc::rcs::arc::Weak<u8, alloc::alloc::Global>", "Weak<u8>"),
            ("alloc::rcs::rc::RcInner<u8>", "alloc::rcs::rc::RcInner<u8>"),
        ] {
            assert_eq!(format_rust_type_name(full, Some("my_app")), short);
        }
    }

    #[test]
    fn references_pointers_arrays_slices_and_tuples()
    {
        assert_eq!(format_rust_type_name("&alloc::string::String", None), "&String");
        assert_eq!(
            format_rust_type_name("&mut alloc::vec::Vec<my_app::Item, alloc::alloc::Global>", Some("my_app")),
            "&mut Vec<Item>"
        );
        assert_eq!(format_rust_type_name("&str", None), "&str");
        assert_eq!(format_rust_type_name("&'static str", None), "&'static str");
        assert_eq!(format_rust_type_name("&'a mut alloc::string::String", None), "&'a mut String");
        assert_eq!(format_rust_type_name("*const my_app::Node", Some("my_app")), "*const Node");
        assert_eq!(
            format_rust_type_name("*mut alloc::vec::Vec<u8, alloc::alloc::Global>", None),
            "*mut Vec<u8>"
        );
        assert_eq!(format_rust_type_name("[alloc::string::String; 4]", None), "[String; 4]");
        assert_eq!(
            format_rust_type_name("[[my_app::Cell; 3]; 4]", Some("my_app")),
            "[[Cell; 3]; 4]"
        );
        assert_eq!(
            format_rust_type_name("&[core::option::Option<my_app::Point>]", Some("my_app")),
            "&[Option<Point>]"
        );
        assert_eq!(format_rust_type_name("&mut [alloc::string::String]", None), "&mut [String]");
        assert_eq!(
            format_rust_type_name("alloc::boxed::Box<[u8], alloc::alloc::Global>", None),
            "Box<[u8]>"
        );
        assert_eq!(format_rust_type_name("()", None), "()");
        assert_eq!(format_rust_type_name("(alloc::string::String,)", None), "(String,)");
        assert_eq!(format_rust_type_name("(u8, my_app::Point)", Some("my_app")), "(u8, Point)");
    }

    #[test]
    fn user_types_strip_only_debuggee_crate_prefix()
    {
        assert_eq!(format_rust_type_name("my_app::Order", Some("my_app")), "Order");
        assert_eq!(format_rust_type_name("my_app::model::Order", Some("my-app")), "model::Order");
        assert_eq!(
            format_rust_type_name("my_app::model::Order", Some("::my_app::")),
            "model::Order"
        );
        assert_eq!(
            format_rust_type_name("other_crate::model::Order", Some("my_app")),
            "other_crate::model::Order"
        );
        assert_eq!(format_rust_type_name("my_app::Order", None), "my_app::Order");
        assert_eq!(
            format_rust_type_name("my_app::main::{closure#0}", Some("my_app")),
            "main::{closure#0}"
        );
    }

    #[test]
    fn function_pointers_trait_objects_and_qualified_paths()
    {
        assert_eq!(
            format_rust_type_name(
                "fn(alloc::string::String, &my_app::Config) -> core::result::Result<(), my_app::Error>",
                Some("my_app")
            ),
            "fn(String, &Config) -> Result<(), Error>"
        );
        assert_eq!(
            format_rust_type_name(
                "alloc::vec::Vec<fn(u32) -> core::option::Option<alloc::string::String>, alloc::alloc::Global>",
                None
            ),
            "Vec<fn(u32) -> Option<String>>"
        );
        assert_eq!(
            format_rust_type_name(
                "alloc::boxed::Box<dyn core::iter::traits::iterator::Iterator<Item = alloc::string::String> + \
                 core::marker::Send + core::marker::Sync, alloc::alloc::Global>",
                None
            ),
            "Box<dyn Iterator<Item = String> + Send + Sync>"
        );
        assert_eq!(
            format_rust_type_name("&(dyn my_app::Handler + core::marker::Send)", Some("my_app")),
            "&(dyn Handler + Send)"
        );
        assert_eq!(
            format_rust_type_name(
                "<my_app::Iter as core::iter::traits::iterator::Iterator>::Item",
                Some("my_app")
            ),
            "<Iter as Iterator>::Item"
        );
    }

    #[test]
    fn collisions_keep_full_names_across_batch_and_within_one_type()
    {
        // Two distinct `Result` types shown together: both keep full names, while
        // non-colliding `String` still shortens.
        let shown = format_rust_type_names(
            &["core::result::Result<u32, alloc::string::String>", "my_app::Result<u32>"],
            Some("my_app"),
        );
        assert_eq!(shown, vec!["core::result::Result<u32, String>", "my_app::Result<u32>",]);

        // Nested collision: `my_app::String` inside `Vec` collides with `alloc::string::String`.
        let nested = format_rust_type_names(
            &[
                "alloc::vec::Vec<my_app::String, alloc::alloc::Global>",
                "alloc::string::String",
            ],
            Some("my_app"),
        );
        assert_eq!(nested, vec!["Vec<my_app::String>", "alloc::string::String"]);

        // Same canonical path shown twice is NOT a collision.
        let same = format_rust_type_names(
            &[
                "alloc::vec::Vec<u8, alloc::alloc::Global>",
                "alloc::vec::Vec<i32, alloc::alloc::Global>",
            ],
            Some("my_app"),
        );
        assert_eq!(same, vec!["Vec<u8>", "Vec<i32>"]);

        // Dropped default allocator (`alloc::alloc::Global`) does not collide with `my_app::Global`.
        let no_false_collision = format_rust_type_names(
            &["alloc::vec::Vec<u8, alloc::alloc::Global>", "my_app::Global"],
            Some("my_app"),
        );
        assert_eq!(no_false_collision, vec!["Vec<u8>", "Global"]);

        // Self-collision within a single type.
        assert_eq!(
            format_rust_type_name(
                "core::result::Result<my_app::Result<u8>, alloc::string::String>",
                Some("my_app")
            ),
            "core::result::Result<my_app::Result<u8>, String>"
        );

        // `std` HashMap vs `hashbrown` HashMap shown together: both keep full paths.
        let maps = format_rust_type_names(
            &[
                "std::collections::hash::map::HashMap<alloc::string::String, i32, std::hash::random::RandomState>",
                "hashbrown::map::HashMap<alloc::string::String, i32, hashbrown::DefaultHashBuilder, alloc::alloc::Global>",
            ],
            None,
        );
        assert_eq!(
            maps,
            vec![
                "std::collections::hash::map::HashMap<String, i32>",
                "hashbrown::map::HashMap<String, i32>",
            ]
        );
    }

    #[test]
    fn display_type_name_reads_model_and_leaves_full_name_intact()
    {
        let full = "alloc::vec::Vec<core::option::Option<u32>, alloc::alloc::Global>";
        let ty = Type {
            die: DieOffset(1),
            name: Some(full.to_owned()),
            size: Some(24),
            alignment: Some(8),
            declaration: false,
            kind: TypeKind::Base(BaseEncoding::Unsigned),
        };
        assert_eq!(display_type_name(&ty, None).as_deref(), Some("Vec<Option<u32>>"));
        assert_eq!(ty.name.as_deref(), Some(full), "full DWARF name stays available");

        let unnamed = Type {
            die: DieOffset(2),
            name: None,
            size: None,
            alignment: None,
            declaration: false,
            kind: TypeKind::Unspecified,
        };
        assert_eq!(display_type_name(&unnamed, None), None);
    }
}
