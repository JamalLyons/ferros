# 🤝 Contributing to Ferros

Welcome to **Ferros**, the Rust-native debugger built from the same element as Rust itself.
We’re excited that you’re interested in contributing! This document outlines how to set up your environment, submit contributions, and collaborate with the team.

---

## 🧭 Project Overview

**Ferros** is an open-source debugger built for Rust developers.
Ownership, lifetimes, and MIR are goals, not current behavior. The engine launches, stops, steps, prints a backtrace, and reads values in a selected frame.

Our architecture includes:
- `crates/ferros`: Command-line interface.
- `crates/ferros-core`: Portable debugging engine (Session, policy, arch, symbols, breakpoints; zero OS-specific code).
- `crates/ferros-macos`: macOS implementation (Mach APIs, posix_spawn, exception handling, task ports).
- `crates/ferros-tests`: Integration test suite, test harness, and fixture binaries.
- `crates/ferros-utils`: Shared utilities, structured logging (`tracing`).
- `crates/ferros-mir`: MIR-level interpretation and analysis (reserved for future compiler integration).
- `crates/ferros-protocol`: JSON contract v1 serde types (envelopes, stop, error codes, payloads) for machine front ends.
- `crates/ferros-ui`: Terminal User Interface (currently parked and excluded from workspace while being rebuilt).

---

## 🧰 Prerequisites

Before contributing, make sure you have the following installed:

- 🦀 [Rust toolchain](https://www.rust-lang.org/tools/install): Rust 1.100.0 with `clippy` and `rust-analyzer` (pinned automatically by [`rust-toolchain.toml`](./rust-toolchain.toml)), plus a nightly toolchain with `rustfmt` for the unstable options in `rustfmt.toml` (`just install-nightly`)
- 🧱 `cargo` and `rustup`
- 🧪 [Git](https://git-scm.com/)
- ⚡ [`just`](https://github.com/casey/just) task runner (`brew install just` or `cargo install just`)
- 🧪 [`cargo-nextest`](https://nexte.st) test runner (`brew install cargo-nextest`)
- 📜 [`cargo-public-api`](https://github.com/cargo-public-api/cargo-public-api) for the `ferros-core`, `ferros-controller`, `ferros-macos` and `ferros-protocol` API snapshots (`brew install cargo-public-api`)
- 🍏 macOS (Apple Silicon arm64) for debugging real targets; Linux and Windows are planned

To verify your setup:
```bash
rustc --version
cargo --version
just --version
```

---

## 🏗️ Getting Started

1. **Fork and clone the repository**
   ```bash
   git clone https://github.com/JamalLyons/ferros.git
   cd ferros
   ```

2. **Run setup**
   ```bash
   just setup
   ```
   Or manually build the workspace:
   ```bash
   cargo build --workspace
   ```

3. **Create a new branch**
   ```bash
   git checkout -b feature/my-feature
   ```

4. **Run the tests**
   ```bash
   just test              # Unit tests
   just test-integration  # Integration tests (runs signed fixtures)
   ```

---

## 📦 Project Structure

```
ferros/
 ├─ crates/
 │   ├─ ferros/           # Command-line interface
 │   ├─ ferros-core/      # Portable debugging engine (Session, policy, arch, symbols; no OS code)
 │   ├─ ferros-macos/     # macOS implementation (Mach APIs, exception ports, task_for_pid)
 │   ├─ ferros-mir/       # MIR integration & analysis (reserved for future compiler integration)
 │   ├─ ferros-protocol/  # JSON contract v1 serde types
 │   ├─ ferros-tests/     # Integration test suite, harness, and fixture programs
 │   ├─ ferros-ui/        # Terminal User Interface (parked while being rebuilt)
 │   └─ ferros-utils/     # Shared logging (tracing) and utility helpers
 ├─ fuzz/                 # cargo-fuzz targets and seed corpus (own workspace, nightly)
 ├─ docs/                 # guide/ (canonical published docs), adr/ (decisions), design/, reviews/ (historical)
 ├─ scripts/              # CI test runner and platform boundary checker
 ├─ website/              # Landing page and docs site (Astro + Starlight)
 ├─ Cargo.toml            # Workspace manifest
 ├─ JustFile              # Development task runner recipes
 ├─ rust-toolchain.toml   # Pinned Rust 1.100.0 toolchain
 ├─ AGENTS.md             # Contributor and agent guidance
 └─ ROADMAP.md            # Project goals and milestones
```

---

## 🧩 Types of Contributions

You can contribute in many ways:

- 🐞 **Report bugs:** Use the “Bug report” issue template.
- 🧠 **Propose features:** Open a “Feature request” issue or RFC discussion.
- 💻 **Submit code:** Implement tasks from the roadmap or fix open issues.
- 🧾 **Improve docs:** Clarify, expand, or add new documentation.
- 🧩 **Refactor:** Improve code structure, readability, or performance.

Check [ROADMAP.md](./ROADMAP.md) for ideas on what to work on.

---

## Website and docs site

The landing page (`/`) lives in [`website/`](./website/) and is not part of the Cargo workspace. Canonical user and architecture docs live in [`docs/guide/`](./docs/guide/) and are loaded directly by Astro Starlight (at `/docs/...`) with no sync script. Internal engineering docs (`docs/adr/`, `docs/design/`, `docs/reviews/`) stay outside `docs/guide/` and are not published. How to run the site, how it deploys to GitHub Pages, and how docs versions will work once releases are tagged is in [`website/README.md`](./website/README.md).

```bash
just website-dev
just website-build
just website-check
```

---

## ✏️ Code Style & Standards

Ferros follows **Rust’s standard style guidelines** enforced by `rustfmt` and `clippy`.

Before committing:
```bash
just fmt-check
just lint
just check-boundary
just public-api
```

### Safety & Platform Boundary Guidelines
- **Zero Unsafe in Core**: `unsafe_code = "forbid"` is set across the workspace and `crates/ferros-core` declares `#![forbid(unsafe_code)]`.
- **Platform Boundary**: `crates/ferros-core` contains no operating-system dependencies (`mach2`, `libproc`, `libc`, platform crates) and no OS `cfg` (`cfg(target_os)`, `cfg(unix)`, `cfg(windows)`, `cfg(target_family)`, including `cfg!` and `cfg_attr`). OS code belongs exclusively in platform crates (`crates/ferros-macos`).
- **Factory Isolation**: The CLI names platform crates only in `crates/ferros/src/platform.rs`.
- **Documented APIs**: Document public functions with Rustdoc comments (`///`).
- Keep PRs small and focused.

### Verification Checklist Before Submitting a PR
Ensure all verification checks pass (`just check` runs them all):
1. `just fmt-check` — Code formatting matches `rustfmt.toml`
2. `just lint` — Clippy passes with warnings denied
3. `just doc-check` — rustdoc builds with `RUSTDOCFLAGS="-D warnings"` (no broken intra-doc links)
4. `just test` — Workspace unit tests and doctests pass
5. `just test-scripts` — Shell-script tests in `scripts/tests` pass (needs git and jq)
6. `just test-tools` — `tools/ferros-dev` Swift tests pass (macOS only)
7. `just test-integration` — Real process integration tests pass
8. `just check-boundary` — Platform boundary integrity and ferros-core layering are maintained
9. `just public-api` — the public APIs of ferros-core, ferros-controller, ferros-macos and ferros-protocol match `crates/<crate>/public-api.txt` (all features) and `public-api.default.txt` (default features) (`just public-api bless` after a deliberate change; needs `brew install cargo-public-api`)

---

## 🧪 Testing

All new code should include tests when applicable. Every engine change should land with a test that exercises it.

Tests run under [cargo-nextest](https://nexte.st) (`brew install cargo-nextest`), configured in `.config/nextest.toml`. It runs each test in its own process and fails a test that leaves a child holding its output, such as a leaked fixture. It cannot run doctests, so `just test` runs those with `cargo test --doc`.

- **Run unit tests and doctests** (requires no special permissions):
  ```bash
  just test   # quiet; VERBOSE=1 just test for every test line
  # or (default nextest profile, prints every test): cargo nextest run --workspace --exclude ferros-tests --all-features
  #     cargo test --workspace --exclude ferros-tests --all-features --doc
  ```

- **Run integration tests** (launches real fixture processes):
  ```bash
  just test-integration   # quiet; VERBOSE=1 just test-integration for every test line
  # or (default nextest profile, prints every test; does not prebuild and sign FERROS_BIN): cargo nextest run -p ferros-tests
  ```
  On arm64 macOS, `scripts/cargo-test-runner.sh` automatically signs the test executable with `crates/ferros-macos/ferros.entitlements` (`com.apple.security.cs.debugger`). No `sudo` is required.

- **Run tests for an individual crate**:
  ```bash
  just test-crate ferros-core
  ```

- **Integration test fixtures**: Fixture source files are in `crates/ferros-tests/fixtures/` and integration tests are in `crates/ferros-tests/tests/`. The smallest real-process test is the [minimal example](crates/ferros-tests/README.md#minimal-example).

<a id="off-macos"></a>
### Off macOS

Off macOS (a Linux VM) `ferros-macos` compiles empty and every `#![cfg(target_os = "macos")]` test compiles empty and passes, so a pass proves nothing about them. The loop that does run there: `just test-crate ferros-core`, `just check-boundary`, and `cargo nextest run -p ferros-tests --test backend_mock --test unwind_eh_frame`. macOS failures are not reproducible there, and `#![warn(missing_docs)]` failures show only in `just lint` on macOS.

<a id="mutation-testing"></a>
### Mutation testing

To confirm a new test fails without its change, run `just mutants [BASE]` (`brew install cargo-mutants`; BASE defaults to `trunk`). It mutates only the lines changed since the merge base with BASE, including uncommitted, staged and untracked (not ignored) edits, so a change can be checked before it is committed; config is `.cargo/mutants.toml`. A `MISSED` mutant is a changed line no test notices. The report is in `mutants.out/` (gitignored). It is on demand, not a CI gate. cargo-mutants builds in a scratch copy of the tree; the copy's `.cargo/config.toml` points at its own `scripts/cargo-test-runner.sh`, so test binaries still get the debugger entitlement. The recipe points `CARGO` at `scripts/mutants-cargo.sh`, which runs each mutant's tests in two stages: unit and mock-backend tests first (a mutant they catch never starts a fixture), then the real-process tests in `ferros-tests` with `FERROS_BIN` set to the mutant's signed `ferros`. On macOS each stage runs under `ferros-dev reap --watch`, so a fixture one mutant leaked is killed before the next mutant runs. The unmutated baseline runs only the mutated package's tests, so an integration test already failing on the base shows up as caught mutants, not as a baseline failure: run `just test-integration` first. Extra arguments go to cargo-mutants (`just mutants trunk --list` lists mutants without testing them). Do not fix surviving mutants outside the PR's scope; file them.

<a id="fuzzing"></a>
### Fuzzing

`fuzz/` holds [cargo-fuzz](https://rust-fuzz.github.io/book/cargo-fuzz.html) targets. It is its own workspace, excluded from the root one, so `just test` and `just check` never build it. Targets: `dap_frame` (DAP `Content-Length` framing, `dap::transport::read_frame`), `rpc_line` (JSON lines and JSON-RPC request decoding, `rpc::wire::Framing::parse`), `dwarf_symbols` (DWARF line tables, functions, and symbolication), `dwarf_types` (DWARF type resolution, value formatting, and statics), `dwarf_locations` (DWARF variable scopes, location lists, and expressions), `unwind_eh_frame` (`.eh_frame`, `.eh_frame_hdr`, `.debug_frame`, and unwind hints), and, on macOS, `macho_header` (Mach-O headers and load commands, mapped and as single or universal files), `macho_symtab` (`LC_SYMTAB`, `LC_FUNCTION_STARTS`, and function-pointer naming from `__eh_frame` and `__unwind_info`), and `macho_compact_unwind` (`__unwind_info` lookup and arm64 encodings). `ferros` is a binary crate, so its targets compile the module in with `#[path]`; `ferros-core` and `ferros-macos` targets call `#[cfg(any(test, fuzzing))]` check functions directly (`symbols::fuzz`, `values::fuzz`, `macho::fuzz`).

Run one with `just fuzz <target>` (`brew install cargo-fuzz`, plus the nightly toolchain from `just setup`); it runs until stopped or a crash, and extra arguments go to libFuzzer (`just fuzz dap_frame -max_total_time=60`). It starts from the seeds in `fuzz/corpus/<target>` and writes new inputs to `fuzz/found/<target>` (gitignored). A crash's input lands in `fuzz/artifacts/<target>`: copy it into `fuzz/corpus/<target>` with the fix. The `replays_the_fuzz_corpus` unit test of each module runs every checked-in input through the same check on stable, so `just test` keeps them as regressions. Keep the checked-in corpus small and hand-picked; do not commit a whole `found/` directory.

<a id="microbenchmarks"></a>
### Microbenchmarks

`just bench-micro` runs [divan](https://docs.rs/divan) benches in `crates/ferros-core/benches/micro/` and prints fastest, slowest, median and mean per bench: DWARF (`load_image`, and the first-lookup `line_index_build` and `type_table_build`), line lookup (`line_at_address`, `statement_at_address`, `line_addresses`, `symbolicate`), unwinding (`cfi_recursion` through a hinted `eh_frame` FDE, 8 and 64 frames deep) and value formatting (a struct, nested structs with an enum, an array of sixteen structs). They read the checked-in sample image `crates/ferros-core/benches/data/sample.mock` (64 compilation units, 2,048 functions, in the neutral mock object format) and launch nothing, so they run on any OS without the debugger entitlement. Extra arguments go to divan: a name filter (`just bench-micro line_lookup`) or options (`--sample-count 500`). The sample is generated by `benches/micro/sample.rs`; a run fails when the checked-in bytes no longer match, and `FERROS_BENCH_REGENERATE=1 just bench-micro` rewrites them. Compare runs of two commits on one quiet machine; there is no baseline and it is not a CI gate. `just bench` (below) measures whole debugger sessions instead.

---

<a id="parallel-worktrees"></a>
## 🌳 Parallel Worktrees

Agents and contributors can work in parallel git worktrees. [Worktrunk](https://worktrunk.dev) (`brew install worktrunk`, command `wt`) runs the project hooks in `.config/wt.toml`; the first run asks you to approve them.

- Create a worktree with `wt switch -c <branch>`. Its `pre-start` hook clones the primary worktree's `target/` (the only path in `.worktreeinclude`) as an APFS reflink: about 3 s, no extra disk, and the first build reuses compiled dependencies.
- A worktree made by another tool starts with an empty `target/`. Warm it once with `wt step copy-ignored` before the first build.
- `wt merge` runs the checks from the verification checklist as its `pre-merge` hook, after rebasing. Run them alone with `wt hook pre-merge`.
- `wt remove` kills the worktree's leaked fixtures (`pre-remove`) before deleting it.

### T3 Code project scripts

T3 Code creates its worktrees without `wt`, so these hooks do not run there. Each person adds two project scripts once in their own T3 app (top-right panel, **Add project script**). They are stored per machine, not in the repo, and scripts set through T3's API are ignored:

| Name | Command | Toggles |
|---|---|---|
| Warm build cache | `wt step copy-ignored --require-include` | Run automatically on worktree creation; Wait for it to finish before the agent starts |
| Kill fixtures | `just kill-fixtures` | Run in the thread's worktree when the thread settles |

<a id="disk-usage"></a>
### Disk usage

`just storage` reports worktree and `target/` usage; `just storage clean --sweep --apply` deletes stale Cargo units. Never pass `--worktrees`, `--targets`, or `--discard-dirty` unless the user asks: they delete other agents' worktrees, caches, and uncommitted work. Always pass `--ignore "$(basename "$PWD")"` (run from the worktree root) so your own worktree is left alone.

Each worktree's `target/` starts as an APFS clone of the primary checkout's cache and costs almost nothing, but grows to several GB as it rebuilds. Cargo never deletes a build unit it stopped using (old `target/debug/build/<crate>/<hash>` and `target/debug/incremental/<crate>-<hash>` directories; each `ferros-tests` build-script run keeps its compiled fixtures), and nothing removes a worktree after its branch merges.

`just storage` (`ferros-dev storage`; see [Developer tools](#developer-tools)) scans every worktree of this repository with a progress bar, then prints one table row per worktree: branch, merged or open, dirty, idle time, `target/` size, stale bytes, and the action a full clean would take with the bytes it frees, or why it keeps the worktree. Colors appear on a terminal only (`NO_COLOR` turns them off, `FORCE_COLOR` forces them). `clean` prints the same table for the chosen actions and acts only with `--apply`:

```sh
just storage                                # report and plan; changes nothing
just storage clean --sweep --apply          # stale build units only, every worktree; safe anytime
just storage clean --all --apply            # also remove merged worktrees and empty idle targets
just storage clean --worktrees --branches --apply   # also `git branch -d` removed branches
just storage clean --all --ignore t3-1234abcd --apply   # leave one worktree alone
```

- `--ignore <worktree>` (repeatable or comma-separated) excludes a worktree from every action, sweep included, and logs it as skipped. It matches the directory name, branch, or path. An agent running a clean passes its own worktree.

- `--sweep` keeps the newest unit of each crate and deletes others untouched for `--stale-days` (2). Cargo rebuilds anything it needs.
- `--worktrees` removes a worktree whose HEAD is an ancestor of `--base` (`origin/trunk`; add `--fetch` to update it) and that has no uncommitted or untracked changes. A squash-merged branch is not an ancestor and stays. `--discard-dirty` also removes merged worktrees with changes: each one's uncommitted and untracked changes are first saved to `.git/ferros-storage-backups/<worktree>.patch` (restore with `git apply`), and a worktree whose patch cannot be written is kept. Changes inside submodules are not saved.
- `--targets` deletes `target/` of merged worktrees and of open ones idle at least `--idle-days` (7). Idle time comes from git (HEAD reflog, changed files), not `target/`, which rust-analyzer touches.
- Never touched: the primary checkout and the worktree you run from (sweep only), a worktree active in the last `--min-idle-hours` (24), and any worktree with a fixture process running from its `target/`.

Sizes: `target` and `stale` are allocated bytes, matching `du`. `frees` is the APFS private size, the bytes no clone shares, which is what deleting returns: a freshly cloned `target/` reports gigabytes but frees almost nothing.

Speed: a full scan of about 80 worktrees (280k files) takes about 1.8 s cold and 0.6 s warm.
- Directories are read with `getattrlistbulk(2)`: one syscall returns sizes for a whole batch of entries.
- Cargo units are walked in parallel on about as many threads as the machine has performance cores. More threads only add APFS lock contention.
- Unit sizes are cached in `~/Library/Caches/ferros-storage` (the tool's name before it became `ferros-dev storage`; kept so existing caches, trash, and backups stay where they were). A unit is walked again only when one of its directories' mtimes changed. The cache expires after 6 hours or after any clean. `--no-cache` runs stateless.
- A clean renames trees into `<git dir>/ferros-storage-trash/` (instant), and a detached background process deletes them; the next run finishes any leftover trash. `--foreground` deletes in place and waits.


<a id="developer-tools"></a>
### Developer tools

`tools/ferros-dev` is one Swift package using system frameworks only (Foundation, OSLog for `log-capture`, and Security for `doctor`; no package dependencies, so building needs no network): `ferros-dev <subcommand> [args]`, and `ferros-dev help` lists the subcommands; [`tools/ferros-dev/README.md`](tools/ferros-dev/README.md) maps the package. `just` recipes run it through `tools/ferros-dev/run.sh`, which builds the release binary only when it is missing or older than a file or directory under `tools/ferros-dev/Sources` or `Package.swift` (so deleting or renaming a source also rebuilds), then runs it; with nothing changed it starts in a few milliseconds.

- `Sources/FerrosDevKit/`: shared helpers (process running, terminal output and tables, worktree discovery) and the router.
- `Sources/ferros-dev/main.swift`: the subcommand table. A new subcommand is one file under `Sources/ferros-dev/Commands/` plus one line in that table; its tests go in `Tests/ferros-devTests/<Name>Tests.swift`.
- Subcommands: `storage` (disk usage; see [Disk usage](#disk-usage)) and `reap` (`just kill-fixtures`: SIGKILL fixture processes whose executable is under this worktree's `target/`, or `--prefix <dir>`; `--dry-run` lists them). `reap` reads the process table (`proc_listallpids`, `proc_pidpath`), so worktree paths with spaces work, and a sibling worktree whose name shares a prefix (`wt` and `wt2`) is never matched. `reap --watch [--prefix <dir>] -- <command...>` (what `just test-integration` and `just test-values` run nextest under) runs the command with inherited stdio in its own process group (made the terminal's foreground group while it runs, when the watcher had the terminal), forwards SIGINT, SIGTERM and SIGHUP sent to the watcher once to that group, and follows its process tree with kqueue (`EVFILT_PROC`: `NOTE_FORK`, `NOTE_EXEC`, `NOTE_EXIT`); when it exits, a process-table scan catches fixtures reparented to launchd. Every fixture under the prefix that started after the command and that the watcher saw in the command's tree (itself or an ancestor, matched by pid and start time) is reported with pid, parent pid, start time (`proc_pidinfo` `PROC_PIDTBSDINFO`) and path, then killed, and the exit status is 86. With no leak it exits with the command's status (128 + signal for a signal death); 70 when it could not follow the command (kqueue or waitpid failure). Fixtures already running when the command started are left alone and noted on stderr; orphans never seen in the tree (another run's) are left alone. `log-capture` (`just log-capture`; see [Troubleshooting](#log-capture)) collects unified-log entries and crash reports for an integration run's time window. `doctor` (`just doctor`; see [Troubleshooting](#doctor)) checks signing, the debugger entitlement, task_for_pid access and toolchains. `oracle` (`just oracle`) and `bench` (`just bench`) are described below.
- `oracle [<fixture> [<marker>]] [-- <program args>]` (`just oracle` runs every case in `tools/ferros-dev/oracle-cases.txt` and prints match, diff and skip counts; `just oracle <fixture> [<marker>]` that fixture's or marker's cases): an independent cross-check of ferros against lldb. It runs `ferros launch --json` and `xcrun lldb --batch` on the same ferros-tests fixture, stops both at the line holding `// BREAK: <marker>` (found as `fixture.marker_line` finds it, in `fixtures/<fixture>.rs`, `fixtures/c/<fixture>.c`, or a multi-file fixture's `fixtures/<fixture>/main.rs` or `lib.rs`), and compares the stopped thread's backtrace (function name, source file:line, inlined or not, per frame) and the loaded images (path and UUID). The case table has one line per `// BREAK:` marker (`OracleTests` fails when one is missing): the program arguments that reach it, `pass=<SIG>` for a signal the fixture raises at itself (ferros continues past the signal stop, which delivers it; lldb runs `process handle <SIG> -s false -p true -n false`), `send=<SIG>@<ms>` for a signal the oracle sends once the spinning fixture has used that much CPU (more than it uses before installing its handler; at most one hour), `exception=<EXC_...>` for a Mach exception both continue past, `touch=` and `{dir}` for a fixture's control directory, or `skip: <reason>` for a marker that cannot be compared; a known difference is noted in a comment there. `--pass`, `--send`, `--exception`, `--touch` or `--` arguments on the command line run one case without the table. It prints `match`, a frame-by-frame and per-image diff, or the skip reason per case, and exits with the worst status: 0 on a match or skip, 1 on a difference, 2 on a setup error (fixture build failed, marker missing, a debugger that did not stop at the breakpoint or ran past `--timeout`, default 60 s). Fixtures come from `<cargo target dir>/debug/` as `just dwarfdump` finds them (every `just oracle` form builds them first with `cargo nextest run -p ferros-tests --no-run`; `--no-build` skips that), copied with their dSYM into `target/tmp/ferros-oracle/<run>/`, which is removed afterwards together with any fixture still running from it. ferros is `$FERROS_BIN`, `--ferros <bin>`, or a copy of `cargo build -p ferros`'s binary signed with the debugger entitlement (`<exe>-signed`, from `ferros-dev signed-ferros`). lldb frames are read through its Python SB API, not `bt` text. Differences it forgives are named normalization rules (Rust hash suffixes, frames below the stack root, UUID spelling, image order and duplicates, path canonicalization, and more), listed by `tools/ferros-dev/run.sh oracle --help`; each rule that changed something is named in the output. `--save <dir>` keeps both raw outputs, for a bug report or a new parser sample under `tools/ferros-dev/Tests/OracleSamples/`. Not a CI gate; a difference that is a ferros bug becomes an issue.
- `bench [--runs N] [--out FILE] [--baseline FILE] [--update-baseline [--allow-dirty]] [--tolerance PCT]` (`just bench`, which builds the fixtures first): ferros's own resource use on fixed fixture scenarios (`launch-to-breakpoint`, `backtrace`, `step`; listed by `tools/ferros-dev/run.sh bench --help`), each a `ferros launch --json -c ...` session on a staged `nested_calls` copy ending in `kill`. The ferros process, not the fixture, is sampled: after it exits and before it is reaped (`waitid` with `WNOWAIT`), `proc_pid_rusage` (`RUSAGE_INFO_V4`) gives its lifetime peak physical footprint and user + system CPU time (Mach time converted with `mach_timebase_info`); `wait4` then gives peak RSS; wall time runs from spawn to exit. Each scenario runs once untimed, then N times (default 5). It prints a table of median and [min-max] per metric, writes JSON with the machine (model, CPU, CPU count, memory, macOS version) to `target/bench/bench.json`, and compares medians with `tools/ferros-dev/baselines/bench.json` (machine notes in `baselines/README.md`): a median more than PCT percent (default 25) and more than an absolute floor (1 MB, 3 ms CPU, 10 ms wall) above the baseline is flagged as a regression. Regressions are warnings: the exit status stays 0 (1 when a ferros run failed, 2 on a setup error), and under GitHub Actions each is also a `::warning` annotation. `--update-baseline` writes the run to the baseline file; rewrite it on a quiet machine when a change is meant to move the numbers. It refuses (exit 2), before running and again before writing, when a tracked file other than the baseline has uncommitted changes or `git status` fails, so the baseline names the commit it measured; `--allow-dirty` writes anyway and records the commit as `<sha>+dirty`. ferros is `$FERROS_BIN`, `--ferros <bin>`, or a signed copy of `cargo build -p ferros`'s debug binary (`<exe>-signed`, from `ferros-dev signed-ferros`). The CI integration job runs it and uploads the JSON as the `bench` artifact, never failing on it.
- `signed-ferros`: runs `cargo build -p ferros` and prints the absolute path of `<exe>-signed`, a copy signed with `crates/ferros-macos/ferros.entitlements`. It re-signs only when the size or modification time of the binary or the entitlements file changed since the last signing (the key is in `<exe>-signed.key`), so editing the entitlements takes effect without a rebuild. `just test-integration` and `just test-values` export it as `FERROS_BIN` (unless already set); `oracle` and `bench` use it when neither `--ferros` nor `FERROS_BIN` is given.
- `just test-tools` runs `swift test --package-path tools/ferros-dev` (XCTest). CI runs it in the `tools-macos` job.

`tools/zed-e2e` is a separate, manual editor smoke test, not part of `ferros-dev`. A Swift script drives Zed's debugger UI with keystrokes and screenshots, a shim logs the DAP traffic, and a small program serves as the debug target. Setup, keys and the checklist: [`tools/zed-e2e/README.md`](tools/zed-e2e/README.md). Not a CI gate. Zed's request shapes are pinned by `crates/ferros-tests/tests/native/dap_zed.rs`.

---

<a id="code-navigation"></a>
## Code navigation

In Claude Code, the `LSP` tool (rust-analyzer) answers semantic questions. Load it first with `ToolSearch` query `select:LSP`. Use `rg` for text, comments, and non-Rust files.

| Question | `operation` |
|---|---|
| Where is this defined? | `goToDefinition` |
| Who uses this? (before renaming or changing a signature) | `findReferences` |
| Who implements this trait (`Backend`, `ObjectFormat`, `TargetRuntime`)? | `goToImplementation` |
| What is this type / what does it return? | `hover` |
| Who calls this function? | `prepareCallHierarchy`, then `incomingCalls` |
| What is in this file? | `documentSymbol` |
| Find a symbol by name | `workspaceSymbol` (pass `query`) |

`line` and `character` are 1-based and must point at the symbol's name. Right after a session starts, rust-analyzer is still indexing the workspace: an empty `workspaceSymbol` or `findReferences` result then means "not indexed yet", not "unused". Retry, or confirm with `rg`, before deleting or renaming anything. Other agents (Codex, Cursor) have no `LSP` tool; use `rg` and the per-crate `AGENTS.md` maps.

---

<a id="agent-skills"></a>
## Agent skills

Shared agent skills come from the `vendor/agent-skills` submodule ([Agent-Skills](https://github.com/JamalLyons/Agent-Skills)); `.claude/skills/<name>` are relative symlinks into it.
After cloning, run `git submodule update --init`. Cargo and CI do not need it.
Update the pin with `git submodule update --remote vendor/agent-skills`, then commit the new pointer. A new upstream skill needs a matching `.claude/skills/<name>` symlink.
`just skills-sync` (run by the Claude Code `SessionStart` hook in `.claude/settings.json`) moves the primary checkout's submodule to the latest `origin/trunk` and runs its `install.sh --replace-links`, which links every skill into `~/.claude/skills`, `~/.agents/skills` and `~/.gemini/config/skills` for any agent. It never changes the committed pin, so the primary checkout shows `M vendor/agent-skills` while it is ahead; do not commit that by accident. Agents without the hook still read the global links from the last sync.

Repo-local skills are not part of that submodule. They live in `.agents/skills/<name>/SKILL.md` (provider-neutral; Codex reads this directory). `.claude/skills/<name>` and `.cursor/skills/<name>` are relative symlinks to that directory for the local skill, so Claude Code and Cursor load the same file. Invoke a skill by its `name`.

---

## 🩺 Troubleshooting

<a id="doctor"></a>
Start with `just doctor` (`ferros-dev doctor`). It checks, without sudo and without changing anything, and prints `pass`, `fail`, `warn` or `skip` per check with the command that fixes it:
- `debugger-signature`, `debugger-entitlement`: `target/debug/ferros` has a valid signature (ad-hoc is fine) carrying the key in `crates/ferros-macos/ferros.entitlements`. A plain `cargo build` relinks it without the entitlement; fix: `just sign-debugger target/debug/ferros`. Skipped with a `just build` hint when it is not built.
- `runner-copies`: the cargo runner's live cached signed copies (`<exe dir>/.ferros-runner/<exe>/signed/`, see below: the copy the cache's `.stamp` names, for executables that still exist) carry the entitlement. Skipped when there are none yet.
- `taskport-rule`: the `system.privilege.taskport` authorization rule task_for_pid consults, read with `AuthorizationRightGet`. Passes for `allow` (what CI writes), for a rule that admits `_developer` members without a prompt, and for the macOS default (class `user`, group `_developer`, `authenticate-user`) in a session with a screen, where you approve the "Developer Tools Access" dialog once. Warns for that default in a session without a screen (SSH, CI): launches hang there. Fails for `deny`.
- `devtools-security`, `developer-group`: `DevToolsSecurity -status` reports enabled, and you are in the group the taskport rule names (`_developer` by default).
- `rustup`, `rust-toolchain` (the channel and components in `rust-toolchain.toml`), `nightly-rustfmt`, `cargo-nextest`, `just`, and `cargo-public-api` (a warning only): what `just setup` installs. Nothing is downloaded or built.

It exits 1 when any check fails (warnings and skips do not), and also prints the macOS version and architecture. `just doctor --json` prints `{"checks":[{"detail","fix","id","status"}],"ok","schema","system":{"arch","os"}}` with sorted keys (`fix` is `null` when there is nothing to run); `--skip <id>` leaves a check out. The `integration-macos` CI job runs it as its "Debugging permission status" step.

If a test fails with "task_for_pid was denied":
- If not signed: run through `just test-integration` so the cargo runner signs the executable automatically.
- If signed but denied: check `DevToolsSecurity -status` (Developer Mode must be enabled).
  ```sh
  DevToolsSecurity -status
  ```
- If the detail says `Session::launch did not return within 5s`: macOS is waiting for a "Developer Tools Access" authorization. In a desktop session, approve the dialog once. On a machine with nobody at the screen (CI), the dialog cannot be answered; the `integration-macos` job in `.github/workflows/rust.yml` shows the machine setup step that removes it. The harness kills the half-launched fixture either way.

Two environment switches are available for diagnostic and harness verification:
- `FERROS_TEST_UNSIGNED=1`: runs without the debugger entitlement to verify the permission-failure path.
- `FERROS_RUNNER_SKIP=1`: execs the Cargo artifact unchanged, with no signature check. `just test` sets it, since unit tests need no entitlement; it saves about 30 ms per test process.
- `FERROS_TEST_FORCE_FAIL=1`: triggers an intentional harness test failure with a running fixture to verify process cleanup.

When the runner needs to change a signature, it executes a cached copy alongside the Cargo artifact. A `.stamp` file there records the file identity the copy was made from, so the one-process-per-test runs under nextest skip re-checking signatures until the executable or the entitlements file changes. A full `cargo clean` removes these copies. Use `just sign-debugger` to sign an artifact for direct execution.

<a id="log-capture"></a>
After an integration run, `just log-capture` collects what macOS logged about it: unified-log entries of `taskgated`, `taskgated-helper`, `authd`, `SecurityAgent` and `amfid` (the processes behind task_for_pid and code-signing decisions), and crash reports (`.ips`) of `ferros` and `ferros-*` processes, fixtures included. The window runs from the start of the last `just test-integration` (it writes epoch seconds to `target/test-integration.start`) until now, so nothing from before the run is included. The output, replaced each run, is `target/log-capture/`: `log.txt` (one line per entry, oldest first), `<process>.json` per process, `crash-reports/`, and `capture.txt` (window, log source, counts, errors). The `integration-macos` CI job uploads it as the `integration-log-capture` artifact whether the tests pass or fail.
- Any window: `tools/ferros-dev/run.sh log-capture --since <time> [--until <time>] --out <dir>`, where `<time>` is epoch seconds (`date +%s`) or ISO-8601 with a zone (`2026-12-05T20:40:00Z`).
- Log source: OSLogStore at system scope. Reading other processes' entries needs an administrator account (CI runners and most developer Macs are; no sudo) or root. When logd refuses the store, the tool prints why and falls back to `log show` over the same window (`--source store` or `--source log-show` forces one). Current-process scope is no fallback: it holds only the tool's own entries. If both are refused (for example from a sandboxed process), it still copies crash reports and exits 1.
- Crash reports come from `~/Library/Logs/DiagnosticReports` and, when readable (members of `_analyticsusers`, which includes administrators), `/Library/Logs/DiagnosticReports`; a report is chosen by file name or its first (header) line and modification time. ReportCrash writes a report a second or two after the crash, so run `just log-capture` after the run has finished, not during it.

<a id="signing-a-binary"></a>
### Signing a binary by hand

See [`docs/guide/signing.md`](./docs/guide/signing.md) for the full signing and permissions guide (`just install`, `just sign-debugger`, and raw `codesign` usage). Quick command:

```sh
just sign-debugger target/debug/ferros
# raw: codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - <binary>
```

Leaked fixtures: after an interrupted run, `pgrep -fl ferros-fixture-` lists orphans (also from other worktrees); `just kill-fixtures` kills only this worktree's. Do not use `pkill -f ferros-fixture-`.

---

## 🗃️ Commit & PR Guidelines

- Write **clear, descriptive commit messages**:
  ```
  feat(core): step over software breakpoints and hide traps in memory
  feat(macos): single-step threads and keep others suspended on resume
  fix(core): clear process ownership on exit
  docs: describe platform boundary and update architecture guide
  ```

- Follow the [Conventional Commits](https://www.conventionalcommits.org/) style:
  - `feat:` – new feature
  - `fix:` – bug fix
  - `refactor:` – non-breaking code improvements
  - `docs:` – documentation updates
  - `test:` – adding or improving tests
  - `chore:` – tooling or maintenance

- Each PR should:
  - Reference related issues (`Closes #42`).
  - Pass CI and all 5 verification checks.
  - Include relevant documentation updates.

---

## 💬 Communication & Collaboration

- Discussions happen in **GitHub Issues** and **Discussions** tabs.
- Be respectful and constructive — follow the [Rust Code of Conduct](https://www.rust-lang.org/policies/code-of-conduct).
- Use threads for focused discussions.

---

## 🚀 Submitting Your First PR

1. Commit your changes:
   ```bash
   git add .
   git commit -m "feat(core): add watchpoint tracking"
   ```

2. Run the verification checks:
   ```bash
   just fmt-check
   just lint
   just test
   just test-integration
   just check-boundary
   just public-api
   ```

3. Push your branch:
   ```bash
   git push origin feature/my-feature
   ```

4. Open a Pull Request on GitHub:
   - Use a clear title and description.
   - Link to related issues or roadmap items.
   - Ensure CI passes before requesting review.

5. Wait for review and make requested changes.

---

## 🧑‍🤝‍🧑 Contributor Recognition

Contributors are listed in the **README** and on the project site.
Significant contributors may be invited to join the Ferros core team.

---

## 🧾 License

By contributing to Ferros, you agree that your contributions will be licensed under:

```
Apache-2.0
```

---

> 🦀 **Ferros** — built from the same element as Rust.
> Thank you for helping build the future of Rust debugging.
