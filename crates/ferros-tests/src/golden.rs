//! Golden-file snapshot assertions with `FERROS_BLESS=1` updating and path normalization.
//!
//! Golden files live under `crates/ferros-tests/golden/`. Tests normalize volatile fields
//! (repository paths, hex addresses, process/thread IDs, fixture marker line numbers) and
//! call [`assert_golden`]:
//!
//! - Without `FERROS_BLESS=1`, a missing or differing golden file fails the test with a
//!   unified diff.
//! - With `FERROS_BLESS=1`, [`assert_golden`] creates or rewrites the golden file in place.

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

/// Environment variable that switches [`assert_golden`] into bless (rewrite) mode.
pub const BLESS_ENV: &str = "FERROS_BLESS";

/// Number of unchanged context lines shown around each diff hunk.
const DIFF_CONTEXT: usize = 3;

/// Maximum `expected_lines * actual_lines` product for LCS diffing before falling back to
/// a full before/after hunk.
const MAX_LCS_CELLS: usize = 4_000_000;

/// Words followed by a number that changes from run to run, and its placeholder.
const PLACEHOLDERS: &[(&str, &str)] = &[("process ", "<pid>"), ("pid ", "<pid>"), ("thread ", "<tid>")];

/// JSON fields whose numeric values change from run to run, and their placeholders.
const JSON_PLACEHOLDERS: &[(&str, &str)] = &[("\"pid\":", "<pid>"), ("\"thread_id\":", "<tid>")];

/// Whether `FERROS_BLESS=1` is set in the current process environment.
#[must_use]
pub fn is_bless() -> bool
{
    std::env::var_os(BLESS_ENV).is_some_and(|value| value == "1")
}

/// The repository root: two levels above `ferros-tests`'s manifest directory.
///
/// # Panics
///
/// Panics if `CARGO_MANIFEST_DIR` does not have two parent directories.
#[must_use]
pub fn repo_root() -> PathBuf
{
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .unwrap_or_else(|| panic!("no repository root above {}", manifest.display()))
        .to_path_buf()
}

/// The directory containing tracked golden files (`crates/ferros-tests/golden`).
#[must_use]
pub fn golden_dir() -> PathBuf
{
    Path::new(env!("CARGO_MANIFEST_DIR")).join("golden")
}

/// Resolve a golden file name (for example `"cli/launch_hello.txt"`) under [`golden_dir`].
///
/// # Panics
///
/// Panics if `name` is empty, absolute, or contains `..` components.
#[must_use]
pub fn golden_path(name: &str) -> PathBuf
{
    resolve_in_dir(&golden_dir(), name)
}

/// Resolve `name` under `dir`, rejecting absolute paths and parent traversals.
fn resolve_in_dir(dir: &Path, name: &str) -> PathBuf
{
    let rel = Path::new(name);
    assert!(
        !name.is_empty() && !rel.is_absolute(),
        "golden name must be a non-empty relative path, got {name:?}"
    );
    for component in rel.components() {
        assert!(
            matches!(component, Component::Normal(_)),
            "golden name must contain only normal path components, got {name:?}"
        );
    }
    dir.join(rel)
}

/// Replace the repository root path (and its canonicalized form, if different) with `<repo>`.
#[must_use]
pub fn normalize_paths(text: &str) -> String
{
    let root = repo_root();
    let root_str = root.display().to_string();
    let mut out = text.replace(&root_str, "<repo>");
    if let Ok(canonical) = std::fs::canonicalize(&root) {
        let canonical_str = canonical.display().to_string();
        if canonical_str != root_str {
            out = out.replace(&canonical_str, "<repo>");
        }
    }
    out
}

/// Replace volatile numbers in a plain-text transcript: hex numbers become `0x<hex>`, and
/// the number after `process`, `pid` or `thread` becomes `<pid>` or `<tid>`.
#[must_use]
pub fn normalize_ids_and_hex(text: &str) -> String
{
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("0x") {
            let tail = after.trim_start_matches(|c: char| c.is_ascii_hexdigit());
            if tail.len() < after.len() {
                out.push_str("0x<hex>");
                rest = tail;
                continue;
            }
        }
        if let Some((word, placeholder, after)) = PLACEHOLDERS
            .iter()
            .copied()
            .find_map(|(word, placeholder)| Some((word, placeholder, rest.strip_prefix(word)?)))
            .filter(|_| !ends_in_word(&out))
        {
            let tail = after.trim_start_matches(|c: char| c.is_ascii_digit());
            if tail.len() < after.len() {
                out.push_str(word);
                out.push_str(placeholder);
                rest = tail;
                continue;
            }
        }
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

/// Whether `text` ends in the middle of a word (so a keyword match would be a suffix).
fn ends_in_word(text: &str) -> bool
{
    text.chars().last().is_some_and(|c| c.is_alphanumeric() || c == '_')
}

/// Normalize a plain-text transcript for golden comparison: replace repository paths with
/// `<repo>`, hex numbers with `0x<hex>`, and process/thread IDs with `<pid>` / `<tid>`.
#[must_use]
pub fn normalize_transcript(text: &str) -> String
{
    normalize_ids_and_hex(&normalize_paths(text))
}

/// Normalize a JSON-lines transcript for golden comparison: replace repository paths with
/// `<repo>`, hex numbers with `0x<hex>`, and `"pid":<n>` / `"thread_id":<n>` with
/// `<pid>` / `<tid>`.
#[must_use]
pub fn normalize_json(text: &str) -> String
{
    let replaced_root = normalize_paths(text);
    let hex_normalized = normalize_ids_and_hex(&replaced_root);
    let mut out = String::with_capacity(hex_normalized.len());
    let mut rest = hex_normalized.as_str();
    while !rest.is_empty() {
        if let Some((prefix, placeholder, after)) = JSON_PLACEHOLDERS
            .iter()
            .copied()
            .find_map(|(prefix, placeholder)| Some((prefix, placeholder, rest.strip_prefix(prefix)?)))
        {
            let tail = after.trim_start_matches(|c: char| c.is_ascii_digit());
            if tail.len() < after.len() {
                out.push_str(prefix);
                out.push_str(placeholder);
                rest = tail;
                continue;
            }
        }
        let mut chars = rest.chars();
        if let Some(c) = chars.next() {
            out.push(c);
        }
        rest = chars.as_str();
    }
    out
}

/// Normalize a sequence of DAP wire messages into deterministic pretty-printed JSON for
/// golden comparison.
///
/// Replaces volatile `threadId` integers and thread `id` integers inside `threads` arrays
/// with `"<tid>"`, and applies [`normalize_transcript`] to every string value.
///
/// # Panics
///
/// Panics if `serde_json` cannot serialize the normalized messages.
#[cfg(target_os = "macos")]
#[must_use]
pub fn normalize_dap_messages(messages: &[serde_json::Value]) -> String
{
    let normalized: Vec<serde_json::Value> = messages.iter().map(normalize_dap_value).collect();
    let mut pretty = serde_json::to_string_pretty(&normalized).expect("serialize normalized DAP messages");
    pretty.push('\n');
    pretty
}

#[cfg(target_os = "macos")]
fn normalize_dap_value(value: &serde_json::Value) -> serde_json::Value
{
    match value {
        serde_json::Value::String(text) => serde_json::Value::String(normalize_transcript(text)),
        serde_json::Value::Array(items) => serde_json::Value::Array(items.iter().map(normalize_dap_value).collect()),
        serde_json::Value::Object(map) => {
            let mut out = serde_json::Map::with_capacity(map.len());
            for (key, val) in map {
                let next = if key == "threadId" && val.is_i64() {
                    serde_json::Value::String("<tid>".to_owned())
                } else if key == "threads"
                    && let Some(items) = val.as_array()
                {
                    serde_json::Value::Array(items.iter().map(normalize_dap_thread).collect())
                } else {
                    normalize_dap_value(val)
                };
                out.insert(key.clone(), next);
            }
            serde_json::Value::Object(out)
        }
        other => other.clone(),
    }
}

#[cfg(target_os = "macos")]
fn normalize_dap_thread(value: &serde_json::Value) -> serde_json::Value
{
    let serde_json::Value::Object(map) = value else {
        return normalize_dap_value(value);
    };
    let mut out = serde_json::Map::with_capacity(map.len());
    for (key, val) in map {
        let next = if key == "id" && val.is_i64() {
            serde_json::Value::String("<tid>".to_owned())
        } else {
            normalize_dap_value(val)
        };
        out.insert(key.clone(), next);
    }
    serde_json::Value::Object(out)
}

/// Compare `actual` against the golden file `crates/ferros-tests/golden/<name>`.
///
/// When `FERROS_BLESS=1` is set, writes `actual` to the golden file (creating parent
/// directories if needed) and returns. Otherwise, reads the golden file and panics with a
/// unified diff if the file is missing or its contents differ.
///
/// # Panics
///
/// Panics when `name` is invalid, when writing fails in bless mode, or when the golden
/// file is missing or differs from `actual`.
pub fn assert_golden(name: &str, actual: &str)
{
    if let Err(message) = check_golden_in(&golden_dir(), name, actual, is_bless()) {
        panic!("{message}");
    }
}

/// Core implementation of [`assert_golden`], parameterized on directory and bless flag for
/// deterministic unit testing.
fn check_golden_in(dir: &Path, name: &str, actual: &str, bless: bool) -> Result<(), String>
{
    let path = resolve_in_dir(dir, name);
    if bless {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|err| format!("failed to create golden directory {}: {err}", parent.display()))?;
        }
        std::fs::write(&path, actual).map_err(|err| format!("failed to write golden file {}: {err}", path.display()))?;
        return Ok(());
    }

    let expected = match std::fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(format!(
                "missing golden file: {}\nrun with {BLESS_ENV}=1 to create it\n\nactual output:\n{actual}",
                path.display()
            ));
        }
        Err(err) => {
            return Err(format!("failed to read golden file {}: {err}", path.display()));
        }
    };

    if expected == actual {
        return Ok(());
    }

    Err(format_diff(&path, &expected, actual))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffOp<'a>
{
    Equal(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

/// Format a unified diff between `expected` and `actual` with a bless hint.
fn format_diff(path: &Path, expected: &str, actual: &str) -> String
{
    let expected_lines: Vec<&str> = expected.lines().collect();
    let actual_lines: Vec<&str> = actual.lines().collect();
    let ops = diff_lines(&expected_lines, &actual_lines);

    let mut out = String::new();
    let _ = writeln!(out, "golden file mismatch: {}", path.display());
    let _ = writeln!(out, "--- expected ({})", path.display());
    let _ = writeln!(out, "+++ actual");

    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Equal(_))).then_some(idx))
        .collect();

    if changed.is_empty() {
        // Lines match, so only trailing newline presence differs.
        let _ = writeln!(
            out,
            "(line contents match, but trailing newline differs: expected={}, actual={})",
            expected.ends_with('\n'),
            actual.ends_with('\n')
        );
    } else {
        // Group changed indices into hunks with DIFF_CONTEXT surrounding lines.
        let mut hunk_ranges: Vec<(usize, usize)> = Vec::new();
        for idx in changed {
            let start = idx.saturating_sub(DIFF_CONTEXT);
            let end = (idx + DIFF_CONTEXT + 1).min(ops.len());
            if let Some(last) = hunk_ranges.last_mut()
                && start <= last.1
            {
                last.1 = last.1.max(end);
                continue;
            }
            hunk_ranges.push((start, end));
        }

        for (start, end) in hunk_ranges {
            let mut old_line = 1usize;
            let mut new_line = 1usize;
            for op in &ops[..start] {
                match op {
                    DiffOp::Equal(_) => {
                        old_line += 1;
                        new_line += 1;
                    }
                    DiffOp::Delete(_) => old_line += 1,
                    DiffOp::Insert(_) => new_line += 1,
                }
            }
            let old_count = ops[start..end]
                .iter()
                .filter(|op| matches!(op, DiffOp::Equal(_) | DiffOp::Delete(_)))
                .count();
            let new_count = ops[start..end]
                .iter()
                .filter(|op| matches!(op, DiffOp::Equal(_) | DiffOp::Insert(_)))
                .count();
            let _ = write!(out, "@@ -{old_line},{old_count} ");
            let _ = writeln!(out, "+{new_line},{new_count} @@");
            for op in &ops[start..end] {
                match op {
                    DiffOp::Equal(line) => {
                        let _ = writeln!(out, " {line}");
                    }
                    DiffOp::Delete(line) => {
                        let _ = writeln!(out, "-{line}");
                    }
                    DiffOp::Insert(line) => {
                        let _ = writeln!(out, "+{line}");
                    }
                }
            }
        }
    }

    let _ = writeln!(out, "\nrun with {BLESS_ENV}=1 to update golden files");
    out
}

/// Compute a minimal line edit script using LCS dynamic programming.
fn diff_lines<'a>(expected: &[&'a str], actual: &[&'a str]) -> Vec<DiffOp<'a>>
{
    let n = expected.len();
    let m = actual.len();
    if n.saturating_mul(m) > MAX_LCS_CELLS {
        let mut ops = Vec::with_capacity(n + m);
        ops.extend(expected.iter().copied().map(DiffOp::Delete));
        ops.extend(actual.iter().copied().map(DiffOp::Insert));
        return ops;
    }

    let cols = m + 1;
    let mut dp = vec![0u32; (n + 1) * cols];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i * cols + j] = if expected[i] == actual[j] {
                dp[(i + 1) * cols + (j + 1)] + 1
            } else {
                dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
            };
        }
    }

    let mut ops = Vec::with_capacity(n + m);
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if expected[i] == actual[j] {
            ops.push(DiffOp::Equal(expected[i]));
            i += 1;
            j += 1;
        } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
            ops.push(DiffOp::Delete(expected[i]));
            i += 1;
        } else {
            ops.push(DiffOp::Insert(actual[j]));
            j += 1;
        }
    }
    while i < n {
        ops.push(DiffOp::Delete(expected[i]));
        i += 1;
    }
    while j < m {
        ops.push(DiffOp::Insert(actual[j]));
        j += 1;
    }
    ops
}

#[cfg(test)]
mod tests
{
    use super::*;
    use crate::scratch;

    #[test]
    fn bless_creates_and_rewrites_golden_and_check_detects_diff()
    {
        let dir = scratch::create_dir("ferros-golden-unit");
        let name = "sub/sample.txt";

        // Missing file fails with a bless hint.
        let missing = check_golden_in(&dir, name, "line 1\nline 2\n", false).expect_err("missing golden must fail");
        assert!(missing.contains("missing golden file"), "{missing}");
        assert!(missing.contains("FERROS_BLESS=1"), "{missing}");

        // Bless mode creates parent dirs and writes the file.
        check_golden_in(&dir, name, "line 1\nline 2\nline 3\n", true).expect("bless writes golden");
        check_golden_in(&dir, name, "line 1\nline 2\nline 3\n", false).expect("exact match passes");

        // Mismatch fails with a unified diff and bless hint.
        let mismatch = check_golden_in(&dir, name, "line 1\nline TWO\nline 3\n", false).expect_err("mismatch must fail");
        assert!(mismatch.contains("--- expected"), "{mismatch}");
        assert!(mismatch.contains("+++ actual"), "{mismatch}");
        assert!(mismatch.contains("-line 2\n"), "{mismatch}");
        assert!(mismatch.contains("+line TWO\n"), "{mismatch}");
        assert!(mismatch.contains("FERROS_BLESS=1"), "{mismatch}");

        // Bless mode rewrites the existing file.
        check_golden_in(&dir, name, "line 1\nline TWO\nline 3\n", true).expect("bless rewrites golden");
        check_golden_in(&dir, name, "line 1\nline TWO\nline 3\n", false).expect("updated golden matches");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn normalize_transcript_replaces_paths_addresses_pids_and_threads()
    {
        let root = repo_root();
        let text = format!(
            "launched process 4242\nstopped: breakpoint 1 at 0x1000abc (thread 8963)\n  at \
             {}/crates/ferros-tests/fixtures/hello.rs:12\n",
            root.display()
        );
        assert_eq!(
            normalize_transcript(&text),
            "launched process <pid>\nstopped: breakpoint 1 at 0x<hex> (thread <tid>)\n  at \
             <repo>/crates/ferros-tests/fixtures/hello.rs:12\n"
        );
    }

    #[test]
    #[should_panic(expected = "normal path components")]
    fn golden_path_rejects_parent_traversal()
    {
        let _ = golden_path("../escape.txt");
    }

    #[test]
    fn trailing_newline_difference_is_reported()
    {
        let dir = scratch::create_dir("ferros-golden-newline");
        check_golden_in(&dir, "nl.txt", "hello\n", true).expect("bless");
        let err = check_golden_in(&dir, "nl.txt", "hello", false).expect_err("trailing newline mismatch");
        assert!(err.contains("trailing newline differs"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
