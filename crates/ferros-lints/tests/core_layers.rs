//! Layering inside `ferros-core` (#524, #525): a lower module never names a module above it.
//!
//! `types` is the lowest layer: addresses, process and register types, build identity
//! and `same_build`. `objfile` sits on `types`: the format-neutral image questions,
//! including how an image maps (`ImageMapping`, `ImageSegment`) and the stamps of the
//! files a load reads (`LoadInputs`). `symbols` (DWARF) sits on both. `values` (types,
//! statics, value formatting) sits on `symbols`: it keeps its per-image indexes in the
//! image's opaque extension slot, so `symbols` never names it. Each row of [`LAYERS`]
//! names a module and the modules it must not name. `error`, `backend` and `arch` sit below
//! `objfile` (it returns `error` results), so they must not reach `objfile` or above (#545).
//!
//! [`LAYERS`] checks the pairs it lists. `core_module_graph_has_no_cycles` checks the whole
//! graph (#549): it builds the import graph of every top-level module from code and fails on
//! any cycle. In it a doc link is not an edge, so a lower module may link a higher one in
//! its docs. The order it allows, lowest first: `report`, `types`, `error`, `arch`,
//! `backend`, `objfile`, `runtime`, `symbols`, `values`, `async_rt`, `breakpoints`,
//! `session`.
//!
//! A module is named by a `crate::` path (including a `use crate::{...}` group and an
//! intra-doc link), by a `super::` chain that climbs to the crate root, or by a crate-root
//! re-export (`crate::SymbolCache`) of an item from the higher module. The check reads
//! source text only, so it runs on every OS through `just check-boundary`.

#![cfg_attr(
    test,
    allow(clippy::string_slice, reason = "tests slice text they built; a panic fails the test")
)]

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// Visibilities a crate-root re-export can carry.
const REEXPORT_VISIBILITIES: &[&str] = &["pub", "pub(crate)", "pub(in crate)", "pub(super)", "pub(self)"];

/// `(module, modules it must not name)`.
const LAYERS: &[(&str, &[&str])] = &[
    ("types", &["objfile", "symbols", "values"]),
    ("objfile", &["symbols", "values"]),
    ("symbols", &["values"]),
    // `error` (with `BackendError`, #549) sits on `types` only; `arch` and `backend` use it,
    // `backend` uses `arch`, and `objfile` uses `error`. None of them may reach back up to
    // `objfile` or above. These rows count doc links too, so a module a row's docs link
    // (`error` links `session`, `arch` links `backend`) is left out of it;
    // `core_module_graph_has_no_cycles` orders them by code (#545, #549).
    ("error", &["objfile", "symbols", "values", "runtime", "breakpoints"]),
    ("backend", &["symbols", "values", "runtime", "breakpoints", "session"]),
    ("arch", &["symbols", "values", "runtime", "breakpoints", "session"]),
];

/// Whether `relative` (a path under `src/`) is in module `module`: `module/...` or `module.rs`.
fn in_module(relative: &Path, module: &str) -> bool
{
    relative.starts_with(module) || relative == Path::new(&format!("{module}.rs"))
}

fn core_src() -> PathBuf
{
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../ferros-core/src")
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>)
{
    let entries = fs::read_dir(dir).unwrap_or_else(|err| panic!("read_dir {}: {err}", dir.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
}

fn ident_char(c: char) -> bool
{
    c.is_alphanumeric() || c == '_'
}

fn leading_ident(text: &str) -> &str
{
    let end = text.find(|c: char| !ident_char(c)).unwrap_or(text.len());
    &text[..end]
}

/// How many `super::` reach the crate root from `relative` (a path under `src/`):
/// `types/mod.rs` is module `types` (one), `types/stack.rs` is `types::stack` (two).
fn depth(relative: &Path) -> usize
{
    let parts = relative.components().count();
    if relative.file_name().is_some_and(|name| name == "mod.rs") {
        parts - 1
    } else {
        parts
    }
}

/// The text inside the `{` that opens `text`, up to its matching `}`.
fn group_body(text: &str) -> &str
{
    let mut level = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '{' => level += 1,
            '}' => {
                level -= 1;
                if level == 0 {
                    return &text[1..at];
                }
            }
            _ => {}
        }
    }
    &text[1..]
}

/// Each top-level item of a `use` group body, trimmed.
fn group_items(body: &str) -> Vec<&str>
{
    let mut items = Vec::new();
    let mut level = 0usize;
    let mut start = 0;
    for (at, c) in body.char_indices() {
        match c {
            '{' => level += 1,
            '}' => level = level.saturating_sub(1),
            ',' if level == 0 => {
                items.push(body[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    items.push(body[start..].trim());
    items.retain(|item| !item.is_empty());
    items
}

fn push_masked(text: &str, out: &mut String)
{
    for c in text.chars() {
        out.push(if c == '\n' { '\n' } else { ' ' });
    }
}

fn raw_string_end(bytes: &[u8], start: usize) -> Option<usize>
{
    let mut j = start;
    if matches!(bytes.get(j), Some(b'b' | b'c')) {
        j += 1;
    }
    if bytes.get(j) != Some(&b'r') {
        return None;
    }
    j += 1;
    let mut hashes = 0usize;
    while bytes.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if bytes.get(j) != Some(&b'"') {
        return None;
    }
    j += 1;
    while j < bytes.len() {
        if bytes[j] == b'"' && bytes[j + 1..].iter().take(hashes).filter(|&&b| b == b'#').count() == hashes {
            return Some(j + 1 + hashes);
        }
        j += 1;
    }
    Some(bytes.len())
}

/// Whether doc comments (`///`, `//!`, `/**`, `/*!`) stay visible to path scanning or are
/// masked like plain comments.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Docs
{
    /// Keep doc comments: an intra-doc link names a module ([`LAYERS`]).
    Keep,
    /// Mask doc comments too: only code names a module ([`import_graph`]).
    Mask,
}

/// Replace non-doc comments (`//`, `/* */`) and string/char literals with spaces,
/// preserving newlines so line numbers stay exact. Doc comments are kept or masked as
/// `docs` says.
fn mask_comments_and_strings(text: &str, docs: Docs) -> String
{
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"//") {
            let end = bytes[i..].iter().position(|&b| b == b'\n').map_or(bytes.len(), |p| i + p);
            let is_doc =
                bytes[i..].starts_with(b"//!") || (bytes[i..].starts_with(b"///") && bytes.get(i + 3) != Some(&b'/'));
            if is_doc && docs == Docs::Keep {
                out.push_str(&text[i..end]);
            } else {
                push_masked(&text[i..end], &mut out);
            }
            i = end;
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            let is_doc = bytes[i..].starts_with(b"/*!")
                || (bytes[i..].starts_with(b"/**") && !matches!(bytes.get(i + 3), Some(b'*' | b'/')));
            let mut j = i + 2;
            let mut depth = 1usize;
            while j < bytes.len() && depth > 0 {
                if bytes[j..].starts_with(b"/*") {
                    depth += 1;
                    j += 2;
                } else if bytes[j..].starts_with(b"*/") {
                    depth -= 1;
                    j += 2;
                } else {
                    j += 1;
                }
            }
            if is_doc && docs == Docs::Keep {
                out.push_str(&text[i..j]);
            } else {
                push_masked(&text[i..j], &mut out);
            }
            i = j;
            continue;
        }
        let prev_is_ident = text[..i].chars().next_back().is_some_and(ident_char);
        if !prev_is_ident && let Some(end) = raw_string_end(bytes, i) {
            push_masked(&text[i..end], &mut out);
            i = end;
            continue;
        }
        if bytes[i] == b'"' || (!prev_is_ident && matches!(bytes[i], b'b' | b'c') && bytes.get(i + 1) == Some(&b'"')) {
            let mut j = if bytes[i] == b'"' { i + 1 } else { i + 2 };
            while j < bytes.len() {
                if bytes[j] == b'\\' {
                    j += 1;
                    if j < bytes.len() {
                        j += text[j..].chars().next().map_or(1, char::len_utf8);
                    }
                } else if bytes[j] == b'"' {
                    j += 1;
                    break;
                } else {
                    j += text[j..].chars().next().map_or(1, char::len_utf8);
                }
            }
            push_masked(&text[i..j], &mut out);
            i = j;
            continue;
        }
        if bytes[i] == b'\'' {
            if bytes.get(i + 1) == Some(&b'\\') {
                let limit = (i + 12).min(bytes.len());
                if let Some(rel_end) = bytes[i + 2..limit].iter().position(|&b| b == b'\'' || b == b'\n')
                    && bytes[i + 2 + rel_end] == b'\''
                {
                    let end = i + 2 + rel_end + 1;
                    push_masked(&text[i..end], &mut out);
                    i = end;
                    continue;
                }
            } else if let Some(ch) = text[i + 1..].chars().next()
                && ch != '\''
                && ch != '\n'
            {
                let close = i + 1 + ch.len_utf8();
                if bytes.get(close) == Some(&b'\'') {
                    let end = close + 1;
                    push_masked(&text[i..end], &mut out);
                    i = end;
                    continue;
                }
            }
        }
        let ch = text[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Consume a leading `self::`/`super::` chain at the start of `rest` and return its byte
/// length and how many levels it climbs.
fn relative_chain(rest: &str) -> (usize, usize)
{
    let mut len = 0;
    let mut supers = 0usize;
    loop {
        let tail = &rest[len..];
        if tail.starts_with("self::") {
            len += "self::".len();
        } else if tail.starts_with("super::") {
            len += "super::".len();
            supers += 1;
        } else {
            break;
        }
    }
    (len, supers)
}

/// The crate-root names that `path` reaches, given that the path before it has climbed
/// `climbed` of the `depth` levels to the crate root (`None`: it is already there). A
/// partial climb continues into each item of a `{...}` group, so from depth two
/// `use super::{super::symbols::X}` reaches `symbols`.
fn heads_after(path: &str, climbed: Option<usize>, depth: usize, out: &mut Vec<String>)
{
    let (path, climbed) = match climbed {
        None => (path, depth),
        Some(climbed) => {
            let (len, supers) = relative_chain(path);
            (&path[len..], climbed + supers)
        }
    };
    if climbed > depth {
        return;
    }
    if path.starts_with('{') {
        // Each item continues the climb: `self::` stays, `super::` climbs further.
        for item in group_items(group_body(path)) {
            heads_after(item, Some(climbed), depth, out);
        }
    } else {
        let head = leading_ident(path);
        if climbed == depth && !head.is_empty() {
            out.push(head.to_owned());
        }
    }
}

/// Every crate-root name `text` refers to, with its 1-based line: the first segment
/// after `crate::`, or after a `self::`/`super::` chain that climbs `depth` levels to
/// the crate root, expanded through `{...}` groups. Doc comments count as `docs` says.
fn root_names(text: &str, depth: usize, docs: Docs) -> Vec<(usize, String)>
{
    let text = mask_comments_and_strings(text, docs);
    let mut names = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let before = text[..at].chars().next_back();
        let starts_path = !before.is_some_and(|c| ident_char(c) || c == ':');
        let (len, climbed) = if !starts_path {
            (0, None)
        } else if rest.starts_with("crate::") {
            ("crate::".len(), None)
        } else if depth > 0 && (rest.starts_with("self::") || rest.starts_with("super::")) {
            (relative_chain(rest).0, Some(0))
        } else {
            (0, None)
        };
        if len == 0 {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        }
        let line = text[..at].matches('\n').count() + 1;
        let mut heads = Vec::new();
        match climbed {
            None => heads_after(&rest[len..], None, depth, &mut heads),
            Some(_) => heads_after(rest, Some(0), depth, &mut heads),
        }
        names.extend(heads.into_iter().map(|head| (line, head)));
        // Skip a following `{...}` group too: `heads_after` already followed the climb into
        // it, and rescanning an inner `super::` chain from zero would misreport it.
        let after = &rest[len..];
        at += len
            + if after.starts_with('{') {
                group_body(after).len() + 2
            } else {
                0
            };
    }
    names
}

/// The names `lib.rs` re-exports at the crate root from `module`
/// (`pub use module::...;` or `pub use crate::module::...;`, also with `pub(crate)` or
/// another restricted visibility).
fn root_reexports(lib: &str, module: &str) -> Vec<String>
{
    let lib = mask_comments_and_strings(lib, Docs::Keep);
    let mut names = Vec::new();
    let needles: Vec<String> = REEXPORT_VISIBILITIES
        .iter()
        .flat_map(|vis| [format!("{vis} use {module}::"), format!("{vis} use crate::{module}::")])
        .collect();
    for needle in &needles {
        for line_start in lib.match_indices(needle).map(|(at, _)| at) {
            let statement = &lib[line_start + needle.len()..];
            let statement = &statement[..statement.find(';').unwrap_or(statement.len())];
            let mut rest = statement;
            while let Some(start) = rest.find(|c: char| c.is_alphabetic() || c == '_') {
                let ident = leading_ident(&rest[start..]);
                let after = rest[start + ident.len()..].trim_start();
                if !after.starts_with(':') && !matches!(ident, "as" | "self") {
                    names.push(ident.to_owned());
                }
                rest = &rest[start + ident.len()..];
            }
        }
    }
    names
}

/// Violations in `files` (paths relative to `src/`, with their text) against [`LAYERS`].
fn layer_violations(lib: &str, files: &[(PathBuf, String)]) -> Vec<String>
{
    let mut report = Vec::new();
    for &(lower, forbidden) in LAYERS {
        let reexports: Vec<(String, &str)> = forbidden
            .iter()
            .flat_map(|&module| root_reexports(lib, module).into_iter().map(move |name| (name, module)))
            .collect();
        for (relative, text) in files {
            if !in_module(relative, lower) {
                continue;
            }
            for (line, name) in root_names(text, depth(relative), Docs::Keep) {
                let higher = forbidden.iter().copied().find(|&module| module == name).or_else(|| {
                    reexports
                        .iter()
                        .find(|(reexport, _)| *reexport == name)
                        .map(|&(_, module)| module)
                });
                if let Some(higher) = higher {
                    // Built in pieces: one `format!` with every argument trips `large_stack_arrays`.
                    let mut diagnostic = format!("crates/ferros-core/src/{}:{line}: ", relative.display());
                    write!(diagnostic, "`{lower}` must not name `{higher}`").expect("write diagnostic");
                    write!(diagnostic, " (via `{name}`)").expect("write diagnostic");
                    report.push(diagnostic);
                }
            }
        }
    }
    report
}

/// One import from one top-level module to another: the first place it is seen.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Edge
{
    from: String,
    to: String,
    /// `path:line` under `crates/ferros-core/src/`.
    at: String,
}

/// The top-level modules `lib.rs` declares (`mod name;`, with any visibility), sorted.
fn top_modules(lib: &str) -> Vec<String>
{
    let lib = mask_comments_and_strings(lib, Docs::Mask);
    let mut modules: Vec<String> = lib
        .lines()
        .filter_map(|line| {
            let line = line.trim();
            let rest = line.strip_suffix(';')?;
            let at = rest.find("mod ")?;
            let (vis, name) = (rest[..at].trim(), rest[at + "mod ".len()..].trim());
            (vis.is_empty() || vis.starts_with("pub")).then(|| leading_ident(name).to_owned())
        })
        .filter(|name| !name.is_empty())
        .collect();
    modules.sort_unstable();
    modules.dedup();
    modules
}

/// The module import graph of the crate's top-level modules: one [`Edge`] per ordered pair,
/// at its first occurrence in `files` order. An edge is a `crate::` path, a `super::` chain
/// that climbs to the crate root, or a crate-root re-export (`crate::Session`), in code only:
/// doc comments are masked, so an intra-doc link names a module without making an edge.
/// `lib.rs` is the root, not a module, and is not read.
fn import_graph(lib: &str, files: &[(PathBuf, String)]) -> Vec<Edge>
{
    let modules = top_modules(lib);
    let reexports: Vec<(String, &str)> = modules
        .iter()
        .flat_map(|module| {
            root_reexports(lib, module)
                .into_iter()
                .map(move |name| (name, module.as_str()))
        })
        .collect();
    let mut edges: Vec<Edge> = Vec::new();
    for (relative, text) in files {
        let Some(from) = modules.iter().find(|module| in_module(relative, module)) else {
            continue;
        };
        for (line, name) in root_names(text, depth(relative), Docs::Mask) {
            let to = modules.iter().map(String::as_str).find(|&module| module == name).or_else(|| {
                reexports
                    .iter()
                    .find(|(reexport, _)| *reexport == name)
                    .map(|&(_, module)| module)
            });
            let Some(to) = to else { continue };
            if to == from || edges.iter().any(|edge| edge.from == *from && edge.to == to) {
                continue;
            }
            edges.push(Edge {
                from: from.clone(),
                to: to.to_owned(),
                at: format!("{}:{line}", relative.display()),
            });
        }
    }
    edges
}

/// Every module `start` reaches through `edges`, `start` included.
fn reachable<'a>(edges: &'a [Edge], start: &'a str) -> Vec<&'a str>
{
    let mut seen = vec![start];
    let mut next = vec![start];
    while let Some(node) = next.pop() {
        for edge in edges.iter().filter(|edge| edge.from == node) {
            if !seen.contains(&edge.to.as_str()) {
                seen.push(&edge.to);
                next.push(&edge.to);
            }
        }
    }
    seen
}

/// The strongly connected components of `edges` with more than one module, each sorted, in
/// order of their first module.
fn cycles(edges: &[Edge]) -> Vec<Vec<String>>
{
    let mut nodes: Vec<&str> = edges.iter().flat_map(|edge| [edge.from.as_str(), edge.to.as_str()]).collect();
    nodes.sort_unstable();
    nodes.dedup();
    // Two modules share a component when each reaches the other.
    let reaches: Vec<(&str, Vec<&str>)> = nodes.iter().map(|&node| (node, reachable(edges, node))).collect();
    let mut components: Vec<Vec<String>> = Vec::new();
    for (node, reached) in &reaches {
        if components
            .iter()
            .any(|component| component.iter().any(|member| member == node))
        {
            continue;
        }
        let component: Vec<String> = reaches
            .iter()
            .filter(|(other, back)| reached.contains(other) && back.contains(node))
            .map(|(other, _)| (*other).to_owned())
            .collect();
        if component.len() > 1 {
            components.push(component);
        }
    }
    components
}

/// One line per cycle: its modules, then every edge between them with an example `file:line`.
fn cycle_report(edges: &[Edge]) -> Vec<String>
{
    cycles(edges)
        .into_iter()
        .map(|component| {
            let mut line = format!("cycle between {}:", component.join(", "));
            for edge in edges
                .iter()
                .filter(|edge| component.contains(&edge.from) && component.contains(&edge.to))
            {
                write!(line, " {} -> {} (crates/ferros-core/src/{});", edge.from, edge.to, edge.at)
                    .expect("write diagnostic");
            }
            line
        })
        .collect()
}

/// Every `.rs` file under ferros-core's `src/`, relative to it, with its text, sorted.
fn core_files() -> Vec<(PathBuf, String)>
{
    let src = core_src();
    let mut paths = Vec::new();
    rust_files(&src, &mut paths);
    paths.sort_unstable();
    paths
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            (path.strip_prefix(&src).expect("path under src").to_path_buf(), text)
        })
        .collect()
}

/// C5 of #518 (#549): ferros-core's top-level modules form a layered graph. Any import
/// cycle, however long, fails here, not only the pairs [`LAYERS`] lists. Doc-link-only
/// edges are allowed: a lower module may link a higher one in its docs.
#[test]
fn core_module_graph_has_no_cycles()
{
    let lib = fs::read_to_string(core_src().join("lib.rs")).expect("read lib.rs");
    let modules = top_modules(&lib);
    assert_eq!(
        modules.join(" "),
        "arch async_rt backend breakpoints error objfile report runtime session symbols types values",
        "lib.rs modules changed: place the new module in this file's layer order"
    );
    let edges = import_graph(&lib, &core_files());
    assert!(
        edges.iter().any(|edge| edge.from == "session" && edge.to == "backend"),
        "the graph has no `session -> backend` edge; the scan found nothing: {edges:?}"
    );
    let report = cycle_report(&edges);
    assert!(report.is_empty(), "\nferros-core module cycles:\n{}", report.join("\n"));
    let upward = upward_edges(&edges, LAYER_ORDER);
    assert!(
        upward.is_empty(),
        "\nferros-core imports against the layer order:\n{}",
        upward.join("\n")
    );
}

/// ferros-core's top-level modules, lowest first. A module imports only modules before it.
const LAYER_ORDER: &[&str] = &[
    "report",
    "types",
    "error",
    "arch",
    "backend",
    "objfile",
    "runtime",
    "symbols",
    "values",
    // Async runtimes read stacks and memory through a trait `session` implements.
    "async_rt",
    "breakpoints",
    "session",
];

/// Every edge whose target is not below its source in `order`, with its `file:line`.
fn upward_edges(edges: &[Edge], order: &[&str]) -> Vec<String>
{
    let rank = |module: &str| order.iter().position(|&layer| layer == module);
    edges
        .iter()
        .filter(|edge| match (rank(&edge.from), rank(&edge.to)) {
            (Some(from), Some(to)) => to >= from,
            _ => true,
        })
        .map(|edge| {
            // Built in pieces: one `format!` with every argument trips `large_stack_arrays`.
            let mut line = format!("{} -> {} (crates/ferros-core/src/{})", edge.from, edge.to, edge.at);
            write!(line, ": `{}` is not below `{}`", edge.to, edge.from).expect("write diagnostic");
            line
        })
        .collect()
}

#[test]
fn layer_order_lists_every_module_and_flags_an_upward_edge()
{
    let lib = fs::read_to_string(core_src().join("lib.rs")).expect("read lib.rs");
    let mut listed: Vec<&str> = LAYER_ORDER.to_vec();
    listed.sort_unstable();
    assert_eq!(
        listed.join(" "),
        top_modules(&lib).join(" "),
        "LAYER_ORDER and lib.rs modules differ"
    );
    let edges = vec![
        Edge {
            from: "objfile".into(),
            to: "error".into(),
            at: "objfile/mapping.rs:5".into(),
        },
        Edge {
            from: "arch".into(),
            to: "objfile".into(),
            at: "arch/mod.rs:9".into(),
        },
    ];
    assert_eq!(
        upward_edges(&edges, LAYER_ORDER),
        vec!["arch -> objfile (crates/ferros-core/src/arch/mod.rs:9): `objfile` is not below `arch`"]
    );
}

#[test]
fn cycle_check_flags_a_synthetic_two_module_cycle()
{
    const LIB: &str = "pub mod low;\npub mod high;\nmod top;\npub use high::Engine;\n";
    const FILES: &[(&str, &str)] = &[
        (
            "low/mod.rs",
            "//! [`Engine`](crate::high::Engine) is only linked.\nuse crate::Engine;\n",
        ),
        ("high/mod.rs", "use super::low::Thing;\n"),
        ("high/deep.rs", "use super::super::low::Other;\n"),
        ("top.rs", "use crate::{high::Engine, low::Thing};\n"),
    ];
    let files: Vec<(PathBuf, String)> = FILES
        .iter()
        .map(|&(path, text)| (PathBuf::from(path), text.to_owned()))
        .collect();
    let edges = import_graph(LIB, &files);
    assert_eq!(
        cycle_report(&edges),
        vec![
            "cycle between high, low: low -> high (crates/ferros-core/src/low/mod.rs:2); high -> low \
             (crates/ferros-core/src/high/mod.rs:1);"
        ]
    );
    // Without the code import only the doc link is left, and that is not an edge.
    let mut files = files;
    files[0].1 = "//! [`Engine`](crate::high::Engine) is only linked.\n".to_owned();
    let edges = import_graph(LIB, &files);
    assert!(cycle_report(&edges).is_empty(), "{edges:?}");
    assert_eq!(
        edges
            .iter()
            .map(|edge| format!("{} -> {}", edge.from, edge.to))
            .collect::<Vec<_>>(),
        vec!["high -> low", "top -> high", "top -> low"]
    );
}

#[test]
fn cycle_check_flags_a_longer_cycle()
{
    const LIB: &str = "mod a;\nmod b;\nmod c;\nmod d;\n";
    const FILES: &[(&str, &str)] = &[
        ("a.rs", "use crate::b::X;\n"),
        ("b.rs", "use crate::c::Y;\n"),
        ("c.rs", "fn f(_: crate::a::Z) {}\n"),
        ("d.rs", "use crate::a::Z;\n"),
    ];
    let files: Vec<(PathBuf, String)> = FILES
        .iter()
        .map(|&(path, text)| (PathBuf::from(path), text.to_owned()))
        .collect();
    assert_eq!(
        cycle_report(&import_graph(LIB, &files)),
        vec![
            "cycle between a, b, c: a -> b (crates/ferros-core/src/a.rs:1); b -> c (crates/ferros-core/src/b.rs:1); c -> a \
             (crates/ferros-core/src/c.rs:1);"
        ]
    );
}

#[test]
fn core_modules_respect_their_layers()
{
    let src = core_src();
    let mut paths = Vec::new();
    rust_files(&src, &mut paths);
    paths.sort_unstable();
    let files: Vec<(PathBuf, String)> = paths
        .into_iter()
        .map(|path| {
            let text = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()));
            (path.strip_prefix(&src).expect("path under src").to_path_buf(), text)
        })
        .collect();
    for &(lower, _) in LAYERS {
        assert!(
            files.iter().any(|(relative, _)| in_module(relative, lower)),
            "no files found for layer `{lower}`"
        );
    }
    let lib = fs::read_to_string(src.join("lib.rs")).expect("read lib.rs");
    assert!(
        !root_reexports(&lib, "symbols").is_empty(),
        "lib.rs root re-exports from `symbols` were not found; the re-export rule would check nothing"
    );
    let report = layer_violations(&lib, &files);
    assert!(report.is_empty(), "\nferros-core layering violated:\n{}", report.join("\n"));
}

#[test]
fn layer_check_flags_each_way_of_naming_a_higher_module()
{
    const LIB: &str = "pub mod symbols;\npub use symbols::{SymbolCache, SymbolFrame};\npub use \
                       crate::symbols::CrateReexport;\npub(crate) use crate::symbols::PubCrate;\npub(in crate) use \
                       crate::symbols::InCrate;\npub(crate) use symbols::Plain;\npub use types::Address;\n";
    const FILES: &[(&str, &str)] = &[
        ("types/a.rs", "use crate::symbols::image::BinaryImage;\n"),
        (
            "types/b.rs",
            "use crate::{\n    objfile::LoadInputs,\n    types::Address,\n};\n",
        ),
        ("types/c.rs", "use super::super::symbols::SymbolCache;\n"),
        (
            "types/via_self.rs",
            "use self::super::super::symbols::SymbolCache as ViaSelf;\n",
        ),
        (
            "types/grouped_comment.rs",
            "use crate::{\n    // note\n    symbols::SymbolCache,\n};\n",
        ),
        (
            "types/grouped_block_comment.rs",
            "use crate::{\n    /* note, {fake} */\n    objfile::ObjectFormat,\n};\n",
        ),
        ("types/split_climb.rs", "use super::{super::symbols::X};\n"),
        (
            "types/inner_chain.rs",
            "use super::{super::super::symbols::Overshoot};\nuse self::{super::super::symbols::Once};\n",
        ),
        (
            "types/self_in_group.rs",
            "use super::super::{self::symbols::X};\nuse crate::{self::objfile::Y};\n",
        ),
        ("types/d.rs", "/// [`ObjectFormat`](crate::objfile::ObjectFormat)\n"),
        ("types/mod.rs", "fn f(_: &super::objfile::ImageMapping) {}\n"),
        ("objfile/e.rs", "fn f(_: crate::SymbolCache) {}\n"),
        ("objfile/crate_reexport.rs", "fn f(_: crate::CrateReexport) {}\n"),
        (
            "objfile/restricted_reexport.rs",
            "fn f(_: crate::PubCrate, _: crate::InCrate, _: crate::Plain) {}\n",
        ),
        (
            "objfile/f.rs",
            "use crate::{error::Result, symbols::{ImageId, BinaryImage}};\n",
        ),
        // Allowed: lower modules, a submodule that shares a higher module's name, another
        // crate's path, plain comments, string literals, and a module outside the table.
        ("types/stack.rs", "use super::symbols::SymbolName;\nuse super::Address;\n"),
        (
            "types/other.rs",
            "use self::symbols::X;\nuse my_crate::symbols::Y;\nuse super::{symbols::Z};\n",
        ),
        (
            "types/comments_and_strings.rs",
            "// crate::symbols::SymbolCache\n/* crate::objfile::ObjectFormat */\nlet s = \
             \"crate::objfile::ObjectFormat\";\nlet r = r#\"crate::symbols::SymbolCache\"#;\nlet q = '\"';\nlet t = \
             \"crate::objfile::ObjectFormat\";\n",
        ),
        (
            "objfile/g.rs",
            "use crate::types::{Address, BuildIdentity};\nuse super::LoadInputs;\n",
        ),
        (
            "symbols/h.rs",
            "use crate::objfile::ImageMapping;\nuse crate::types::Address;\n",
        ),
    ];
    let files: Vec<(PathBuf, String)> = FILES
        .iter()
        .map(|&(path, text)| (PathBuf::from(path), text.to_owned()))
        .collect();
    let report = layer_violations(LIB, &files);
    assert_eq!(
        report,
        vec![
            "crates/ferros-core/src/types/a.rs:1: `types` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/types/b.rs:1: `types` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/types/c.rs:1: `types` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/types/via_self.rs:1: `types` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/types/grouped_comment.rs:1: `types` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/types/grouped_block_comment.rs:1: `types` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/types/split_climb.rs:1: `types` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/types/inner_chain.rs:2: `types` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/types/self_in_group.rs:1: `types` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/types/self_in_group.rs:2: `types` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/types/d.rs:1: `types` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/types/mod.rs:1: `types` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/objfile/e.rs:1: `objfile` must not name `symbols` (via `SymbolCache`)",
            "crates/ferros-core/src/objfile/crate_reexport.rs:1: `objfile` must not name `symbols` (via `CrateReexport`)",
            "crates/ferros-core/src/objfile/restricted_reexport.rs:1: `objfile` must not name `symbols` (via `PubCrate`)",
            "crates/ferros-core/src/objfile/restricted_reexport.rs:1: `objfile` must not name `symbols` (via `InCrate`)",
            "crates/ferros-core/src/objfile/restricted_reexport.rs:1: `objfile` must not name `symbols` (via `Plain`)",
            "crates/ferros-core/src/objfile/f.rs:1: `objfile` must not name `symbols` (via `symbols`)",
        ]
    );
}

#[test]
fn layer_check_flags_symbols_naming_values()
{
    const LIB: &str = "pub mod symbols;\npub mod values;\npub use symbols::SymbolCache;\npub use values::FormatOptions;\n";
    const FILES: &[(&str, &str)] = &[
        ("symbols/image.rs", "use crate::values::types::TypeTable;\n"),
        (
            "symbols/doc_link.rs",
            "/// See [`values::statics`](crate::values::statics).\n",
        ),
        ("symbols/climb.rs", "fn f(_: &super::super::values::ImageValues) {}\n"),
        ("symbols/reexport.rs", "fn f(_: crate::FormatOptions) {}\n"),
        ("objfile/g.rs", "use crate::values::Path;\n"),
        ("types/h.rs", "fn f(_: crate::FormatOptions) {}\n"),
        // Allowed: `values` naming `symbols`, and `symbols` naming its own re-export.
        ("values/types.rs", "use crate::symbols::{BinaryImage, OwnedDwarf};\n"),
        ("symbols/cache.rs", "fn f(_: crate::SymbolCache) {}\n"),
    ];
    let files: Vec<(PathBuf, String)> = FILES
        .iter()
        .map(|&(path, text)| (PathBuf::from(path), text.to_owned()))
        .collect();
    assert_eq!(
        layer_violations(LIB, &files),
        vec![
            "crates/ferros-core/src/types/h.rs:1: `types` must not name `values` (via `FormatOptions`)",
            "crates/ferros-core/src/objfile/g.rs:1: `objfile` must not name `values` (via `values`)",
            "crates/ferros-core/src/symbols/image.rs:1: `symbols` must not name `values` (via `values`)",
            "crates/ferros-core/src/symbols/doc_link.rs:1: `symbols` must not name `values` (via `values`)",
            "crates/ferros-core/src/symbols/climb.rs:1: `symbols` must not name `values` (via `values`)",
            "crates/ferros-core/src/symbols/reexport.rs:1: `symbols` must not name `values` (via `FormatOptions`)",
        ]
    );
}

#[test]
fn layer_check_flags_error_naming_a_higher_module()
{
    const LIB: &str =
        "pub mod error;\npub mod symbols;\npub use symbols::SymbolCache;\npub use error::{DebuggerError, Result};\n";
    const FILES: &[(&str, &str)] = &[
        (
            "error.rs",
            "use crate::symbols::SourceLookupError;\nfn f(_: crate::SymbolCache) {}\n",
        ),
        (
            "error.rs",
            "/// [`ObjectFormat`](crate::objfile::ObjectFormat)\nuse crate::values::Path;\n",
        ),
        (
            "backend/capture.rs",
            "use crate::error::DebuggerError;\nuse super::super::runtime::TargetRuntime;\n",
        ),
        ("arch/mod.rs", "use super::session::Session;\n"),
        // Allowed: `error` naming `backend` (in docs), a doc link to `session`, its own
        // submodule, and `objfile`, `symbols` and `backend` naming `error` (#549).
        (
            "error.rs",
            "use crate::backend::BackendError;\n/// [`Session`](crate::session::Session)\nuse \
             self::source_lookup::SourceLookupError;\n",
        ),
        ("objfile/mapping.rs", "use crate::error::{DebuggerError, Result};\n"),
        ("symbols/mod.rs", "pub use crate::error::source_lookup::SourceLookupError;\n"),
    ];
    let files: Vec<(PathBuf, String)> = FILES
        .iter()
        .map(|&(path, text)| (PathBuf::from(path), text.to_owned()))
        .collect();
    assert_eq!(
        layer_violations(LIB, &files),
        vec![
            "crates/ferros-core/src/error.rs:1: `error` must not name `symbols` (via `symbols`)",
            "crates/ferros-core/src/error.rs:2: `error` must not name `symbols` (via `SymbolCache`)",
            "crates/ferros-core/src/error.rs:1: `error` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/error.rs:2: `error` must not name `values` (via `values`)",
            "crates/ferros-core/src/backend/capture.rs:2: `backend` must not name `runtime` (via `runtime`)",
            "crates/ferros-core/src/arch/mod.rs:1: `arch` must not name `session` (via `session`)",
        ]
    );
}
