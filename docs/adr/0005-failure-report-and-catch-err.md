# 0005. One-shot test failure reports (`failure_report`) and `?` error-propagation capture (`catch err`)

- Status: Accepted
- Date: 2026-12-29
- Accepted: owner decision 2026-12-29
- Tracking: [Epic #1527](https://github.com/JamalLyons/ferros/issues/1527) (target `0.1.1`, after `0.1.0` closes #1514 and #1515)
- Related: [ADR 0001](0001-object-file-boundary.md), [ADR 0002](0002-host-controller-facade.md), [ADR 0004](0004-delta-identity.md), [Failure report and `catch err` design spec](../design/failure-report-and-catch-err.md), owner decisions #1283 and #1388

## Context

Epic #1259 shipped compact agent-oriented inspection (`--view agent`, stop bundles, `--delta` with `FrameKey`/`VariableKey`, `pin`, `query`, `log ... collect`, `tasks --chains`, and `ferros-mcp`). However, pilot evaluations (`tools/agent-eval/results/2026-12-22-haiku/README.md` and `2026-12-22-harder-cases/README.md`) and real-world agent workflows revealed that **adoption friction**, not protocol expressiveness, is the main barrier to agents relying on Ferros:

1. **Multi-turn session friction in MCP and missing test entry:** `ferros rpc` and `ferros-mcp` currently expose only `launch` and `attach` on pre-built binary paths; an agent debugging a failing `cargo test` must build the test, locate the executable, launch, set traps, continue, inspect, and quit across 6+ tool calls.
2. **No deadline in batch / test runs:** A deadlocked or hung test blocks indefinitely until an external kill terminates the session, leaving the agent with zero thread or async task state.
3. **`-> Result` tests are blind to `catch panic`:** When a Rust test fails by returning `Err(...)` via `?`, `catch panic` never triggers; the debugger sees `exited 101` after all frames and locals are gone, leaving only libtest's terse `Error: ...` line.
4. **Prior scope boundaries:** Owner decision #1283 rejected stateful probe-script languages and differential runs (`ferros diff`), and #1388 scopes `0.1.0` to reliability and trust fixes (with Linux and expression operators as the next major headline).

Any design must preserve [ADR 0001](0001-object-file-boundary.md) (`ferros-core`, `ferros-controller`, and `ferros-protocol` remain platform-neutral, format-neutral, and `unsafe`-free), keep JSON contract v1 strictly additive, and uphold Ferros's trust contract (never print guessed or ABI-corrupted values).

## Options considered

### 1. How agents run and diagnose a failing test

- **Option 1A — Declarative probe-spec DSL (`ferros investigate --spec ...`)**: Rejected. Introduces a second command language alongside the REPL/JSON/RPC surface, contradicts #1283, and adds maintenance burden before unprompted adoption is proven.
- **Option 1B — MCP-only multi-command wrapper over `ferros rpc`**: Rejected. Leaves CLI users, CI scripts, and `ferros-sdk` embedders without a shared deadline or report assembly path, and still forces `ferros-mcp` to duplicate Cargo test discovery.
- **Option 1C — Controller-owned deadline + `ferros test --report` + stateless MCP `debug_test`**: Proposed.
  - `ferros-controller` owns timed run-until-stop-or-deadline with automatic interrupt, so every front end (CLI, RPC, DAP, TUI, `ferros-sdk`) benefits.
  - `ferros-protocol` defines one additive `failure_report` payload reusing the existing `AgentStop` unchanged.
  - `ferros test --report` builds/runs the target test, prints a single compact line on pass (preserving `cargo test`'s exit code), and emits one bounded `failure_report` on failure or timeout.
  - `ferros-mcp` adds a single stateless `debug_test` tool that invokes `ferros test --report` and returns the report directly, with no session lifecycle to manage or leak.

### 2. How to capture Rust `Result::Err` origins

- **Option 2A — General return-value breakpoints (`break return <fn> if result is Err`)**: Deferred. Rust's ABI is unstable and differs from the C ABI across optimization levels (e.g., 1-byte niches in `w0` with junk upper bits at `-O2`, split `w0`/`w1` pairs, `x8` sret clobbered before `ret` at `-O0`, tail calls with no `ret`, inlined callees with no return, and `async fn` returning `Poll<Result<...>>`). Printing a wrong decoded return value violates Ferros's trust contract.
- **Option 2B — AST / compiler-coupled semantic probes (`syn`, `subrosa`/`rsc`, MIR)**: Deferred. `syn` sees pre-expansion source and misses macro-generated code (`#[tokio::main]`, `select!`, `#[instrument]`), and coupling to a non-Cargo build system excludes standard Cargo workspaces.
- **Option 2C — Trap `core::result::Result::from_residual` (`catch err`) in `ferros-core`**: Proposed.
  - Without optimization, every `?` on a `Result::Err` in a function that returns a `Result` invokes `Result::from_residual`, sync and `async fn`, across the supported rustc toolchains. The `Ok` path never does, at any level. With optimization the compiler can remove the call, mostly where the error is passed on unchanged. Measured with Rust 1.100 (#1529): of 44 failing `?`, 21 are left at `-O1` and 15 at `-O2` and `-O3`; of 120 that convert the error, 116 and 108. It can also give one `?` two places, which `catch err` counts once when the code leads from one to the other.
  - The error value arrives as a normal function argument rather than an unstable return-value register layout, requiring no ABI return decoding.
  - Requires fixing residual enum discriminant decoding in `ferros-core` (`values/pretty/enums.rs`) first so the residual prints cleanly instead of `<unavailable: enum has no readable discriminant>`.
  - Because `core::result::Result::from_residual` is standard-library knowledge (not OS or object-file knowledge), discovery and trapping belong in `ferros-core` (`session/error_returns.rs`), modelled directly on `session/panics.rs` (`take_site` and `SiteOwner`).

### 3. Recording vs. stopping on `catch err`

- **Option 3A — Stop on first `Err` only**: Rejected. Healthy Rust programs routinely propagate and handle internal `Err` values (cache misses, `WouldBlock`, fallback parsers); stopping on the first `Err` produces false positives and breaks `ferros test --report` on `-> Result` tests.
- **Option 3B — Dual mode (`stop` and `record`) with a bounded per-thread ring buffer**: Proposed.
  - Interactive / explicit `catch err` supports stopping on propagation (emitting stop reason `error_propagated`).
  - `catch err record` (used automatically by `ferros test --report`) records propagations in a bounded per-thread buffer and continues, linking consecutive `?` frames into propagation chains via [ADR 0004](0004-delta-identity.md)'s `FrameKey`. When the test later exits with a returned `Err` or panics, the last propagation chain(s) are already captured before frames disappear.
  - Site lists are never serialized on the wire (a large debug binary can have 1,000+ monomorphized `from_residual` instantiations).

### 4. Deadlock / hang capture without misleading lock guesses

- **Option 4A — Infer mutex owners across all lock implementations**: Rejected. `parking_lot`, Tokio locks, and futex-backed `std::sync::Mutex` do not record an owner thread ID; guessing owners risks false diagnosis.
- **Option 4B — Report blocked threads, their user frames, and `tasks --chains`**: Proposed. Accurate across sync and async hangs, directly reusing existing unwinding and Tokio task-chain discovery.

## Decision

Accepted. Owner decision 2026-12-29. Targets **`0.1.1`** (immediately after `0.1.0` closes #1514 and #1515). TUI and DAP are frozen and excluded from parity requirements for these features (TUI is retained for potential future repurposing to monitor/drive agent sessions; DAP is deferred).

1. **Controller deadline (`ferros-controller`)**: Add a deadline-bounded run helper on the controller that runs until a stop, process exit, or deadline expiry, interrupting automatically on expiry.
2. **Core `catch err` (`ferros-core`)**:
   - Fix residual enum discriminant rendering in `values/pretty/enums.rs` as the first prerequisite.
   - Add `session/error_returns.rs` (parallel to `session/panics.rs`) trapping `core::result::Result::from_residual` via `take_site` / `SiteOwner`, selecting the first user frame via debug info, with both `stop` and bounded per-thread `record` modes, a 256-hit per-run cap (`truncated: true` + notice when reached), and a site-count/arming safety check so large binaries stay fast without listing sites on the wire.
   - Document clearly that `catch err` captures `?` propagation (`FromResidual`), not bare `return Err(...)` or manual `match` returns.
3. **Protocol contract (`ferros-protocol`)**:
   - Add `StopReason::ErrorPropagated` (`"error_propagated"`) additively to contract v1.
   - Add `FailureReport` (`failure_report` payload) containing `outcome` (`passed`, `panicked`, `returned_err`, `timed_out`, `crashed`, `no_test_matched`), the unchanged `AgentStop` (when stopped), `error_chain` (last 8 chain frames, origin locals only), blocked threads, `task_chains`, bounded `output_tail` (4 KiB cap), `notices`, and `truncated`, enforced by a ~2,000-token golden budget test. Reserve optional `attempts` for future flaky-test repetition.
4. **CLI & MCP (`ferros`, `ferros-mcp`)**:
   - Add `ferros test --report` (default `--timeout 30s`, timeout exit code `124`, `5s` post-panic grace window for `#[should_panic]` tests, and automatic `--list` test-binary disambiguation when a filter matches a single binary).
   - Assemble the report beside `crates/ferros/src/repl/bundle.rs`, preserve `cargo test`'s exit code for pass/fail, keep passing output to one line, and handle `#[should_panic]` tests by judging final outcome from the test result rather than the first caught panic.
   - Add a single stateless `debug_test` tool to `ferros-mcp` that invokes `ferros test --report` and returns the structured record.
5. **Adoption gate**: Before expanding scope beyond these two features (e.g., `--repeat-until-fail`, function+text anchors, or `finish` return values), run a small unprompted agent eval comparing plain `cargo test` against `ferros test --report` / `debug_test` being available.

Full user stories, acceptance criteria (`C1`–`C13`), wire schemas, and testing matrix live in [`docs/design/failure-report-and-catch-err.md`](../design/failure-report-and-catch-err.md).
