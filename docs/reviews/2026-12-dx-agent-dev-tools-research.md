# Top Developer & Agent DX Tools for Ferros

> **Historical, not current guidance.** The adopted tools are tracked in epic [#472](https://github.com/JamalLyons/ferros/issues/472): cargo-nextest [#473](https://github.com/JamalLyons/ferros/issues/473), rust-analyzer [#474](https://github.com/JamalLyons/ferros/issues/474), dwarfdump [#475](https://github.com/JamalLyons/ferros/issues/475), cargo-mutants [#476](https://github.com/JamalLyons/ferros/issues/476), cargo-deny [#477](https://github.com/JamalLyons/ferros/issues/477). sccache, ast-grep, cargo-llvm-cov, lefthook, hyperfine and samply were deferred.

- **Question:** Which 5–10 developer tools would add the highest developer-experience (DX) leverage for human contributors and AI coding agents in the Ferros repository, given its existing Rust 1.100 / macOS arm64 / Worktrunk setup?
- **Date:** 2026-12-02
- **Scope:** Workspace tooling, test runners, semantic code intelligence, compiler caching, mutation/coverage verification, supply-chain linting, Git hooks, and profiling/benchmarking for `ferros` (99,576 lines of Rust across `crates/`, 7 active workspace crates, 22 fixture binaries in `crates/ferros-tests/Cargo.toml`, macOS arm64 target runner `scripts/cargo-test-runner.sh`). Excludes tools Ferros already enforces (`just`, `rustfmt` nightly, `clippy`, `wt` Worktrunk, `cargo-binstall`, `unused_dependencies = "deny"`, `global-min-publish-age = "7 days"`, `scripts/check-boundary.sh`, `scripts/docs-drift.sh`) and omits IDE-only UI extensions that agents cannot invoke.

## Answer

Adding **`cargo-nextest`**, **wiring the already-installed `rust-analyzer` into agent LSP/MCP configs**, and adopting **`cargo-mutants`** + **`ast-grep`** address Ferros's four biggest agent bottlenecks today: leaked-pipe/process-isolation test hazards, slow text-only codebase navigation (~99.6k LOC), manual mutation checks, and brittle text-based refactoring. Rounding out the top 10 with **`sccache`**, **`cargo-llvm-cov`**, **`cargo-deny`**, **`lefthook`**, **`hyperfine`**, and **`samply`** covers cross-worktree build speed, coverage gaps, dependency compliance, pre-commit enforcement across all agent harnesses, and reproducible performance profiling—with **Verified** primary-source support for every tool except specific macOS code-signing interactions under `cargo-llvm-cov` and `cargo-mutants` (flagged in **Open questions**).

## Findings

### Baseline: What Ferros Already Has (Avoid Duplication)

Before adding tools, note what is already installed or enforced in this repo:
1. **[Verified]** `just` (`JustFile`), Rust `1.100.0` + `clippy` (`rust-toolchain.toml`), nightly `rustfmt` (`rustfmt.toml`), `cargo-binstall` (`cargo --list`), Worktrunk `wt` (`.config/wt.toml`), `rg`, `fd`, `fzf`, `jq`, `claude`, `codex`, `dwarfdump`, `lldb`, `otool`, `nm`, and `rust-analyzer` (`/opt/homebrew/opt/rustup/bin/rust-analyzer`) are already installed locally; `llvm-dwarfdump` exists via `xcrun --find llvm-dwarfdump` (`/Applications/Xcode-27.2.0.app/Contents/Developer/Toolchains/XcodeDefault.xctoolchain/usr/bin/llvm-dwarfdump`), though not on `$PATH`.
2. **[Verified]** `Cargo.toml` enforces `[workspace.lints.cargo] unused_dependencies = "deny"` (Rust 1.100+), `.cargo/config.toml` sets `global-min-publish-age = "7 days"` and `runner = "scripts/cargo-test-runner.sh"` on `aarch64-apple-darwin`, `.claude/settings.json` runs `scripts/hooks/rustfmt-edited.sh` + `just kill-fixtures`, and `scripts/check-boundary.sh` + `scripts/docs-drift.sh` enforce ADR 0001 and doc freshness. Because `unused_dependencies = "deny"` is already active, tools like `cargo-udeps` or `cargo-machete` would be largely redundant.

---

### Ranked Top 10 Tools to Add

#### 1. `cargo-nextest` — Process-isolated test runner, leak detection, & structured output
- **[Verified]** Runs each test in its own process, supports `.cargo/config.toml`'s `[target.aarch64-apple-darwin].runner` (`scripts/cargo-test-runner.sh`), and passes `NEXTEST_LD_*` / `NEXTEST_DYLD_*` to mitigate macOS SIP environment stripping on shell-script runners — [nexte.st](https://nexte.st/) (live docs accessed 2026-12-02).
- **[Verified]** Built-in `leak-timeout` (default `100ms`, configurable per profile/override) detects tests whose spawned child processes leave `stdout`/`stderr` handles open, and built-in JUnit XML (`junit`) plus experimental `libtest-json` / `libtest-json-plus` (`NEXTEST_EXPERIMENTAL_LIBTEST_JSON=1`) provide machine-readable test results — [nexte.st](https://nexte.st/) (live docs accessed 2026-12-02).
- **[Verified]** `docs/reviews/2026-11-ferros-tests-review.md` explicitly recorded that `nextest` was not installed (forcing reviewers to use `RUSTC_BOOTSTRAP=1 cargo test ... -Z unstable-options --format json --report-time`) and highlighted leaked-child cleanup and timeout bugs across `ferros-tests`.
- **Why it helps agents:** Eliminates cross-test process/signal state pollution, catches leaked `ferros-fixture-*` pipe handles immediately instead of hanging subsequent commands, and gives agents clean JSON/JUnit failure reports. (`cargo binstall cargo-nextest` works immediately with the pre-installed `cargo-binstall`.)

#### 2. `rust-analyzer` Agent Integration (`rust-analyzer-lsp` + MCP / `rust-toolchain.toml`)
- **[Verified]** Claude Code supports an official `rust-analyzer-lsp` plugin wrapping `rust-analyzer` for real-time compiler/clippy diagnostics, go-to-definition, and find-references, while MCP clients (such as Codex via `.codex/config.toml` `[mcp_servers.<name>]` tables or `codex mcp add`) can attach a `rust-analyzer` MCP server (`rust-analyzer-mcp`) — [Claude Code Docs / rust-analyzer-lsp & Codex `config.toml` reference] (accessed 2026-12-02).
- **[Verified]** `rust-analyzer` is already installed on this machine, yet `rust-toolchain.toml` currently lists only `components = ["clippy"]`, `.claude/settings.json` configures no LSP plugin, and no `.mcp.json` or `.codex/config.toml` exists in the workspace.
- **Why it helps agents:** Across 99,576 lines of Rust, agents currently fall back to `rg` text search + full `cargo clippy` runs. Compiler-backed symbol resolution and immediate per-edit diagnostics drastically reduce wrong-type edits and search round-trips.

#### 3. `cargo-mutants` — Automated mutation testing for engine & fixture tests
- **[Verified]** Automatically mutates Rust functions and verifies that the test suite fails; supports `--in-diff <DIFF_FILE>` to mutate only changed lines in a branch/PR and `--test-tool=nextest` (or `test_tool = "nextest"` in `.cargo/mutants.toml`) — [sourcefrog/cargo-mutants](https://github.com/sourcefrog/cargo-mutants) / [mutants.rs](https://mutants.rs) (accessed 2026-12-02).
- **[Verified]** `AGENTS.md` mandates that *"Every engine change lands with a test in `crates/ferros-tests` that fails without the change"*, and `docs/reviews/2026-11-ferros-tests-review.md` had to apply 12 manual mutations (`F9`–`F22`) by hand—confirming 9 cases where existing tests passed despite broken code.
- **Why it helps agents:** Gives agents an automated, diff-scoped check (`cargo mutants --in-diff <(git diff trunk...)`) proving their new test actually catches regressions rather than merely passing on happy-path assertions.

#### 4. `ast-grep` (`sg`) + `ast-grep` Agent Skill / MCP — Structural AST search & codemods
- **[Verified]** Uses Tree-sitter syntax trees for structural search, multi-file AST rewrites, and YAML lint rules across Rust, C, JavaScript/TypeScript, and HTML; provides an official Claude Code skill (`ast-grep/agent-skill`) and a Rust MCP server (`ast-grep-mcp` / `ast-grep-mcp-server`) exposing `find_code`, `find_code_by_rule`, `test_match_code_rule`, and `dump_syntax_tree` — [ast-grep.github.io](https://ast-grep.github.io/) (accessed 2026-12-02).
- **Why it helps agents:** Prevents regex false positives when refactoring core traits (`Backend`, `ObjectFormat`, `TargetRuntime`, `Session`) across 7 crates and `fixtures/c/`, and enables AST-level structural checks to complement `scripts/check-boundary.sh` and `website/` code.

#### 5. `sccache` — Shared compilation cache across worktrees & CI
- **[Verified]** `mozilla/sccache` acts as a `RUSTC_WRAPPER` caching compiled Rust artifacts locally or in remote storage (S3, GCS, GitHub Actions cache, Redis) — [mozilla/sccache](https://github.com/mozilla/sccache) & [docs/Rust.md](https://github.com/mozilla/sccache/blob/main/docs/Rust.md) (accessed 2026-12-02).
- **Why it helps agents:** Ferros relies heavily on parallel agent worktrees (Worktrunk), CI runners (`ubuntu-latest`, `macos-15`), and multi-toolchain `just test-values` runs (`1.91`, `1.92`, `1.97`, `1.100.0`, `stable`). While `wt step copy-ignored` APFS-clones `target/` from the main checkout, `sccache` prevents cold rebuilds of shared crates (`gimli`, `object`, `clap`, `rustyline`) in CI, fresh worktrees, and clean builds. (See **Conflicts** for `CARGO_INCREMENTAL`.)

#### 6. `cargo-llvm-cov` — LLVM source-based coverage (with `nextest` support)
- **[Verified]** Generates LLVM source-based line/region/branch coverage reports (JSON, LCOV, text) and delegates test execution to `nextest` via `cargo llvm-cov nextest` — [taiki-e/cargo-llvm-cov](https://github.com/taiki-e/cargo-llvm-cov) / [docs.rs/cargo-llvm-cov](https://docs.rs/cargo-llvm-cov) (accessed 2026-12-02).
- **Why it helps agents:** Gives agents exact uncovered-line JSON/summaries for `ferros-core` (`Session` state machine, DWARF `values/`, `symbols/`) and `ferros-macos` so they can target untested error branches before opening a PR.

#### 7. `cargo-deny` — Automated security, license, ban, & source linting
- **[Verified]** Audits dependency graphs via `deny.toml` across four checks: `advisories` (RustSec vulnerabilities/unmaintained crates), `licenses` (SPDX checks, e.g., Apache-2.0 compatibility), `bans` (version bans, feature bans, duplicate crate versions), and `sources` (restricting registries/git sources) — [EmbarkStudios/cargo-deny](https://github.com/EmbarkStudios/cargo-deny) / [embarkstudios.github.io/cargo-deny](https://embarkstudios.github.io/cargo-deny/) (accessed 2026-12-02).
- **Why it helps agents:** Complements `.cargo/config.toml`'s 7-day publish cooldown and `unused_dependencies = "deny"` by catching vulnerable, unmaintained, duplicate, or license-incompatible crates whenever an agent adds or bumps a dependency.

#### 8. `lefthook` — Fast, parallel Git hooks across all agent & human workflows
- **[Verified]** Single-binary Go Git hooks manager configured via `lefthook.yml` that runs linters, boundary checks, and formatters in parallel on `pre-commit` / `pre-push` — [evilmartians/lefthook](https://github.com/evilmartians/lefthook) (accessed 2026-12-02).
- **Why it helps agents:** Currently `.claude/settings.json` only formats edits made inside Claude Code, and `.config/wt.toml` runs checks only on `wt merge`. Agents running via Codex, T3 Code, or raw `git commit` have no local commit gate; `lefthook` runs `just fmt-check`, `just check-boundary`, and `just docs-drift` consistently before bad commits reach CI.

#### 9. `hyperfine` — Statistical CLI & backtrace benchmarking
- **[Verified]** Rust CLI benchmarking tool supporting statistical multi-run timing, warmup rounds, setup/cleanup commands, and structured `--export-json` / `--export-markdown` reports — [sharkdp/hyperfine](https://github.com/sharkdp/hyperfine) (accessed 2026-12-02).
- **Why it helps agents:** `.github/workflows/rust.yml` already tracks `target/ferros-uuid-measure.txt` for mapped UUID and backtrace cost. `hyperfine` gives agents a statistically sound before/after harness for CLI startup, `ferros` stepping/backtrace commands, and `scripts/cargo-test-runner.sh` overhead.

#### 10. `samply` — Apple Silicon sampling profiler with headless JSON export
- **[Verified]** Rust-built CPU sampling profiler for macOS, Linux, and Windows; supports `--save-only` and `--presymbolicate` / `--unstable-presymbolicate` to emit self-contained symbolicated profiles (`profile.json.gz` + `.syms.json`) without launching a browser UI — [mstange/samply](https://github.com/mstange/samply) (accessed 2026-12-02).
- **Why it helps agents:** Works natively on Apple Silicon macOS (without Xcode Instruments GUI) to profile slow DWARF/Mach-O symbol loading (`ferros-core`/`ferros-macos`) or slow tests, and headless presymbolication lets automated tools inspect hot call stacks.

---

### Honorable Mentions (Domain-Specific & Specialized)
- **`cargo-binutils` (`llvm-tools`) + `just dwarfdump` wrapper:** [Verified] `cargo-binutils` wraps `llvm-tools` (`cargo objdump`, `cargo nm`, `cargo size`, `cargo cov`) — [rust-embedded/cargo-binutils](https://github.com/rust-embedded/cargo-binutils). Locally, `llvm-dwarfdump` is hidden in Xcode's toolchain rather than `$PATH`; exposing a `just dwarfdump` recipe (wrapping `xcrun llvm-dwarfdump`) alongside `cargo-binutils` speeds up DWARF/Mach-O inspection when debugging `ferros-tests` fixtures.
- **`cargo-hack`:** [Verified] Provides `--feature-powerset --no-dev-deps` and `--rust-version` MSRV checks — [taiki-e/cargo-hack](https://github.com/taiki-e/cargo-hack). Useful if Ferros adds more Cargo feature flags or lowers crate MSRVs.
- **`bacon` + `bacon-ls`:** [Verified] Continuous background Rust checker with `--headless` mode and `.bacon-locations` export via `bacon-ls` — [Canop/bacon](https://github.com/Canop/bacon) / [dystroy.org/bacon](https://dystroy.org/bacon/). Best for human interactive terminals; less essential for agents if `rust-analyzer-lsp` is configured.

## Conflicts

1. **`sccache` vs. `CARGO_INCREMENTAL=1`:** **[Verified]** Per `mozilla/sccache` `docs/Rust.md`, Rust incremental compilation is incompatible with `sccache` by default and errors unless `SCCACHE_ALLOW_INCREMENTAL=1`/`cache` is set or `CARGO_INCREMENTAL=0` is used. Recommendation: enable `sccache` in CI and clean/worktree-init builds with `CARGO_INCREMENTAL=0` (and `SCCACHE_BASEDIRS` across worktrees) rather than forcing it globally on local incremental dev loops.
2. **Why `cargo-hakari` is NOT recommended here:** **[Verified]** While `cargo-hakari` ([guppy-rs/guppy](https://github.com/guppy-rs/guppy)) solves feature-unification rebuilds (e.g., `just build` vs. `just test --all-features` vs. `just test-integration`'s `test-util`/`object` features), adding a shared `workspace-hack` crate conflicts directly with two Ferros invariants:
   - `Cargo.toml` sets `[workspace.lints.cargo] unused_dependencies = "deny"`, which flags `workspace-hack` dependencies that are not directly imported in code.
   - `crates/ferros-tests/tests/platform_boundary.rs` (ADR 0001) forbids `ferros-core` from depending on OS/Mach-O crates (`mach2`, `libc`, `object`), which a global workspace-hack crate would risk unifying unless carefully excluded.
3. **`rust-analyzer` MCP vs. Claude Code native LSP:** **[Likely]** Running both Claude Code's native `rust-analyzer-lsp` plugin and a separate `rust-analyzer` MCP server in the same session spawns duplicate `rust-analyzer` indexing processes (~memory/CPU overhead on a 99.6k LOC workspace); prefer native `rust-analyzer-lsp` for Claude Code and an MCP bridge only for MCP-only clients like Codex.

## Open questions

1. **`cargo-llvm-cov` & `cargo-mutants` interaction with `scripts/cargo-test-runner.sh`:** How `cargo llvm-cov nextest` and `cargo mutants --test-tool=nextest` interact with `scripts/cargo-test-runner.sh`'s SHA-256 signing cache (`.ferros-runner/`) and `ferros-tests` fixture cleanup (`just kill-fixtures` after timed-out mutants) has not been tested in this workspace. *Evidence needed:* run a filtered trial on `crates/ferros-core` and one `tests/native` module.
2. **macOS Gatekeeper / XProtect latency under `cargo-nextest`:** [Verified] Nextest docs note that macOS XProtect can slow per-process test execution unless `spctl developer-mode enable-terminal` is enabled; whether this workstation and `macos-15` CI runners already have developer-mode terminal whitelisting active for `nextest` was not tested. *Evidence needed:* benchmark `cargo test` vs. `cargo nextest run` on `ferros-core` and `ferros-tests`.
3. **Exact `samply` / `task_for_pid` behavior on signed/entitled targets:** Recording `ferros` itself while it attaches to a debuggee under macOS `task_for_pid` entitlements was not tested live. *Evidence needed:* smoke-test `samply record --save-only --unstable-presymbolicate` against a `ferros` CLI run.

## Sources

- Repository files inspected directly — `Cargo.toml`, `JustFile`, `.cargo/config.toml`, `.claude/settings.json`, `.config/wt.toml`, `.github/workflows/rust.yml`, `rust-toolchain.toml`, `AGENTS.md`, `CONTRIBUTING.md`, `crates/ferros-tests/Cargo.toml`, `crates/ferros-tests/README.md`, `crates/ferros-tests/tests/platform_boundary.rs`, `docs/reviews/2026-11-ferros-tests-review.md` — local worktree — accessed 2026-12-02 (live).
- cargo-nextest documentation (Target Runners, Leaky Tests, JUnit, Experimental `libtest-json`) — https://nexte.st/ — accessed 2026-12-02 (live search).
- mozilla/sccache & Rust caching guide — https://github.com/mozilla/sccache & https://github.com/mozilla/sccache/blob/main/docs/Rust.md — accessed 2026-12-02 (live search).
- sourcefrog/cargo-mutants documentation (`--in-diff`, `--test-tool=nextest`) — https://github.com/sourcefrog/cargo-mutants & https://mutants.rs — accessed 2026-12-02 (live search).
- ast-grep documentation, official Claude Code skill, & MCP server — https://ast-grep.github.io/ — accessed 2026-12-02 (live search).
- taiki-e/cargo-llvm-cov — https://github.com/taiki-e/cargo-llvm-cov & https://docs.rs/cargo-llvm-cov — accessed 2026-12-02 (live search).
- EmbarkStudios/cargo-deny — https://github.com/EmbarkStudios/cargo-deny & https://embarkstudios.github.io/cargo-deny/ — accessed 2026-12-02 (live search).
- evilmartians/lefthook — https://github.com/evilmartians/lefthook — accessed 2026-12-02 (live search).
- sharkdp/hyperfine — https://github.com/sharkdp/hyperfine — accessed 2026-12-02 (live search).
- mstange/samply — https://github.com/mstange/samply — accessed 2026-12-02 (live search).
- guppy-rs/guppy (`cargo-hakari`) — https://github.com/guppy-rs/guppy & https://docs.rs/cargo-hakari/latest/cargo_hakari/ — accessed 2026-12-02 (live search).
- taiki-e/cargo-hack — https://github.com/taiki-e/cargo-hack — accessed 2026-12-02 (live search).
- Canop/bacon — https://github.com/Canop/bacon & https://dystroy.org/bacon/ — accessed 2026-12-02 (live search).
- rust-embedded/cargo-binutils — https://github.com/rust-embedded/cargo-binutils — accessed 2026-12-02 (live search).
