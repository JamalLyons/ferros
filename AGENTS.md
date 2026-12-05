# Agent and Contributor Guide

## What this is
Ferros is a Rust debugger designed for macOS arm64. The long-form narrative is [`docs/architecture.md`](docs/architecture.md). Architecture decisions that are still open are recorded under [`docs/adr/`](docs/adr/README.md). Ownership, lifetimes, and MIR there are goals, not current behavior; its crate map, `Session`/`Backend` split, image list, stop channel, and `BreakpointStore` description match the code.

`docs/reviews/` is historical, not current guidance. Human setup (worktrees, T3 scripts, troubleshooting) is in [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Module map
Cargo workspace members under `crates/`, one purpose each:

- `ferros`: CLI: the REPL (`src/repl/`), the interactive JSON-lines and `ferros rpc` request loop (`src/rpc/`), and the `ferros dap` server (`src/dap/`). Names a platform crate only in `crates/ferros/src/platform.rs`.
- `ferros-core`: portable engine. No OS API, no object-file format, no OS `cfg`, no `unsafe`.
- `ferros-macos`: macOS `Backend` and all Mach-O knowledge. The only crate allowed to use `unsafe`.
- `ferros-tests`: fixture binaries, integration harness, tests that debug real processes.
- `ferros-utils`: shared logging (`tracing`).
- `ferros-protocol`: JSON contract v1 serde types (envelopes, `stop`, `error` codes, payloads) built from `ferros-core` types, and the hand-written DAP types (`src/dap/`). Depends only on `ferros-core`, `serde`, `serde_json`.
- `ferros-mir`: empty member, reserved for a future compiler-IR crate.
- `ferros-ui`: parked TUI. Excluded from the workspace (root `Cargo.toml` `exclude`); does not build against the current engine.

There is no `ferros-linux` or `ferros-windows` crate.

Per-crate module maps (where each file is, which to open first): [`crates/ferros-core/AGENTS.md`](crates/ferros-core/AGENTS.md), [`crates/ferros-macos/AGENTS.md`](crates/ferros-macos/AGENTS.md), [`crates/ferros-tests/AGENTS.md`](crates/ferros-tests/AGENTS.md). They add no rules; Conventions below stay the contract.

## Key interfaces
Read before changing engine behavior; module docs carry the contracts. Paths under `crates/`.

| Interface | Path | What it is |
|---|---|---|
| `Backend` and its types | `ferros-core/src/backend/` | Mechanism trait (`mod.rs`); `StopEvent`, `LaunchSpec`, `LoadedImage`, `ResumeRequest` (`types.rs`). `mock.rs`: in-memory backend. |
| `Session` | `ferros-core/src/session/mod.rs` | Policy engine; owns a `Box<dyn Backend>` and the process state machine. |
| `session::lifecycle` | `ferros-core/src/session/lifecycle.rs` | `launch`, `attach`, `detach`, `resume`, `kill`, `wait`. |
| `session::breakpoints` | `ferros-core/src/session/breakpoints.rs` | Software-breakpoint table; logical breakpoints (file, function, address). |
| `session::stepping` | `ferros-core/src/session/stepping.rs` | Resumable, serial step-over of software breakpoints. |
| `session::line_stepping` | `ferros-core/src/session/line_stepping.rs` | Source-line step over, into, out. |
| `session::location` | `ferros-core/src/session/location.rs` | Resolves a `BreakpointLocation` to sites in the main executable. |
| `session::stack` | `ferros-core/src/session/stack.rs` | Stack traces and symbolication. `Session::stack_trace_with_registers` returns logical frames, their `FrameRegisters`, and DWARF lookup addresses from one unwind. Asks `ObjectFormat` for symbol tables and unlisted images. |
| `session::variables` and `values` | `ferros-core/src/session/variables.rs`, `ferros-core/src/values/` | `Session::frame_variables` and `Session::selected_frame_variables` read frame arguments and locals. `scope.rs` walks DWARF scopes, `location.rs` evaluates storage locations, and `types.rs` resolves types per image through `BinaryImage::types`. `statics.rs` indexes statics, read through `Session::statics` and `Session::static_variable` (`ferros-core/src/session/statics.rs`). `format.rs` renders typed values for the `locals`, `print` and `globals` REPL commands in `ferros/src/repl/commands/values.rs` and `globals.rs`. `tree.rs` and `session/value_tree.rs`: value trees with lazily expanded, paged children (`Session::variable_node`, `path_node`, `expand_value`); handles end at the next stop. |
| `controller` | `ferros-core/src/controller/` | Front-end handle (`Controller`): a worker thread owns the `Session` (only it calls it) and serves launch, attach, resume, step, interrupt, kill, detach requests; publishes `Continued`, `Stopped`, `Exited` events. Front ends inspect and edit the stopped program only through typed requests (`controller/inspect.rs`); `with_session` is `test-util` only. `Interrupter` stops the program from any thread; `Requester` sends any request from another thread. Dropping the handle kills a launched target, detaches a stopped attached one (a running attached one is interrupted and detached by `Session`'s drop). The REPL (`ferros/src/repl/`), JSON/RPC (`ferros/src/rpc/`), and DAP (`ferros/src/dap/`) are its clients. |
| `ferros-protocol` | `ferros-protocol/src/` | JSON contract v1 serde types (`envelope`, `stop`, `error`, `breakpoint`, `frame`, `variable`, `payloads`, `hex`) built from `ferros-core` and controller types, plus hand-written DAP protocol types (`dap/`: `message`, `requests`, `events`, `breakpoints`, `inspect`). |
| `ferros::rpc` | `ferros/src/rpc/` | Interactive JSON-lines (`--json` without `--batch`/`--command`) and JSON-RPC 2.0 (`ferros rpc launch\|attach`) stdio loop over `Controller`; `wire.rs` parses and formats both framings. |
| `ferros::dap` | `ferros/src/dap/` | Debug Adapter Protocol server (`ferros dap`, stdio or `--port` TCP): `transport.rs`, `lifecycle.rs`, `breakpoints.rs`, `execution.rs`, `inspect.rs`, and stop-scoped `handles.rs` over `Controller`. |
| `ObjectFormat` | `ferros-core/src/objfile/` | Format-neutral image trait (ADR 0001): mapped layout, build identity, symbol tables, DWARF/CFI bytes, unwind hints. `mock.rs`: `MockObjectFormat` (`test-util`). `ferros_macos::macho::MachOFormat` is the Mach-O implementor; `ferros_macos::new_session` pairs it with `MacOSBackend`. |
| `session::images` | `ferros-core/src/session/images.rs` | Loads `Backend::images` into the symbol cache. Reuses an image while `types::same_build` holds: two different known build ids are a new build, `BuildIdentity::Unknown` is no evidence, `Absent` never matches. |
| `session::exits` | `ferros-core/src/session/exits.rs` | Non-local exits (panic landing pads, `longjmp`) so step-out sees a frame leave. Images and entry symbols come from the session's `TargetRuntime`. |
| `TargetRuntime` | `ferros-core/src/runtime/` | Platform runtime knowledge: non-local exit sources, signal-trampoline saved state, system mutex lock state. Set with `Session::with_runtime`; without one nothing is trapped. `mock.rs`: `MockRuntime` (`test-util`). `ferros_macos::MacOSRuntime` implements it (libunwind, `__longjmp`, xnu `_sigtramp` frame, `pthread_mutex_t`). |
| Stop channel | `Session::wait` → `StopEvent` (`ferros-core/src/backend/types.rs`) | The event a backend actually returns. |
| `MacOSBackend` | `ferros-macos/src/task/` | Mach task ports, exception messages, `posix_spawn`. `mod.rs`: the struct and inherent API; `backend.rs`: the `Backend` impl and `Drop`; `handler.rs`, `thread_actions.rs`, `ptrace.rs`, `state.rs`: its helpers. `Backend::images` is `src/images.rs` (the dyld image list, not only the main executable). |
| Test harness | `ferros-tests` | `harness::run`, `fixture!`, `tests/`. See that crate's README. |

## Architecture decisions
[`docs/adr/README.md`](docs/adr/README.md) indexes the records. An accepted record is an owner decision, restated in Conventions when it binds day-to-day work; a proposed record is not a rule. [ADR 0001](docs/adr/0001-object-file-boundary.md) is accepted.

## Toolchain
Rust/Cargo 1.100.0 with `clippy` and `rust-analyzer`, pinned by `rust-toolchain.toml`. Claude Code sessions get rust-analyzer diagnostics and navigation through the `rust-analyzer-lsp` plugin enabled in `.claude/settings.json`. Formatting: `cargo +nightly fmt` (unstable options in `rustfmt.toml`). Task runner: `just`.

## Code navigation
In Claude Code, use the `LSP` tool (rust-analyzer) for semantic questions about Rust code. It is deferred: load it first with `ToolSearch` query `select:LSP`. Use `rg` for text, comments, and non-Rust files.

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

## Build
```sh
just build
```

## Sign
`task_for_pid` attach requires root or the `com.apple.security.cs.debugger` entitlement. `.cargo/config.toml` runs `scripts/cargo-test-runner.sh`, which ad-hoc signs every executable Cargo invokes (`cargo test`, `cargo nextest run`, `cargo run`, doctests) with `crates/ferros-macos/ferros.entitlements`. Sudo is not needed and must not be used for tests.

To sign a manually executed binary:
```sh
just sign-debugger target/debug/ferros
```
Raw: `codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - <binary>`.

## Test
Tests run under [cargo-nextest](https://nexte.st) (`brew install cargo-nextest`; config in `.config/nextest.toml`), which runs each test in its own process and fails a test whose child still holds its stdout or stderr (a leaked fixture). Nextest cannot run doctests, so `just test` adds `cargo test --doc`.
```sh
just test                     # unit tests (nextest) and doctests; excludes ferros-tests, no entitlement needed
just test-integration         # launches real fixture processes with signed runners
just test-crate ferros-core   # one crate
just fmt-check
just lint                     # clippy, warnings denied
just check-boundary
just check                    # the five pre-commit checks below; changes no tracked file
```

`just test`, `just test-integration`, and `just check` are quiet by default: passing tests print no per-test lines (doctests still print their short `running N tests` / `test result:` summary), and `just check` prints one line per step and saves each step's log as `target/check-logs/<step>.log`. If a step fails, it prints that log's last lines. Set `VERBOSE=1` for full output. Without it, `NEXTEST_PROFILE` selects the nextest profile for `just test` and `just test-integration`.

Before committing, all five must pass: `just fmt-check`, `just lint`, `just test`, `just test-integration`, `just check-boundary`. `just check` runs exactly those five and changes no tracked file.

Targeted loop while iterating (the `just` recipes take no filter). A bare filter matches any test whose name contains it; `-E 'test(=<area>::<name>)'` selects one test exactly:
```sh
cargo nextest run -p ferros-core session::tests::            # one engine module's unit tests
cargo nextest run -p ferros-tests --test native stepping::   # one integration area
cargo nextest run -p ferros-tests --test backend_mock        # mock-backend engine tests, any OS
```

Off macOS (a Linux VM) `ferros-macos` compiles empty and every `#![cfg(target_os = "macos")]` test compiles empty and passes, so a pass proves nothing about them. The loop that does run there: `just test-crate ferros-core`, `just check-boundary`, and `cargo nextest run -p ferros-tests --test backend_mock --test unwind_eh_frame --test platform_boundary`. macOS failures are not reproducible there, and `#![warn(missing_docs)]` failures show only in `just lint` on macOS.

Dump a built fixture's DWARF with `just dwarfdump <fixture> --debug-line` (after `cargo nextest run -p ferros-tests --no-run`); see `crates/ferros-tests/README.md`.

"task_for_pid was denied" or `Session::launch did not return within 5s`: see Troubleshooting in [`CONTRIBUTING.md`](CONTRIBUTING.md). Run integration tests via `just test-integration` so the runner signs them.

## Rule
Every engine change lands with an integration test in `crates/ferros-tests` that fails without the change. Known-broken behaviour keeps its test as `#[ignore = "..."]` with a comment naming the fixing issue; never delete it.

To confirm a new test fails without its change, run `just mutants [BASE]` (`brew install cargo-mutants`; BASE defaults to `trunk`). It mutates only the lines in `git diff BASE...HEAD` and runs the whole workspace's tests under nextest against each mutant; config is `.cargo/mutants.toml`. A `MISSED` mutant is a changed line no test notices. The report is in `mutants.out/` (gitignored). It is on demand, not a CI gate: each mutant rebuilds and re-runs the signed integration tests (about a minute each). cargo-mutants builds in a scratch copy of the tree; the copy's `.cargo/config.toml` points at its own `scripts/cargo-test-runner.sh`, so test binaries still get the debugger entitlement, and the recipe kills any fixture left running from the copy. The unmutated baseline runs only the mutated package's tests, so an integration test already failing on the base shows up as caught mutants, not as a baseline failure: run `just test-integration` first. Extra arguments go to cargo-mutants (`just mutants trunk --list` lists mutants without testing them). Do not fix surviving mutants outside the PR's scope; file them.

Before merge, an agent's PR is scored against the fixed rubric in [`.agents/skills/score-pr/rubric.md`](.agents/skills/score-pr/rubric.md) with the `score-pr` skill (`just score-pr <PR>`): pass, fail or not applicable per rule, with evidence. The agent that wrote the PR does not score it. The verdict is advisory for the first five scored PRs, then a fail blocks merge until fixed or a reviewer records why it does not apply. `just test-scripts` tests the scorer.

## Writing an integration test
Real-process tests are one binary, `crates/ferros-tests/tests/native/`: one module per area (`tests/native/<area>.rs`, declared in `tests/native/main.rs`), each gated with `#![cfg(target_os = "macos")]`. Run one area with `cargo nextest run -p ferros-tests --test native <area>::`. Nextest gives every test its own process, but plain `cargo test` still runs all areas in one process, so a test that depends on process-wide state (its own IPC port counts, signal dispositions, environment variables, a global `tracing` subscriber) gets its own binary instead, as `tests/exceptions.rs` does. Do not rely on another test having run first, either: a process-wide cache filled by an earlier test hides a broken test under `cargo test` that fails alone under nextest. Run every test body inside `harness::run(|t| { ... })`. Resolve fixtures with `fixture!("name")` and breakpoint lines with `fixture.marker_line("<name>")`. Never hard-code line numbers or `target/...` paths. Full example and API: `crates/ferros-tests/README.md`.

Exceptions (tests that launch no fixture):
- `tests/backend_mock/` (in-memory `MockBackend`), `tests/unwind_eh_frame.rs` (synthetic image in `MockObjectFormat`, fake memory), and `tests/platform_boundary.rs` (reads source files and `cargo metadata`) use neither the macOS gate nor the harness.
- A test that launches nothing (for example attaching to a pid that has already exited, in `tests/native/macos_crate.rs`) may skip `harness::run`; it keeps the macOS gate and says why in a comment.

## Leaked processes
A suspended fixture keeps inherited pipes open and can hang the next command. After any integration run, verify no orphaned fixtures remain:
```sh
pgrep -fl ferros-fixture-
```
It prints nothing and exits 1 when none match; it also lists other worktrees' fixtures. If a run was interrupted, clean up only this worktree's fixtures:
```sh
just kill-fixtures
```
It prints each process it kills; exits 0 when none match. Do not use `pkill -f ferros-fixture-`: it also kills fixtures that agents in other worktrees are debugging and fails their runs.

## Parallel worktrees
Agents work in parallel git worktrees. A worktree not made by `wt switch -c` has an empty `target/`: run `wt step copy-ignored` once before the first build. Worktrunk and T3 setup: [`CONTRIBUTING.md`](CONTRIBUTING.md).

Disk: `just storage` reports worktree and `target/` usage; `just storage clean --sweep --apply` deletes stale Cargo units. Never pass `--worktrees`, `--targets` or `--discard-dirty` unless the user asks: they delete other agents' worktrees, caches and uncommitted work. Always pass `--ignore "$(basename "$PWD")"` (run from the worktree root) so your own worktree is left alone. Details: Disk usage in [`CONTRIBUTING.md`](CONTRIBUTING.md).

## Skills
Shared agent skills come from the `vendor/agent-skills` submodule ([Agent-Skills](https://github.com/JamalLyons/Agent-Skills)); `.claude/skills/<name>` are relative symlinks into it.
After cloning, run `git submodule update --init`. Cargo and CI do not need it.
Update the pin with `git submodule update --remote vendor/agent-skills`, then commit the new pointer. A new upstream skill needs a matching `.claude/skills/<name>` symlink.
`just skills-sync` (run by the Claude Code `SessionStart` hook in `.claude/settings.json`) moves the primary checkout's submodule to the latest `origin/trunk` and runs its `install.sh --replace-links`, which links every skill into `~/.claude/skills`, `~/.agents/skills` and `~/.gemini/config/skills` for any agent. It never changes the committed pin, so the primary checkout shows `M vendor/agent-skills` while it is ahead; do not commit that by accident. Agents without the hook still read the global links from the last sync.

Repo-local skills are not part of that submodule. They live in `.agents/skills/<name>/SKILL.md` (provider-neutral; Codex reads this directory). `.claude/skills/<name>` and `.cursor/skills/<name>` are relative symlinks to that directory for the local skill, so Claude Code and Cursor load the same file. Invoke a skill by its `name`.


## Conventions
- Platform and format boundary: `crates/ferros-core` is platform-neutral and format-neutral: no OS dependency (`mach2`, `libproc`, `libc`), no OS `cfg` (`target_os`, `target_family`, `target_vendor`, `target_env`, a `unix`/`windows` predicate in `cfg`, `cfg!` or `cfg_attr`, or `std::os::unix` / `std::os::windows`), no `unsafe`, no object-file format knowledge. All macOS code, including Mach-O (`MH_MAGIC` scanning, `LC_SYMTAB`, compact unwind, `LC_UUID`), lives only in `crates/ferros-macos`. A future `ferros-linux` (ELF) or `ferros-windows` (PE/COFF) crate keeps its own OS and format code; it never enters `ferros-core` or the other platform crate. DWARF consumption stays in `ferros-core` behind a format-neutral trait. `ferros-core` sees images only through `objfile::ObjectFormat` and does not depend on the `object` crate. `just check-boundary` and `crates/ferros-tests/tests/platform_boundary.rs` enforce both halves per accepted [ADR 0001](docs/adr/0001-object-file-boundary.md): no OS crate, no OS `cfg`, no `unsafe`, no object-file parser dependency, no Mach-O text in core sources, comments included (`MH_MAGIC`, `LC_*`, `macho`/`Mach-O`, `nlist`, `__LINKEDIT`, `__unwind_info`, compact unwind, `dSYM`, and similar), and no macOS runtime text (`dylib`, `dyld`, `libunwind`, `libsystem_`, `unw_resume`, `__longjmp`, `xnu`, `_sigtramp`, `ucontext`, `mcontext`, `sigframe`, `uc_mcsize`): system libraries and signal frames come from `runtime::TargetRuntime`. The only `cfg(target_os)` switch outside the platform and test crates is `crates/ferros/src/platform.rs`.
- `unsafe`: forbidden workspace-wide via `unsafe_code = "forbid"` in the root `Cargo.toml`. Only `crates/ferros-macos` permits it, for raw Mach FFI bindings.
- Formatting: Governed by `rustfmt.toml`. Format all code with `just fmt`.
- File maps: an implementation file under `crates/*/src/` longer than 1,000 lines (unit-test modules excepted) has a `Map of this file` heading (any level) in its leading `//!` docs, naming its items in source order; `just check-boundary` fails otherwise.
- Linting: `just lint` runs clippy with warnings denied. The workspace enables the `pedantic` and `cargo` lint groups; `crates/ferros-core` and `crates/ferros-macos` opt out of `pedantic` for now.
