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
    "child_processes",
    "code_writes",
    "deadlines",
    "debuginfo",
    "disassemble",
    "error_codes",
    "error_returns",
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
    "cargo_targets",
    "dap",
    "dap_async",
    "dap_breakpoints",
    "dap_inspect",
    "dap_panics",
    "dap_zed",
    "dlopen_breakpoints",
    "harness",
    "lifecycle",
    "parent_paths",
    "threads_names",
];

/// Areas that use `ferros rpc`, the interactive JSON-lines loop, or its error lines.
const RPC_AREAS: &[&str] = &[
    "backtrace",
    "cargo_targets",
    "catch_err",
    "cli",
    "cli_json",
    "cli_rpc",
    "error_remedies",
    "generated_programs",
    "harness",
    "launch_errors",
    "lifecycle",
    "mcp",
    "parent_paths",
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
    beside_the_code(path).unwrap_or_else(|| code(path))
}

/// Files that are not the workspace's code.
fn beside_the_code(path: &str) -> Option<Row>
{
    let under = |folders: &[&str]| {
        folders
            .iter()
            .any(|folder| path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/')))
    };
    let is = |files: &[&str]| files.contains(&path);

    // Editor and agent files, release notes, CI: no Cargo test reads them.
    let folders = [
        "vendor",
        ".agents",
        ".claude",
        ".cursor",
        ".github",
        "changelog.d",
        "skills",
        "assets",
        "tools/ferros-dev/Tests",
    ];
    // `just public-api` compares the snapshots.
    let snapshot =
        path.starts_with("crates/") && (path.ends_with("/public-api.txt") || path.ends_with("/public-api.default.txt"));
    if under(&folders)
        || is(&[
            "CHANGELOG.md",
            ".gitignore",
            "rustfmt.toml",
            "scripts/gen-llms.mjs",
            "tools/ferros-dev/README.md",
            "tools/ferros-dev/oracle-cases.txt",
        ])
        || snapshot
    {
        return Some(Row::Tests(Vec::new()));
    }
    // Shell scripts that no Cargo test runs; scripts/tests covers them.
    if under(&["scripts/tests", "tools/agent-eval", "tools/demo", "packaging"])
        || is(&[
            "scripts/test-affected-map.sh",
            "scripts/value-fixtures.sh",
            "scripts/values-watch.sh",
            "scripts/score-pr.sh",
            "scripts/list-tests.pl",
            "scripts/changelog.sh",
            "scripts/docs-drift.sh",
        ])
    {
        return Some(Row::Scripts);
    }
    // Docs: link and structure lints, the generated pages, the error-code page.
    let crate_doc = path.starts_with("crates/")
        && path.split('/').count() == 3
        && ["/AGENTS.md", "/CLAUDE.md", "/README.md"]
            .iter()
            .any(|name| path.ends_with(name));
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
        return Some(Row::Tests(filters));
    }
    // Inputs that unit tests replay; the fuzz targets are a workspace of their own.
    if under(&["fuzz/corpus"]) {
        return Some(Row::Tests(vec![
            package("ferros-core"),
            package("ferros-macos"),
            package("ferros"),
        ]));
    }
    if under(&["fuzz"]) {
        return Some(Row::Tests(Vec::new()));
    }
    None
}

/// Rust code, while there is no map, and the inputs of integration tests.
fn code(path: &str) -> Row
{
    let under = |folders: &[&str]| {
        folders
            .iter()
            .any(|folder| path.strip_prefix(folder).is_some_and(|rest| rest.starts_with('/')))
    };
    let cli = || {
        vec![
            package("ferros"),
            Filter::NotAreas(ENGINE_ONLY_AREAS.iter().map(ToString::to_string).collect()),
        ]
    };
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
    for name in ["ferros-lints", "ferros-test-affected"] {
        if under(&[
            &format!("crates/{name}/src"),
            &format!("crates/{name}/tests"),
            &format!("crates/{name}/sample"),
        ]) {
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
                .chain([areas(&["error_codes", "error_returns"]), binary("portable")])
                .collect(),
        );
    }
    integration(path)
}

/// The unit tests of `ferros-tests`: the binary id is the package's name.
fn binary_of_the_library() -> Filter
{
    Filter::Binary("ferros-tests".to_owned())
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
        ["tests", "native", name, ..] | ["golden", name @ ("cli" | "cli_json" | "dap" | "token_budget"), ..] => area(name),
        ["tests", "portable", ..] => Row::Tests(vec![binary("portable")]),
        ["tests", "exceptions.rs"] => Row::Tests(vec![binary("exceptions")]),
        ["tests", "images.rs"] => Row::Tests(vec![binary("images")]),
        ["tests", "replay_common", ..] | ["traces", ..] => Row::Tests(vec![binary("portable"), areas(&["replay"])]),
        ["golden", "generated", ..] => Row::Tests(vec![
            // The library's own tests read these files too.
            binary_of_the_library(),
            areas(&["generated_programs"]),
        ]),
        // What `just corpus` builds. The library's tests check that every lock file is there.
        ["corpus", ..] => Row::Tests(vec![binary_of_the_library()]),
        ["golden", "values", ..] => Row::Tests(vec![areas(&["values", "values_*"])]),
        // The harness and fixtures, and any path nobody has mapped.
        _ => Row::Everything,
    }
}

#[cfg(test)]
mod tests
{
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;

    fn names(filters: &Row) -> String
    {
        let Row::Tests(filters) = filters else {
            return format!("{filters:?}");
        };
        let (unit, integration) =
            crate::filter::render(&filters.iter().cloned().collect(), &[], &crate::map::TestSet::default());
        [unit, integration].into_iter().flatten().collect::<Vec<_>>().join(" + ")
    }

    #[test]
    fn unmapped_paths_run_everything()
    {
        for path in [
            "brand/new.path",
            "Cargo.lock",
            "JustFile",
            ".config/nextest.toml",
            "scripts/cargo-test-runner.sh",
            "tools/ferros-dev/run.sh",
            "crates/ferros/Cargo.toml",
            "crates/ferros-core/src/session/mod.rs",
            "crates/ferros-core/benches/micro/main.rs",
            "crates/ferros-macos/ferros.entitlements",
            "crates/ferros-tests/build.rs",
            "crates/ferros-tests/src/harness/mod.rs",
            "crates/ferros-tests/fixtures/hello.rs",
            "crates/ferros-tests/tests/native/main.rs",
            "crates/ferros-tests/tests/native/Odd-Name.rs",
        ] {
            assert_eq!(row(path), Row::Everything, "{path}");
        }
    }

    #[test]
    fn mapped_paths_run_their_users()
    {
        let native = |areas: &str| format!("(binary_id(=ferros-tests::native) & test(/^({areas})::/))");
        assert_eq!(names(&row("changelog.d/1.added.md")), "");
        assert_eq!(names(&row("docs/guide/tui.mdx")), "package(=ferros) | package(=ferros-lints)");
        assert!(
            names(&row("docs/guide/error-codes.md"))
                .ends_with("(binary_id(=ferros-tests::portable) & test(/^error_code_page::/))")
        );
        assert_eq!(
            names(&row("crates/ferros-core/CLAUDE.md")),
            "package(=ferros) | package(=ferros-lints)"
        );
        assert_eq!(
            names(&row("crates/ferros/src/tui/driver.rs")),
            format!("package(=ferros) + {}", native("tui"))
        );
        assert_eq!(
            names(&row("crates/ferros/src/tui/mod.rs")),
            names(&row("crates/ferros/src/tui/driver.rs"))
        );
        assert_eq!(
            names(&row("crates/ferros-tests/tests/native/tui/mod.rs")),
            native("tui"),
            "its helpers serve every TUI area"
        );
        assert_eq!(
            names(&row("crates/ferros/src/dap/mod.rs")),
            format!("package(=ferros) + {}", native(&DAP_AREAS.join("|")))
        );
        assert_eq!(
            names(&row("crates/ferros/src/rpc/mod.rs")),
            format!("package(=ferros) + {}", native(&RPC_AREAS.join("|")))
        );
        let repl = names(&row("crates/ferros/src/repl/mod.rs"));
        let engine_only = format!("not test(/^({})::/)", ENGINE_ONLY_AREAS.join("|"));
        assert!(
            repl.starts_with("package(=ferros) + ") && repl.contains(&engine_only),
            "{repl}"
        );
        let protocol = names(&row("crates/ferros-protocol/src/stop.rs"));
        for user in [
            "package(=ferros)",
            "package(=ferros-protocol)",
            &engine_only,
            "error_codes|error_returns",
            "ferros-tests::portable",
        ] {
            assert!(protocol.contains(user), "{user} is not in {protocol}");
        }
        assert_eq!(
            names(&row("crates/ferros-lints/tests/core_layers.rs")),
            "package(=ferros-lints)"
        );
        assert_eq!(
            names(&row("crates/ferros-tests/tests/native/stepping.rs")),
            native("stepping")
        );
        assert_eq!(
            names(&row("crates/ferros-tests/tests/native/single_step/helpers.rs")),
            native("single_step")
        );
        assert_eq!(
            names(&row("crates/ferros-tests/tests/native/tui/launcher.rs")),
            native("tui::launcher")
        );
        assert_eq!(
            names(&row("crates/ferros-tests/golden/values/x.txt")),
            native("values|values_.*")
        );
        let baseline = names(&row("crates/ferros-tests/golden/generated/baseline.txt"));
        assert!(
            baseline.contains("binary_id(=ferros-tests)") && baseline.contains(&native("generated_programs")),
            "{baseline}"
        );
        assert_eq!(
            names(&row("crates/ferros-tests/corpus/locks/rayon.lock")),
            "binary_id(=ferros-tests)"
        );
        assert_eq!(row("scripts/tests/new.sh"), Row::Scripts);
        for path in ["src/choose.rs", "tests/cli.rs", "sample/kinds.jsonl"] {
            let path = format!("crates/ferros-test-affected/{path}");
            assert!(!crate::sources::is_code(&path));
            assert_eq!(names(&row(&path)), "package(=ferros-test-affected)");
        }
    }

    fn native() -> PathBuf
    {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../ferros-tests/tests/native")
    }

    /// The text of an area's files.
    fn area(name: &str) -> String
    {
        let mut waiting = vec![native().join(format!("{name}.rs")), native().join(name)];
        let mut text = String::new();
        while let Some(path) = waiting.pop() {
            if let Ok(entries) = fs::read_dir(&path) {
                waiting.extend(entries.map(|entry| entry.unwrap().path()));
            } else if let Ok(source) = fs::read_to_string(&path) {
                text.push_str(&source);
            }
        }
        text
    }

    #[test]
    fn the_area_lists_match_the_integration_tests()
    {
        let main = fs::read_to_string(native().join("main.rs")).unwrap();
        let areas: BTreeSet<&str> = main
            .lines()
            .filter_map(|line| line.strip_prefix("mod ")?.strip_suffix(';'))
            .collect();
        for listed in ENGINE_ONLY_AREAS.iter().chain(DAP_AREAS).chain(RPC_AREAS) {
            assert!(areas.contains(listed), "{listed} is not an area");
        }
        for name in areas.iter().filter(|name| **name != "tui") {
            let source = area(name);
            let uses = |words: &[&str]| words.iter().any(|word| source.contains(word));
            // The ferros-tests modules that start `ferros`, whichever helper an area imports.
            if ENGINE_ONLY_AREAS.contains(name) {
                let starts_ferros = uses(&["transcript", "dap_client", "tui_screen", "ferros_bin", "FERROS_BIN"]);
                assert!(!starts_ferros, "{name} starts ferros: drop it from ENGINE_ONLY_AREAS");
            }
            assert!(
                !uses(&["DapClient"]) || DAP_AREAS.contains(name),
                "{name} speaks DAP: add it to DAP_AREAS"
            );
            let uses_requests = uses(&["JsonSession", "\"rpc\""]);
            assert!(
                !uses_requests || RPC_AREAS.contains(name),
                "{name} uses the request loop: add it to RPC_AREAS"
            );
        }
    }

    #[test]
    fn the_protocols_users_are_its_dependents()
    {
        let crates = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
        let mut users = BTreeSet::from(["ferros-protocol".to_owned()]);
        for entry in fs::read_dir(crates).unwrap() {
            let entry = entry.unwrap();
            let manifest = fs::read_to_string(entry.path().join("Cargo.toml")).unwrap_or_default();
            if manifest.lines().any(|line| line.starts_with("ferros-protocol")) {
                users.insert(entry.file_name().into_string().unwrap());
            }
        }
        // `just test` leaves ferros-tests out.
        users.remove("ferros-tests");
        assert_eq!(users, PROTOCOL_USERS.iter().map(ToString::to_string).collect());
    }
}
