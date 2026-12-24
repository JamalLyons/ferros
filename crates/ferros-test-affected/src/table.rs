//! What a changed path that is not covered Rust code selects, and what covered code selects
//! while there is no map.
//!
//! Prefer too many tests to too few: a missing row hides a failure until `just check`. A path
//! without a row runs everything. The tests check the area names against `crates/ferros-tests`.

use crate::filter::Filter;

/// Areas of `crates/ferros-tests/tests/native` that never start the `ferros` binary, so no
/// change to the CLI reaches them.
const ENGINE_ONLY_AREAS: &[&str] = &[
    "async_futures",
    "async_stepping",
    "breakpoints",
    "code_writes",
    "debuginfo",
    "disassemble",
    "error_codes",
    "exit_watcher",
    "fixture_staging",
    "fixtures",
    "live_breakpoints",
    "macos_crate",
    "memory_reads",
    "no_debug_info",
    "non_local_exits",
    "process_group",
    "process_list",
    "replay",
    "sdk",
    "signal_tracing",
    "single_step",
    "smoke",
    "stdio_pty",
    "symbols",
    "symbols_index",
    "threads_stops",
    "types",
    "universal_images",
    "values_query",
];

/// Areas that speak DAP to `ferros dap`.
const DAP_AREAS: &[&str] = &[
    "dap",
    "dap_async",
    "dap_breakpoints",
    "dap_inspect",
    "dap_panics",
    "dap_zed",
    "dlopen_breakpoints",
    "harness",
    "lifecycle",
    "threads_names",
];

/// Areas that use `ferros rpc`, the interactive JSON-lines loop, or its error lines.
const RPC_AREAS: &[&str] = &[
    "backtrace",
    "cargo_targets",
    "cli",
    "cli_json",
    "cli_rpc",
    "error_remedies",
    "harness",
    "lifecycle",
    "mcp",
    "setup",
    "stop_at_main",
    "values_maps",
    "values_tree",
];

/// The packages that depend on `ferros-protocol`, and itself.
pub const PROTOCOL_USERS: &[&str] = &["ferros-protocol", "ferros"];

/// What a path selects.
#[derive(Debug, PartialEq, Eq)]
pub enum Row
{
    Tests(Vec<Filter>),
    /// Nothing here, but `just test-scripts` covers it.
    Scripts,
    Everything,
}

fn package(name: &str) -> Filter
{
    Filter::Package(name.to_owned())
}

fn areas(names: &[&str]) -> Filter
{
    Filter::Areas(names.iter().map(ToString::to_string).collect())
}

fn binary(name: &str) -> Filter
{
    Filter::Binary(format!("ferros-tests::{name}"))
}

/// The first row that matches wins.
pub fn row(path: &str) -> Row
{
    let under = |folders: &[&str]| {
        folders
            .iter()
            .any(|folder| path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/')))
    };
    let is = |files: &[&str]| files.contains(&path);
    let cli = || {
        vec![
            package("ferros"),
            Filter::NotAreas(ENGINE_ONLY_AREAS.iter().map(ToString::to_string).collect()),
        ]
    };

    // Editor and agent files, release notes, CI: no Cargo test reads them.
    if under(&["vendor", ".agents", ".claude", ".cursor", ".github", "changelog.d"]) || is(&["CHANGELOG.md"]) {
        return Row::Tests(Vec::new());
    }
    // Shell scripts that no Cargo test runs; scripts/tests covers them.
    if under(&["scripts/tests", "scripts/test-affected-sample"])
        || is(&[
            "scripts/test-affected-map.sh",
            "scripts/score-pr.sh",
            "scripts/changelog.sh",
            "scripts/docs-drift.sh",
        ])
    {
        return Row::Scripts;
    }
    // Docs: link and structure lints, the generated pages, the error-code page.
    let crate_doc = path.starts_with("crates/")
        && path.split('/').count() == 3
        && (path.ends_with("/AGENTS.md") || path.ends_with("/CLAUDE.md"));
    if under(&["docs", "website"])
        || is(&[
            "AGENTS.md",
            "CLAUDE.md",
            "CONTRIBUTING.md",
            "README.md",
            "ROADMAP.md",
            "crates/ferros-tests/README.md",
        ])
        || crate_doc
    {
        let mut filters = vec![package("ferros-lints"), package("ferros")];
        if path == "docs/guide/error-codes.md" {
            filters.push(Filter::Module(
                "ferros-tests::portable".to_owned(),
                "error_code_page".to_owned(),
            ));
        }
        return Row::Tests(filters);
    }
    // The CLI crate, one row per front end. The REPL's commands also serve the TUI and RPC.
    if under(&["crates/ferros/src/tui"]) {
        return Row::Tests(vec![package("ferros"), areas(&["tui"])]);
    }
    if under(&["crates/ferros/src/dap"]) {
        return Row::Tests(vec![package("ferros"), areas(DAP_AREAS)]);
    }
    if under(&["crates/ferros/src/rpc"]) {
        return Row::Tests(vec![package("ferros"), areas(RPC_AREAS)]);
    }
    if under(&["crates/ferros/src"]) {
        return Row::Tests(cli());
    }
    if under(&["crates/ferros/tests"]) {
        return Row::Tests(vec![package("ferros")]);
    }
    if under(&["crates/ferros-mcp/src"]) {
        return Row::Tests(vec![package("ferros-mcp"), areas(&["mcp"])]);
    }
    for name in ["ferros-lints", "ferros-mir", "ferros-test-affected"] {
        if under(&[&format!("crates/{name}/src"), &format!("crates/{name}/tests")]) {
            return Row::Tests(vec![package(name)]);
        }
    }
    let protocol = PROTOCOL_USERS.iter().map(|name| package(name));
    if under(&["crates/ferros-protocol/src/dap"]) {
        return Row::Tests(protocol.chain([areas(DAP_AREAS)]).collect());
    }
    if under(&["crates/ferros-protocol/src"]) {
        return Row::Tests(
            protocol
                .chain(cli())
                .chain([areas(&["error_codes"]), binary("portable")])
                .collect(),
        );
    }
    integration(path)
}

/// Integration tests: the edited area. A helper shared between areas runs its users.
fn integration(path: &str) -> Row
{
    let Some(rest) = path.strip_prefix("crates/ferros-tests/") else {
        return Row::Everything;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let area = |name: &str| {
        let name = name.strip_suffix(".rs").unwrap_or(name);
        let plain = name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b':'));
        if plain {
            Row::Tests(vec![areas(&[name])])
        } else {
            Row::Everything
        }
    };
    match parts.as_slice() {
        ["tests", "native", "main.rs"] => Row::Everything,
        ["tests", "native", "tui", "mod.rs"] => area("tui"),
        ["tests", "native", "tui", file] => area(&format!("tui::{file}")),
        ["tests", "native", "lifecycle", "mod.rs"] => Row::Tests(vec![areas(&["lifecycle", "cli_rpc", "dap", "dap_zed"])]),
        ["tests", "native", name, ..] => area(name),
        ["tests", "portable", ..] => Row::Tests(vec![binary("portable")]),
        ["tests", "exceptions.rs"] => Row::Tests(vec![binary("exceptions")]),
        ["tests", "images.rs"] => Row::Tests(vec![binary("images")]),
        ["tests", "replay_common", ..] | ["traces", ..] => Row::Tests(vec![binary("portable"), areas(&["replay"])]),
        ["golden", "values", ..] => Row::Tests(vec![areas(&["values", "values_*"])]),
        ["golden", name @ ("cli" | "cli_json" | "dap" | "token_budget"), ..] => area(name),
        // The harness and fixtures, and any path nobody has mapped.
        _ => Row::Everything,
    }
}
