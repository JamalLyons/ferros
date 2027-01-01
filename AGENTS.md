# Agent and Contributor Guide

## What this is
Ferros is a Rust debugger designed for macOS arm64. The long-form narrative is [`docs/guide/architecture.md`](docs/guide/architecture.md) (its header says which section to open). Architecture decisions that are still open are recorded under [`docs/adr/`](docs/adr/README.md). Ownership, lifetimes, and MIR there are goals, not current behavior; its crate map, `Session`/`Backend` split, image list, stop channel, and `BreakpointStore` description match the code.

`docs/reviews/` is historical, not current guidance. Human setup (worktrees, T3 scripts, troubleshooting) is in [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Module map
Cargo workspace members under `crates/`, one purpose each:

- `ferros`: CLI: REPL (`src/repl/`), JSON-lines and `ferros rpc` (`src/rpc/`), `ferros dap` (`src/dap/`), terminal UI for `launch --tui` and `attach --tui` (`src/tui/`, first release: epic #803; guide `docs/guide/tui.mdx`). Names a platform crate only in `crates/ferros/src/platform.rs`.
- `ferros-core`: portable engine. No OS API, no object-file format, no OS `cfg`, no `unsafe`.
- `ferros-controller`: the `Controller` front ends hold: a worker thread that owns the `Session`. Depends on `ferros-core` only; held to core's rules (no OS, no format, no `unsafe`).
- `ferros-lints`: zero-fixture workspace boundary, layering, and doc-invariant lints (`platform_boundary`, `core_layers`, `docs_invariants`) run by `just check-boundary`.
- `ferros-test-affected`: the tool behind `just test-affected`: chooses the tests a change can affect from parsed Rust and a coverage map. No engine crate, no OS API.
- `ferros-mcp`: `ferros-mcp` binary, a Model Context Protocol server (stdio) that drives a `ferros rpc` child per session (#1069). Depends only on `serde_json`; no engine crate, no OS API.
- `ferros-macos`: macOS `Backend` and all Mach-O knowledge. The only crate allowed to use `unsafe`.
- `ferros-tests`: integration harness and tests that debug real processes.
- `ferros-tests/fixtures` (`ferros-fixtures`): standalone debuggee fixture binaries (packed DWARF profile; no dependency on `ferros-core` or `ferros-macos`).
- `ferros-utils`: shared logging (`tracing`), the cache directory, and the locks on files a running session needs (`src/session_files.rs`).
- `ferros-protocol`: JSON contract v1 (envelopes, `stop`, `error`, payloads) and hand-written DAP types (`src/dap/`). Depends only on `ferros-core`, `ferros-controller`, `serde`, `serde_json`.
- `ferros-sdk`: thin host-native embedder facade (ADR 0002). Re-exports `ferros_controller::*` and provides one-call host `Controller`/`Session`/`StdioCapture` constructors; selects the host platform crate via `cfg(target_os)` with `unsafe_code = "forbid"`.

There is no `ferros-linux` or `ferros-windows` crate.

Per-crate module maps (where each file is, which to open first): [`crates/ferros-core/AGENTS.md`](crates/ferros-core/AGENTS.md), [`crates/ferros-controller/AGENTS.md`](crates/ferros-controller/AGENTS.md), [`crates/ferros-macos/AGENTS.md`](crates/ferros-macos/AGENTS.md), [`crates/ferros-tests/AGENTS.md`](crates/ferros-tests/AGENTS.md). They add no rules; Conventions below stay the contract. Claude Code loads a crate's map when it opens a file there with Read, `cat` or `head` (not `sed` or `rg`); otherwise read the map yourself before working in that crate.

## Key interfaces
Read the module docs before changing engine behavior; they carry the contracts. Start from the crate's map above, or here:

- `Backend` (`crates/ferros-core/src/backend/`): mechanism trait a platform implements. `Session` (`crates/ferros-core/src/session/mod.rs`): policy engine over `Box<dyn Backend>`.
- `ObjectFormat` (`crates/ferros-core/src/objfile/`), `TargetRuntime` (`crates/ferros-core/src/runtime/`) and `AsyncRuntime` (`crates/ferros-core/src/async_rt/`): what core knows of image formats, system libraries and executors.
- `Controller` (`crates/ferros-controller/src/`): what every front end holds. Front ends: `crates/ferros/src/{repl,rpc,dap,tui}/`.
- `MacOSBackend` (`crates/ferros-macos/src/task/`): the one real `Backend`.

## Architecture decisions
[`docs/adr/README.md`](docs/adr/README.md) indexes the records. An accepted record is an owner decision, restated in Conventions when it binds day-to-day work; a proposed record is not a rule. [ADR 0001](docs/adr/0001-object-file-boundary.md), [ADR 0002](docs/adr/0002-host-controller-facade.md), [ADR 0003](docs/adr/0003-disassembler.md), [ADR 0004](docs/adr/0004-delta-identity.md), and [ADR 0005](docs/adr/0005-failure-report-and-catch-err.md) are accepted.

## Toolchain
Rust/Cargo 1.100.0 with `clippy` and `rust-analyzer`, pinned by `rust-toolchain.toml`. Claude Code sessions get rust-analyzer diagnostics and navigation through the repo-local plugin `.claude/skills/ferros-rust-analyzer`, enabled in `.claude/settings.json`; it builds in `target/rust-analyzer` and does not run `cargo check` on save, so compile errors come from your own build. Formatting: `just fmt` (nightly rustfmt, for the unstable options in `rustfmt.toml`); not `cargo +nightly fmt`, which fails when a Homebrew `cargo` comes first in `PATH`. In Claude Code a hook formats the `.rs` files each Edit, Write or Bash call changes, so re-read a file before an exact-match edit of lines you just wrote. Task runner: `just`. Recipes that build or test select that pinned toolchain themselves (its `bin` first in `PATH`, `RUSTUP_TOOLCHAIN` exported), even when Homebrew's `cargo`, which ignores `rust-toolchain.toml`, comes first (`scripts/toolchain.sh`; if that toolchain is not installed or there is no rustup it prints a `toolchain:` line and uses whichever `cargo` is first in `PATH`); `FERROS_TOOLCHAIN=<rustup toolchain> just <recipe>` is the one way to use another ([Which Rust the recipes use](CONTRIBUTING.md#which-rust-the-recipes-use)).

## Code navigation
In Claude Code, use the `LSP` tool (rust-analyzer) for semantic questions about Rust code. It is deferred: load it first with `ToolSearch` query `select:LSP`. Use `rg` for text, comments, and non-Rust files. `line` and `character` are 1-based and must point at the symbol's name. Right after a session starts, rust-analyzer is still indexing: an empty `workspaceSymbol` or `findReferences` result means "not indexed yet", not "unused". Retry, or confirm with `rg`, before deleting or renaming anything. Other agents (Codex, Cursor) have no `LSP` tool; use `rg` and the per-crate `AGENTS.md` maps. Operation names: [Code navigation](CONTRIBUTING.md#code-navigation).

## Build
```sh
just build
```

## Sign
`task_for_pid` attach requires root or the `com.apple.security.cs.debugger` entitlement. `.cargo/config.toml` runs `scripts/cargo-test-runner.sh`, which ad-hoc signs every executable Cargo invokes (`cargo test`, `cargo nextest run`, `cargo run`, doctests) with `crates/ferros-macos/ferros.entitlements`. Sudo is not needed and must not be used for tests.

Sign a manually executed binary with `just sign-debugger target/debug/ferros`. Raw `codesign` invocation: [Signing a binary by hand](CONTRIBUTING.md#signing-a-binary).

## Test
Tests run under [cargo-nextest](https://nexte.st) (`brew install cargo-nextest`; config in `.config/nextest.toml`), which runs each test in its own process and fails a test whose child still holds its stdout or stderr (a leaked fixture). Nextest cannot run doctests, so `just test` adds `cargo test --doc`.
```sh
just test                     # unit tests (nextest) and doctests; excludes ferros-tests, no entitlement needed
just test-integration         # launches real fixture processes with signed runners
just test-affected            # inner loop: only the tests that paths changed since trunk can affect
just test-affected-map        # record which tests reach which code, for test-affected (macOS)
just test-crate ferros-core   # one crate
just generated-check          # what ferros reads in generated programs at five opt levels (macOS; after a change to how values are read)
just corpus                   # 13 pinned open-source projects; network, 16 GB, other people's code: only when asked
just fmt-check
just lint                     # clippy, warnings denied
just check-boundary
just public-api               # the public API of ferros-core, ferros-controller, ferros-macos, ferros-protocol and ferros-sdk against crates/<crate>/public-api.txt and public-api.default.txt
just doc-check                # rustdoc with RUSTDOCFLAGS="-D warnings" (broken intra-doc links fail)
just test-scripts             # shell-script tests in scripts/tests (needs git and jq)
just test-tools               # tools/ferros-dev Swift tests (macOS)
just check                    # the pre-commit checks below; changes no tracked file
```

`just test`, `just test-integration`, and `just check` are quiet by default: passing tests print no per-test lines (doctests still print their short `running N tests` / `test result:` summary), and `just check` prints one line per step and saves each step's log as `target/check-logs/<step>.log`. If a step fails, it prints that log's last lines. Set `VERBOSE=1` for full output. Without it, `NEXTEST_PROFILE` selects the nextest profile for `just test` and `just test-integration`.

Before committing, all must pass: `just fmt-check`, `just check-boundary`, `just public-api`, `just lint`, `just doc-check`, `just test`, `just test-scripts`, `just test-tools` (macOS only), `just test-integration`. `just check` runs those in that order and changes no tracked file, without re-running the `ferros-lints` integration test binaries during `just test` (since `check-boundary` already ran them; standalone `just test` still runs them) and skipping `test-tools` when `tools/ferros-dev` and `crates/ferros-tests/fixtures` are unchanged since `trunk` (set `FERROS_CHECK_ALL=1` to force `test-tools`). A deliberate change to the public API of ferros-core, ferros-controller, ferros-macos, ferros-protocol or ferros-sdk (`brew install cargo-public-api`) updates that crate's two snapshots with `just public-api bless` in the same commit.

Inner loop while iterating: `just test-affected [BASE]`. It compares what changed since the merge base with trunk (uncommitted and untracked files included) and runs only the tests that can notice; `--plan` prints the choice and runs nothing. For Rust code it needs a recorded map (`just test-affected-map`, shared by all worktrees; `just warm-seed` records one too). No map, one more than 20 merges old, Cargo files, build scripts and any unmapped path run both full suites. If it says the map is missing or old, record one from an up-to-date `trunk` checkout. If `just check` prints "test-affected would have skipped this failing test", file it as a bug ([how it chooses](CONTRIBUTING.md#test-affected-engine)). Unless the unit suite is full it skips doctests and the `ferros-lints` source checks (`just check-boundary`). Run `just check` before the PR. A file outside the Rust code that needs a narrower or wider run gets a row in `crates/ferros-test-affected/src/table.rs`.

To run one test or area by hand, use nextest (`just test` and `just test-integration` also take one filterset argument). A bare filter matches any test whose name contains it; `-E 'test(=<area>::<name>)'` selects one test exactly:
```sh
cargo nextest run -p ferros-core session::tests::            # one engine module's unit tests
cargo nextest run -p ferros-tests --test native stepping::   # one integration area
cargo nextest run -p ferros-tests --test portable            # portable engine tests (backend_mock, unwind_eh_frame, public_enums, error_code_page, failure_report), any OS
```

Off macOS, a green `ferros-macos` or `#![cfg(target_os = "macos")]` run proves nothing: [Off macOS](CONTRIBUTING.md#off-macos).

Dump a built fixture's DWARF with `just dwarfdump <fixture> --debug-line` (after `cargo build -p ferros-fixtures`); see `crates/ferros-tests/README.md`.

"task_for_pid was denied" or `Session::launch did not return within 5s`: run `just doctor` first, then see Troubleshooting in [`CONTRIBUTING.md`](CONTRIBUTING.md). Run integration tests via `just test-integration` so the runner signs them.

## Rule
Every engine change lands with an integration test in `crates/ferros-tests` that fails without the change. Known-broken behaviour keeps its test as `#[ignore = "..."]` with a comment naming the fixing issue; never delete it.

Confirm a new test fails without its change with `just mutants [BASE]` (on demand, not a CI gate); do not fix surviving mutants outside the PR's scope. Detail: [Mutation testing](CONTRIBUTING.md#mutation-testing).

Before merge, score an agent's PR with the `score-pr` skill (`just score-pr <PR>`): pass, fail, or not applicable per rule, with evidence. The author does not score it. A fail blocks merge until fixed or a reviewer records why it does not apply. How to score: [`.agents/skills/score-pr/SKILL.md`](.agents/skills/score-pr/SKILL.md).

## Writing an integration test
Real-process tests are one binary, `crates/ferros-tests/tests/native/`: one module per area (`tests/native/<area>.rs`, declared in `tests/native/main.rs`), `#![cfg(target_os = "macos")]`, every body inside `harness::run`, fixtures with `fixture!("name")` and `fixture.marker_line("<name>")`. Never hard-code line numbers or `target/...` paths. Run one area with `cargo nextest run -p ferros-tests --test native <area>::`. Nextest gives each test its own process; plain `cargo test` runs every area in one, so process-wide state (IPC port counts, signal dispositions, environment variables, a global `tracing` subscriber) gets its own binary, as `tests/exceptions.rs` and `tests/images.rs` do. Do not rely on another test having run first. `tests/portable/` (`backend_mock`, `unwind_eh_frame`, `public_enums`, `error_code_page`, `failure_report`) uses neither the macOS gate nor the harness (`platform_boundary.rs` and `core_layers.rs` live in `crates/ferros-lints/tests/`). A launch-nothing test may skip `harness::run`, keeps the macOS gate, and says why (`tests/native/macos_crate.rs`). Example and API: [`crates/ferros-tests/README.md`](crates/ferros-tests/README.md#minimal-example).

## Leaked processes
A suspended fixture keeps inherited pipes open and can hang the next command. On macOS, `just test-integration` and `just test-values` run nextest under `ferros-dev reap --watch`: a fixture under this worktree's `target/` that started during the run, descends from nextest (or was forked in its tree and then reparented to launchd), and is still running when nextest exits is reported (pid, parent pid, start time, path, and the process that launched it), killed, and the recipe exits 86 even if every test passed. Otherwise the recipe exits with nextest's own status. Fixtures that predate the run, orphans the watcher never saw in its tree (another run's), and other worktrees' fixtures are never touched. Nextest runs in its own process group: Ctrl-C, SIGINT, SIGTERM or SIGHUP reach it exactly once. After a run you interrupted or a command run outside those recipes, verify no orphaned fixtures remain:
```sh
pgrep -fl ferros-fixture-
```
It prints nothing and exits 1 when none match; it also lists other worktrees' fixtures. If a run was interrupted, clean up only this worktree's fixtures:
```sh
just kill-fixtures
```
It runs `ferros-dev reap` (process table, not `ps`), prints `killed <pid> <path>` for each process, and exits 0 when none match. Do not use `pkill -f ferros-fixture-`: it also kills fixtures that agents in other worktrees are debugging and fails their runs.

## Parallel worktrees
Agents work in parallel git worktrees. A worktree not made by `wt switch -c` has an empty `target/`: run `wt step copy-ignored` once before the first build. Disk cleanup must not pass `--worktrees`, `--targets`, or `--discard-dirty` unless asked, and must pass `--ignore` for this worktree. On macOS the build and test recipes share compile permits with other worktrees; prefer them to bare `cargo`, or prefix it with `sh scripts/permits.sh` ([Compile permits](CONTRIBUTING.md#compile-permits)). Setup and flags: [Parallel worktrees](CONTRIBUTING.md#parallel-worktrees).

## Skills
Shared skills are the `vendor/agent-skills` submodule (`.claude/skills/<name>` symlinks; `.claude/skills/ferros-rust-analyzer` is a plugin, not a skill). Do not commit a `just skills-sync` dirty submodule. Repo-local skills are `.agents/skills/<name>/SKILL.md`, invoked by `name`. Upkeep: [Agent skills](CONTRIBUTING.md#agent-skills).

## Conventions
- Platform and format boundary: `crates/ferros-core`, `crates/ferros-controller`, and `crates/ferros-protocol` are platform-neutral and format-neutral (the rules below name core; `platform_boundary.rs` applies each to all three): no OS dependency (`mach2`, `libproc`, `libc`), no OS `cfg` (`target_os`, `target_family`, `target_vendor`, `target_env`, a `unix`/`windows` predicate in `cfg`, `cfg!` or `cfg_attr`, or `std::os::unix` / `std::os::windows`), no `unsafe`, no object-file format knowledge. All macOS code, including Mach-O (`MH_MAGIC` scanning, `LC_SYMTAB`, compact unwind, `LC_UUID`), lives only in `crates/ferros-macos`. A future `ferros-linux` (ELF) or `ferros-windows` (PE/COFF) crate keeps its own OS and format code; it never enters `ferros-core` or the other platform crate. DWARF consumption stays in `ferros-core` behind a format-neutral trait. `ferros-core` sees images only through `objfile::ObjectFormat` and does not depend on the `object` crate. `just check-boundary` and `crates/ferros-lints/tests/platform_boundary.rs` enforce both halves per accepted [ADR 0001](docs/adr/0001-object-file-boundary.md): no OS crate, no OS `cfg`, no `unsafe`, no object-file parser dependency, no Mach-O text in core sources, comments included (`MH_MAGIC`, `LC_*`, `macho`/`Mach-O`, `nlist`, `__LINKEDIT`, `__unwind_info`, compact unwind, `dSYM`, and similar), and no macOS runtime text (`dylib`, `dyld`, `libunwind`, `libsystem_`, `unw_resume`, `__longjmp`, `xnu`, `_sigtramp`, `ucontext`, `mcontext`, `sigframe`, `uc_mcsize`): system libraries and signal frames come from `runtime::TargetRuntime`. The only `cfg(target_os)` switches outside the platform and test crates are `crates/ferros/src/platform.rs` (CLI) and `crates/ferros-sdk` (library host-selection facade, ADR 0002; still `unsafe_code = "forbid"` with no OS API or format-parser dependencies).
- `unsafe`: forbidden workspace-wide via `unsafe_code = "forbid"` in the root `Cargo.toml`. Only `crates/ferros-macos` permits it, for raw Mach FFI bindings.
- Changelog: a PR that changes anything a user, embedder or contributor would notice adds one fragment per entry, `changelog.d/<PR-or-issue>.<type>.md`, naming its issues in a `closes:` / `part-of:` header, never as links in the text (format in [`changelog.d/README.md`](changelog.d/README.md)); never edit `CHANGELOG.md`'s `[Unreleased]` directly. Otherwise label the PR `no-changelog`. CI (`.github/workflows/changelog.yml`) and `score-pr` R11 enforce it; a release adds `changelog.d/_release.md` (title, summary, highlights) and runs `just changelog release <version>`.
- Pull requests: the base branch is `trunk`; pass it explicitly (a tool that guesses the base fails with `base invalid`).
- Release: follow every step of [Releasing](CONTRIBUTING.md#releasing). The docs and website ship in the release PR, never in a later one: set `release` in `website/src/data/site.ts`, record the website sessions again from a release build of the branch, and remove docs notes that call the released features unreleased. Tag and publish as soon as that PR merges.
- Formatting: Governed by `rustfmt.toml`. Format all code with `just fmt`.
- File maps: an implementation file under `crates/*/src/` longer than 1,000 lines (unit-test modules excepted) has a `Map of this file` heading (any level) in its leading `//!` docs. Any file with that heading lists `---- <section> ----` markers and their items in source order, matched by `// ---- <section> ----` lines in the file; `just check-boundary` fails otherwise.
- Linting: `just lint` runs clippy with warnings denied. The workspace enables the `pedantic` and `cargo` lint groups; `crates/ferros-core` and `crates/ferros-macos` opt out of `pedantic` for now.
