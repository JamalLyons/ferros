# Failure Report (`ferros test --report`, MCP `debug_test`) and `catch err`

- **Status:** Accepted (paired with Accepted [ADR 0005](../adr/0005-failure-report-and-catch-err.md), owner decision 2026-12-29)
- **Tracking epic:** [#1527](https://github.com/JamalLyons/ferros/issues/1527)
- **Date:** 2026-12-29
- **Target milestone:** `0.1.1` (immediately after `0.1.0` closes #1514 and #1515)
- **Related:** [ADR 0001](../adr/0001-object-file-boundary.md), [ADR 0002](../adr/0002-host-controller-facade.md), [ADR 0004](../adr/0004-delta-identity.md), [Interface Layer Design](interface-layer.md), owner decisions #1283 and #1388

---

## Problem Statement

When a coding agent (or Rust developer) hits a failing, hanging, or `-> Result` Rust test today, Ferros still loses to `cargo test` + `dbg!` on activation energy:

1. **Too many turns to debug a test over MCP:** `ferros-mcp` has no test entry point (`launch` and `attach` only), forcing an agent to compile tests manually, locate the right test binary, launch it, set `catch panic`, continue, inspect frames/locals, and quit across multiple turns.
2. **Hung or deadlocked tests hang the debugger too:** Batch CLI and test invocations have no execution deadline, so a deadlock blocks until an external timeout kills the process—destroying all thread and Tokio task state.
3. **`-> Result` test failures lose all runtime state:** `catch panic` does not fire when a test returns `Err(...)` via `?`. By the time `libtest` prints `Error: InvalidDigit` and exits with code 101, every stack frame and local variable is gone.
4. **Multi-binary ambiguity interrupts automation:** When a crate or workspace has multiple test targets (unit tests plus integration tests), `ferros test <filter>` asks the caller to pass `--lib` or `--test <name>` instead of locating the binary containing `<filter>`.

---

## Solution

Make Ferros a **one-call diagnostic test runner** that can replace `cargo test <name>` whenever a test fails, returns `Err`, crashes, or hangs—without introducing a new probe DSL or stateful session overhead:

1. **`ferros test --report` (CLI) and `debug_test` (MCP):** Run a Cargo test under Ferros with a deadline.
   - If the test passes, emit a single compact passing record and exit `0`.
   - If the test panics, returns `Err`, crashes, times out, or matches no test, emit one token-bounded `failure_report` JSON record (carrying the unchanged `AgentStop`, `?` propagation chain, blocked thread frames, Tokio `task_chains`, output tail, notices, and truncation flags) and exit with `cargo test`'s exit code (or a dedicated timeout exit code).
2. **`catch err` (engine, CLI/RPC, and internal report recorder):** Trap `core::result::Result::from_residual` in `ferros-core` so `?` error propagations can either pause execution (`stop` mode, reason `error_propagated`) or record bounded per-thread propagation chains (`record` mode) while the test continues—preserving the exact origin frame, error value, and user call chain for `failure_report`, in full only without optimization.

---

## User Stories

1. As a coding agent using MCP, I want a single `debug_test` tool that takes a test name (and optional Cargo target/timeout) and returns one compact `failure_report`, so that I get panics, locals, frames, `Err` origins, and hang diagnostics in one tool call without managing a live debug session.
2. As a developer or agent debugging a `fn my_test() -> Result<..., ...>` failure, I want Ferros to capture the `?` propagation chain and error value before the test exits, so that `Error: InvalidDigit` tells me which function, line, and locals produced it without editing source code.
3. As a developer or agent debugging a deadlock or stuck async task, I want `ferros test --report --timeout 10s` to interrupt automatically at the deadline and report blocked threads and Tokio `tasks --chains`, so that hangs never block my loop or discard runtime state.
4. As a developer debugging a `#[should_panic]` test, I want Ferros to judge pass/fail from the test's final outcome rather than falsely failing on an expected panic, so that `ferros test --report` matches `cargo test` semantics.
5. As an interactive or scripted Ferros user, I want `catch err` to stop when `?` propagates a `Result::Err` (or record chains without stopping), so that I can inspect error-return sites the same way I use `catch panic`.
6. As a user running `ferros test --report my_test` in a package with multiple test binaries, I want Ferros to automatically select the one binary containing `my_test` when unambiguous, so that I do not have to guess `--lib` vs `--test <name>` first.

---

## Acceptance Criteria

All criteria below are **Accepted** under [ADR 0005](../adr/0005-failure-report-and-catch-err.md). Planned verification is linked by ID in [Testing Decisions](#testing-decisions).

### Prerequisite: Residual enum formatting

- **C1 (Residual enum rendering):** Given a stopped Rust program in `core::result::Result::from_residual` (or holding a `Result<Infallible, E>` residual value) compiled at `-O0`, `-O1`, or `-O2`, reading the residual argument formats the `Err(...)` variant payload readably rather than `<unavailable: enum has no readable discriminant>`.

### `catch err` (`?` propagation capture)

- **C2 (`catch err` stop mode):** Given `catch err` enabled in `stop` mode on a debuggee with debug info, when user code propagates a `Result::Err` via `?` (in sync or `async fn`), and the build still has the call of `from_residual` (every one does without optimization, see [ADR 0005](../adr/0005-failure-report-and-catch-err.md)), the session stops with `StopReason::ErrorPropagated` (`"error_propagated"`), selects the innermost user frame that invoked `?`, and includes the formatted residual error value when readable. The `Ok` path never triggers a stop.
- **C3 (`catch err` record mode and chain linking):** Given `catch err` enabled in `record` mode, `?` propagations do not stop execution; instead, each hit is stored in a bounded per-thread buffer and linked into propagation chains using [ADR 0004](../adr/0004-delta-identity.md)'s `FrameKey`. When the per-session hit cap is reached, recording stops cleanly without failing the run and sets `truncated: true` with a diagnostic notice.
- **C4 (No site-list explosion on the wire):** Enabling `catch err` on a binary with hundreds or thousands of monomorphized `from_residual` instantiations never enumerates individual trap addresses in protocol responses or events, and cleans up all private traps on disable, detach, or session end (preserving any shared user breakpoints via `SiteOwner`).
- **C5 (Documented scope boundary):** `catch err` documents and reports that it observes `?` propagation (`Result::from_residual`), not bare `return Err(...)` or manual `match` returns; when a test returns `Err` without using `?`, `failure_report` reports `outcome: "returned_err"` with an empty `error_chain` rather than misclassifying or failing. In an optimized build an empty or short `error_chain` can also mean that the compiler removed the call for a `?`. Each `?` in optimized code, also of an optimized library in an unoptimized program, is a chain of its own, because that code does not prove that two errors are one. Without optimization an error starts a new chain after a `match` or `if let` that returned it again. So the last chain can lack the earlier places, which are then in the chains before it.

### Controller deadline & hang capture

- **C6 (Controller deadline primitive):** Given a running target started through `ferros-controller` with a deadline `Duration`, if the target does not stop or exit before the deadline expires, the controller interrupts the target automatically and reports a timed-out stop outcome cleanly (leaving no orphaned process when the session ends).

### `ferros test --report` and `failure_report`

- **C7 (Passing test fast path):** Given `ferros test --report <filter>` where the matched test passes, stdout emits a single compact `failure_report` JSON line with `outcome: "passed"` (one line, minimal tokens) and exits with status `0`.
- **C8 (Failure outcome classification):** Given `ferros test --report <filter>`, the report classifies every terminal test outcome accurately into `passed`, `panicked`, `returned_err`, `timed_out`, `crashed`, or `no_test_matched`:
  - `panicked`: includes the unchanged `AgentStop` (reason `panic`, message, operands, locals, user frames, `bt_hidden`) and any recorded `error_chain` leading up to the panic.
  - `returned_err`: includes the last recorded `error_chain` (frames, source locations, error summaries, and locals captured at the origin/propagation site) plus the bounded libtest output tail.
  - `timed_out`: interrupts at the deadline and includes blocked threads with their user frames, `task_chains` (when a supported async runtime like Tokio is present), and bounded output tail; never guesses or fabricates mutex owners.
  - `crashed`: includes the unchanged `AgentStop` for `signal` or `fault` (including `fault_address`, `fault_cause`, `stack_overflow`, and innermost certain frame).
  - `no_test_matched`: detected when libtest runs `0 passed; 0 failed` and reported distinctly from `passed`.
- **C9 (`#[should_panic]` fidelity):** Given a `#[should_panic]` test that panics as expected and passes libtest, `ferros test --report` captures the panic internally without aborting the run, lets libtest finish, and reports `outcome: "passed"` with exit code `0`. If a `#[should_panic]` test fails (wrong panic message or did not panic), `ferros test --report` reports failure (`panicked` with the captured panic, or `returned_err`/failure with output tail) and non-zero exit code.
- **C10 (Exit code parity and token budget):** `ferros test --report` preserves `cargo test`'s exit code for pass and test failures (and uses a documented non-zero exit code on timeout), and every emitted `failure_report` obeys a strict size/token budget enforced by a golden test (truncating output tail, thread lists, and error chains deterministically with `truncated: true` rather than flooding context).
- **C11 (Multi-binary test disambiguation):** Given `ferros test --report <filter>` in a package with multiple test executables and no explicit `--lib`/`--test` flag, Ferros probes candidate test binaries (via `--list`) and automatically selects the unique binary containing `<filter>`. If zero or multiple binaries match `<filter>`, it returns a structured error listing the matching binaries and their selector flags. Built (#1533), for `ferros test <filter>` with or without `--report`; the rules are in [Command reference](../guide/cli.md#which-test-binary-has-the-test). In code, zero matches are `CargoError::NoTestMatched`. That is only for several test binaries: a single one is not asked, and a run of it that selects no test is seen in libtest's output.

### MCP integration (`ferros-mcp`)

- **C12 (Stateless MCP `debug_test` tool):** `ferros-mcp` exposes a `debug_test` tool accepting `test` (filter name), optional Cargo target/package selectors (`package`, `lib`, `test_target`, `bin`, `manifest_path`, `features`), optional `timeout_ms`, and optional `exact: bool`. Calling `debug_test` spawns `ferros test --report ...`, requires no prior `launch` or subsequent `quit`, leaves no lingering session or child fixture, and returns the structured `failure_report` JSON payload directly (preserving `isError` + `code` + `detail.remedy` on build/invocation errors).

### Adoption gate

- **C13 (Unprompted adoption evaluation gate):** Before expanding scope to follow-on ideas (semantic text anchors, `finish` return values, or additional probe modes), a small paid agent evaluation with a normal prompt (not instructing the agent to use Ferros) is run on hard bugs (silent `Err` propagation, async deadlock, panic/crash) comparing plain `cargo test` against `ferros test --report` / `debug_test` available, with owner approval beforehand.

---

## Wire Contract

All wire additions are **strictly additive** to Ferros JSON contract v1 (`skip_serializing_if`, `#[non_exhaustive]`, open enum `Unrecognized(String)` fallback).

### 1. New `StopReason` variant

Add `StopReason::ErrorPropagated` (`"error_propagated"`) to `ferros-protocol` alongside `Panic` and `Breakpoint`, with the optional field `error` (value, type, or why it could not be read) on `Stop`. `AgentStop` has no new field: its `detail`, which has the message of a panic, has the text of the error (built, #1532).

### 2. `failure_report` payload (`ferros-protocol`)

Emitted as one JSON line by `ferros test --report` and returned directly by MCP `debug_test`:

```json
{
  "version": 1,
  "kind": "failure_report",
  "test": "storage::tests::commit_rejects_overflow",
  "outcome": "returned_err",
  "exit_code": 101,
  "duration_ms": 412,
  "error_chain": [
    {
      "error": "Io(Error { kind: WriteZero, message: \"buffer full\" })",
      "type": "std::io::error::Error",
      "frames": [
        { "function": "my_crate::storage::write_page", "at": "src/storage.rs:94" },
        { "function": "my_crate::storage::Storage::commit", "at": "src/storage.rs:184" }
      ],
      "locals": [
        { "name": "pending_bytes", "value": "8192", "type": "usize" },
        { "name": "limit", "value": "4096", "type": "usize" }
      ]
    }
  ],
  "output_tail": "Error: Custom { kind: WriteZero, error: \"buffer full\" }\n"
}
```

Field rules (built, #1532; the full table and the order of truncation are in [Interface Layer Design](interface-layer.md#failure-report-1532)):
- `exit_code`, `duration_ms`: always there, `null` when not known. After a signal or a timeout the test program has no exit code, so `exit_code` is `null`; the `124` of a timeout is the exit status of `ferros`.
- `outcome`: open string enum — `"passed" | "panicked" | "returned_err" | "timed_out" | "crashed" | "no_test_matched"`.
- `stop`: the existing `AgentStop` struct **unchanged** (omitted when there is none).
- `error_chain`: omitted when empty; ordered outwards from the first `?` that is proven to have passed on the same error, in the last chain observed on the failing thread. In optimized code that is mostly not the origin (C5). An entry is one value of the error with the frames it went through; a conversion starts a new entry. At most 8 frames in all: the origin and the outermost ones, and `omitted_before` on the frame after a gap. Locals are on the origin entry only, and left out when the engine no longer has the origin frame.
- `threads`: present on `timed_out` (and optionally `crashed` when multi-threaded); each entry carries thread id, name (when known), and capped user frames (`null` when the stack could not be read) with `bt_hidden`. Never includes fabricated mutex-owner fields.
- `task_chains`: present on `timed_out` when a supported async runtime (e.g., Tokio) is detected; reuses the existing `async_task_chains` group shape.
- `output_tail`: bounded UTF-8 tail of captured test stdout/stderr (omitted on `passed` unless requested).
- `notices`: standard protocol `Notice` array (e.g., `no_variable_info`, `source_stale`, `unverified_compiler`), with three new codes: `error_capture_capped` (the recording ended early), `error_sites_untrapped` (places without a trap, too many or one that could not be set) and `error_chain_uncertain` (an optimized build with a short or empty chain).
- `omitted`: how much each list lost; absent when nothing did.
- `truncated`: `true` whenever any cap (output bytes, error hit cap, thread/frame cap) dropped data; absent otherwise.
- **Reserved extension fields (not implemented in initial pass, accounted for in schema versioning):** optional `attempts` count for future `--repeat-until-fail <n>` flaky-test support.

On `"outcome": "passed"`, optional empty fields (`stop`, `error_chain`, `threads`, `task_chains`, `output_tail`, `notices`) are omitted so a passing report stays one compact line:

```json
{"version":1,"kind":"failure_report","test":"storage::tests::ok_case","outcome":"passed","exit_code":0,"duration_ms":38}
```

---

## Implementation Decisions

### 1. `ferros-core` (platform-neutral, format-neutral, `unsafe`-free per ADR 0001)

- **Residual enum fix:** Update enum discriminant decoding in the pretty-printer / enum value layer (`values/pretty/enums.rs`) so zero-sized / uninhabited-variant residuals like `Result<Infallible, E>` (where the enum has a single inhabited variant and no stored discriminant tag) decode to that variant and render its payload rather than failing with `<unavailable: enum has no readable discriminant>`.
- **Error-return hooks (`session/error_returns.rs`):** Model directly on `session/panics.rs`:
  - Discover `core::result::Result::from_residual` entry sites through the session's loaded debug info / symbol tables (standard-library knowledge, not OS or object-file knowledge).
  - Arm and disarm software traps using `Session::take_site` and `SiteOwner` so user breakpoints on the same address are preserved.
  - Support two modes:
    - `Stop`: halt the target, emit `StopEvent::ErrorPropagated` with decoded residual summary and first user frame.
    - `Record`: read the residual argument, unwind to the innermost user frame, capture its `FrameKey` (ADR 0004) and origin locals, append/link into a bounded per-thread ring buffer, and resume automatically without surfacing a stop to the caller.
  - Enforce a hard hit cap per run (e.g., 256 recorded propagations; configurable via options) and surface a `capped` flag so hot error-handling loops cannot stall execution indefinitely.
  - Remember to keep `ferros-core` stateless across launches: clear traps, image scan caches, and recorded error buffers on process exit/launch/attach.

### 2. `ferros-controller`

- **Deadline-bounded execution** (built, #1530): `Controller::run_until_stop_or_deadline(mode, timeout)` returns a `RunOutcome`: `Stopped`, `Exited`, `TimedOut` (the deadline's own interrupt stopped the program) or `TimedOutRunning` (it could not be stopped). `Requester::resume_with_deadline(mode, timeout)` is the same without waiting: the run's other events (output, logpoints) can then be read, and a timeout is the event `ControllerEvent::TimedOut`. An interrupt a caller asked for stays `Stopped`. Details: [Interface Layer Design](interface-layer.md), "Deadlines".
- **Error-chain retrieval** (built, #1531): `Requester::set_error_catch` sets the mode in any state, `error_chains(start, count)` copies a page of the recorded chains and `error_catch_status` has the limits that were reached, after any stop, timeout or exit. `StopDetails::error` is the error of a stop. `is_own_code_optimized` says whether the program's own crates were optimized (`None`: cannot be told), for the notice that a `?` may be missing; ask it while the program is stopped, such as at its entry. Details: [Interface Layer Design](interface-layer.md), "Errors passed up with `?`".

### 3. `ferros-protocol`

Built, #1532.

- Add `StopReason::ErrorPropagated` (`"error_propagated"`) to `StopReason` (and `StopReason::ALL`).
- Add `FailureReport`, `TestOutcome`, `ErrorPropagation`, and `BlockedThread` types in a dedicated protocol module, reusing `AgentStop`, `AgentFrame`, `AgentValue`, `AsyncTaskChains`, and `Notice` unchanged.
- Keep `ferros-protocol` dependencies restricted to `ferros-core`, `ferros-controller`, `serde`, and `serde_json`.

### 4. `ferros` (CLI & Cargo runner)

- **Multi-binary test selection:** Extend Cargo test target picking (`cargo.rs`) so when multiple test binaries are built and a test filter is given without an explicit target selector (`--lib`, `--test`, `--bin`, `--example`), Ferros runs `<binary> --list --format terse <filter>` across candidate test binaries (with no debugger attached) and automatically picks the unique binary with >= 1 matching test. Ambiguous matches (2+ binaries) or zero matches produce an actionable error naming the candidates and flags.
- **Report assembly:** Build report assembly beside `repl/bundle.rs` so it shares operand/local/frame bundling, source-path relativization, and agent-view formatting.
- **Single-test execution lifecycle under `--report`:**
  1. Launch the selected test binary with `--nocapture` (or captured stdio via `StdioCapture`) and `--test-threads=1` by default so thread/panic/error attribution is unambiguous (unless the user explicitly passes `--test-threads`).
  2. Arm `catch panic` (in capture-and-continue mode when needed to support `#[should_panic]`, or inspecting libtest's final outcome before classifying) and `catch err record`.
  3. Run with the controller deadline (`--timeout`, default e.g. `30s`).
  4. On stop:
     - If `Panic`: capture the full `AgentStop` + recorded `error_chain`, then let libtest complete (with a short grace deadline) so `#[should_panic]` tests that pass libtest still classify as `passed`, while failing tests retain the captured panic snapshot.
     - If `Fault` / fatal `Signal`: capture `AgentStop`, terminate cleanly, and classify as `crashed`.
     - If `TimedOut`: interrupt, collect all threads' user frames and `tasks --chains`, kill the child cleanly, and classify as `timed_out`.
     - If `Exited`: inspect exit code and captured libtest summary (`0 passed; 0 failed` -> `no_test_matched`; exit `0` -> `passed`; non-zero with captured panic -> `panicked`; non-zero without panic -> `returned_err` with recorded `error_chain`).
- **REPL / RPC exposure for `catch err`** (built, #1534): `catch err [on|off|record]` in the REPL, `--json` and `ferros rpc`, and `catch err chains [n]`, which reads the recording in the shape of the report's `error_chain`. There is no config key beside `catch_panic`: `on` also stops at errors that are handled later, and the key would change the terminal UI and DAP, which are frozen.

### 5. `ferros-mcp`

- Add one stateless `debug_test` tool in `ferros-mcp/src/tools.rs` that invokes `<ferros> test --report ...` directly as a short-lived subprocess (no `ferros rpc` child session, no new crate dependencies, inherits the existing signed `ferros` binary resolution and macOS entitlements).
- Ensure process-group cleanup if the MCP client cancels or closes stdio mid-run so no fixture/test process leaks.

### 6. `ferros-sdk` (seam only in this milestone)

- Because controller deadlines and `catch err` live in `ferros-controller` and `FailureReport` lives in `ferros-protocol`, `ferros-sdk` inherits the primitives automatically via `pub use ferros_controller::*`. A dedicated one-call `ferros_sdk::run_report(...)` convenience facade can layer cleanly on top in a follow-up without changing core traits.

---

## Testing Decisions

Every engine and front-end behavior lands with automated tests matching repository conventions (`crates/ferros-tests` real-process integration tests + portable unit tests):

1. **Portable unit tests (`ferros-core`, `ferros-controller`, `ferros-protocol`):**
   - `enums.rs` unit tests for uninhabited-variant / tagless `Result<Infallible, E>` residual formatting (**covers C1**).
   - `session/error_returns.rs` unit tests on `MockBackend`: `stop` vs. `record` mode, `FrameKey` chain linking, hit-cap truncation, `SiteOwner` preservation with overlapping user breakpoints, and cleanup on disable/detach (**covers C2, C3, C4**).
   - `ferros-controller` unit tests on `MockBackend` for deadline expiration + automatic interrupt without race leaks (**covers C6**).
   - `ferros-protocol` serialization/deserialization round-trip tests for `StopReason::ErrorPropagated` and `FailureReport`, plus a **golden token-budget test** (`crates/ferros-tests/tests/portable/failure_report.rs`, where the tokenizer is) verifying worst-case reports stay under the configured cap (**covers C8, C10**).
2. **Real-process integration fixture (`crates/ferros-tests`):**
   - Add one multi-case fixture binary (built as a Cargo test target) covering:
     1. passing test (**C7**)
     2. panicking test (`assert_eq!` / `panic!`) (**C8**)
     3. `-> Result` test failing via multi-frame `?` propagation (**C1, C2, C3, C5, C8**)
     4. `-> Result` test failing via bare `return Err(...)` without `?` (**C5**)
     5. deadlocked sync test (blocking mutex/condvar) (**C6, C8**)
     6. stuck Tokio async test (**C6, C8**)
     7. crashing test (null deref / abort) (**C8**)
     8. passing and failing `#[should_panic]` tests (**C9**)
     9. unmatched test filter (`no_test_matched`) (**C8**)
   - Add a multi-test-target Cargo workspace fixture exercising automatic `--list` binary disambiguation and ambiguous-match errors (**C11**).
   - Add `ferros-mcp` integration test invoking `debug_test` end-to-end and asserting zero leaked processes via `ferros-dev reap --watch` (**C12**).
3. **What automated tests cannot establish (and how it is checked):**
   - Automated tests prove functional correctness and token bounds, not whether real coding agents voluntarily choose Ferros over `cargo test` + `dbg!`. That is verified by **C13**: a small, owner-approved unprompted agent evaluation run after implementation.

---

## Finalized Parameters (2026-12-29)

1. **Release placement:** `0.1.0` stays scoped to #1388 / #1514 / #1515; this spec lands in **`0.1.1`**.
2. **Front-end scope:** Targets Engine, JSON v1 Protocol, CLI (`--report` / `--json`), RPC, and `ferros-mcp` only. TUI and DAP are frozen and excluded from parity requirements.
3. **Default timeout and exit code:** `--timeout` defaults to `30s`; timeout exits with code `124` (matching GNU `timeout`).
4. **Budget caps:** 256 recorded `?` hits per run, last 8 chain frames (origin locals only), 4 KiB `output_tail`, and a ~2,000-token ceiling enforced by the golden test. The ceiling comes first: the crate counts with an upper bound, so about 2.5 KiB of plain output fit when there is little else.
5. **`#[should_panic]` grace timeout:** `5s` grace window after a caught panic in `--report` mode so a panic-during-drop deadlock still resolves as `timed_out` with the panic attached.
6. **`--repeat-until-fail <n>`:** Schema reserves optional `attempts`; CLI/MCP implementation waits until after the `C13` unprompted adoption eval.
7. **`catch err` large-binary guard:** Benchmark `from_residual` site arming on a workspace-sized binary during implementation of `session/error_returns.rs`; enforce a site-count safety guard and never list sites on the wire.

---

## Out of Scope

- **General return-value breakpoints (`break return <fn> if result is Err`):** Deferred due to Rust's unstable ABI across optimization levels; if revisited later, start with `finish` return values restricted to layouts verified by `just generated-check`.
- **Custom probe-spec DSL and differential debugging (`ferros diff`):** Explicitly dropped per owner decision #1283 and noise/ill-posedness findings.
- **AST-based semantic anchors (`syn`) and revision-pinned edit-surviving breakpoints:** Deferred; function-name breakpoints already survive edits, and `syn` cannot see macro-expanded code.
- **Mutex owner inference:** Explicitly omitted; `parking_lot`, Tokio, and futex-based std mutexes do not expose an owner thread ID.
- **Non-`?` error returns (`return Err(...)`, manual `match` returns):** Not trapped by `catch err`; documented explicitly.
- **Expression operators and Linux backend:** Tracked as separate headline initiatives per #1388 and `docs/reviews/2026-12-v0.1-research/reports/B-expressions.md`.
- **External semantic providers (`subrosa`/`rsc`, `rust-analyzer`, `ferros-mir`):** No provider trait is introduced until a second concrete provider exists.
