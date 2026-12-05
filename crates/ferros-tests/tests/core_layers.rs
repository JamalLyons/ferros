//! Layering inside `ferros-core` (#524): a lower module never names a module above it.
//!
//! `types` is the lowest layer: addresses, process and register types, build identity
//! and `same_build`. `objfile` sits on `types`: the format-neutral image questions,
//! including how an image maps (`ImageMapping`, `ImageSegment`) and the stamps of the
//! files a load reads (`LoadInputs`). `symbols` (DWARF) sits on both. Each row of
//! [`LAYERS`] names a module and the modules it must not name.
//!
//! A module is named by a `crate::` path (including a `use crate::{...}` group and an
//! intra-doc link), by a `super::` chain that climbs to the crate root, or by a crate-root
//! re-export (`crate::SymbolCache`) of an item from the higher module. The check reads
//! source text only, so it runs on every OS through `just check-boundary`.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

/// `(module, modules it must not name)`.
const LAYERS: &[(&str, &[&str])] = &[("types", &["objfile", "symbols"]), ("objfile", &["symbols"])];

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

/// The first segment of each top-level item of a `use` group body.
fn group_heads(body: &str) -> Vec<&str>
{
    let mut heads = Vec::new();
    let mut level = 0usize;
    let mut start = 0;
    for (at, c) in body.char_indices() {
        match c {
            '{' => level += 1,
            '}' => level = level.saturating_sub(1),
            ',' if level == 0 => {
                heads.push(leading_ident(body[start..].trim_start()));
                start = at + 1;
            }
            _ => {}
        }
    }
    heads.push(leading_ident(body[start..].trim_start()));
    heads.retain(|head| !head.is_empty());
    heads
}

/// Every crate-root name `text` refers to, with its 1-based line: the first segment
/// after `crate::`, or after a `super::` chain of length `depth`, expanded through
/// `{...}` groups.
fn root_names(text: &str, depth: usize) -> Vec<(usize, String)>
{
    let mut names = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let before = text[..at].chars().next_back();
        let prefix = if before.is_some_and(|c| ident_char(c) || c == ':') {
            None
        } else if rest.starts_with("crate::") {
            Some("crate::".len())
        } else if depth > 0 && rest.starts_with(&"super::".repeat(depth)) {
            let len = "super::".len() * depth;
            (!rest[len..].starts_with("super::")).then_some(len)
        } else {
            None
        };
        let Some(len) = prefix else {
            at += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };
        let line = text[..at].matches('\n').count() + 1;
        let path = &rest[len..];
        if path.starts_with('{') {
            names.extend(group_heads(group_body(path)).into_iter().map(|head| (line, head.to_owned())));
        } else {
            let head = leading_ident(path);
            if !head.is_empty() {
                names.push((line, head.to_owned()));
            }
        }
        at += len;
    }
    names
}

/// The names `lib.rs` re-exports at the crate root from `module` (`pub use module::...;`).
fn root_reexports(lib: &str, module: &str) -> Vec<String>
{
    let mut names = Vec::new();
    let needle = format!("pub use {module}::");
    for line_start in lib.match_indices(&needle).map(|(at, _)| at) {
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
            let in_lower = relative.starts_with(lower) || relative == Path::new(&format!("{lower}.rs"));
            if !in_lower {
                continue;
            }
            for (line, name) in root_names(text, depth(relative)) {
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
            files.iter().any(|(relative, _)| relative.starts_with(lower)),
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
    const LIB: &str = "pub mod symbols;\npub use symbols::{SymbolCache, SymbolFrame};\npub use types::Address;\n";
    const FILES: &[(&str, &str)] = &[
        ("types/a.rs", "use crate::symbols::image::BinaryImage;\n"),
        (
            "types/b.rs",
            "use crate::{\n    objfile::LoadInputs,\n    types::Address,\n};\n",
        ),
        ("types/c.rs", "use super::super::symbols::SymbolCache;\n"),
        ("types/d.rs", "/// [`ObjectFormat`](crate::objfile::ObjectFormat)\n"),
        ("types/mod.rs", "fn f(_: &super::objfile::ImageMapping) {}\n"),
        ("objfile/e.rs", "fn f(_: crate::SymbolCache) {}\n"),
        (
            "objfile/f.rs",
            "use crate::{error::Result, symbols::{ImageId, BinaryImage}};\n",
        ),
        // Allowed: lower modules, a submodule that shares a higher module's name, another
        // crate's path, and a module outside the table.
        ("types/stack.rs", "use super::symbols::SymbolName;\nuse super::Address;\n"),
        ("types/other.rs", "use self::symbols::X;\nuse my_crate::symbols::Y;\n"),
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
            "crates/ferros-core/src/types/d.rs:1: `types` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/types/mod.rs:1: `types` must not name `objfile` (via `objfile`)",
            "crates/ferros-core/src/objfile/e.rs:1: `objfile` must not name `symbols` (via `SymbolCache`)",
            "crates/ferros-core/src/objfile/f.rs:1: `objfile` must not name `symbols` (via `symbols`)",
        ]
    );
}
