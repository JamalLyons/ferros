---
title: Roadmap
description: Phases shipped and ahead, what automated tests verify today, and the subsystem checklist.
---

This page shows where Ferros is today and what comes next. An item is ticked only once an automated test exercises it, so the checklist is a conservative picture of what works.

## Next

The next headline, after [v0.1](/docs/contract/):

- **Linux**, on x86-64 and arm64.
- **Expression operators** in `print`.

Planned later, not built: Windows, function calls in expressions, MIR debugging, and showing borrows.

## Phases

Work is planned in phases. Each phase is a GitHub epic, and [#41](https://github.com/JamalLyons/ferros/issues/41) tracks them all.

| Phase | What it delivered | Status |
| --- | --- | --- |
| 1 ([#26](https://github.com/JamalLyons/ferros/issues/26)) | The core debugger: launching and attaching, the Mach exception loop, software breakpoints, single-stepping, stack unwinding, symbols, and the command-line prompt | Done, 2026-11-24 |
| 1.5 ([#210](https://github.com/JamalLyons/ferros/issues/210)) | Reliability: 46 fixes so that breakpoints, stepping, backtraces and symbols give correct results on real programs before building on them | Done, 2026-11-26 |
| 2 ([#380](https://github.com/JamalLyons/ferros/issues/380)) | Inspecting values: `frame`, `up`, `down`, `locals`, `print <path>`, `globals`, the DWARF type layer, and pretty-printers for standard library types | Done |
| 3 ([#362](https://github.com/JamalLyons/ferros/issues/362)) | Front ends: the shared session `Controller`, JSON output (`--json`), JSON-RPC (`ferros rpc`), the Debug Adapter Protocol server (`ferros dap`), and conditional and panic breakpoints. Smoke-tested in Zed, VS Code and nvim-dap | Done |
| 3.6 ([#758](https://github.com/JamalLyons/ferros/issues/758)) | A second real-use walkthrough on real projects, to find and fix rough edges before the TUI | Done |
| TUI ([#803](https://github.com/JamalLyons/ferros/issues/803)) | The [terminal UI](/docs/tui/) (`--tui`): seven panes, single-key run control, mouse, search, size classes, `NO_COLOR` and ASCII | Done |
| TUI 2 ([#845](https://github.com/JamalLyons/ferros/issues/845)) | Watch expressions, registers, memory, statics and images views, stop history, thread names, the config file, open-file and go-to-function, and the TUI as the default UI on a terminal | Done |
| TUI 3 ([#864](https://github.com/JamalLyons/ferros/issues/864)) | Disassembly, interactive program stdin, `ferros tui` with a launcher and process picker, hardware watchpoints, and stepping through std into user closures | Done |
| Perf ([#982](https://github.com/JamalLyons/ferros/issues/982)) | Runtime performance: faster DWARF function and line indexing, image loading, line stepping and value rendering, with no change in behavior | Done |
| 0.1 beta | `ferros report` diagnostics ([#928](https://github.com/JamalLyons/ferros/issues/928)), `launch --resign` for hardened and system programs ([#1024](https://github.com/JamalLyons/ferros/issues/1024)), the Homebrew tap; `0.1.0-beta.1` released | Done, 2026-12-16 |
| 4 ([#1074](https://github.com/JamalLyons/ferros/issues/1074)) | [Async debugging](/docs/async/): future state machines, Tokio 1.23+ task discovery, await-aware backtraces and stepping, async tasks in the REPL, JSON/RPC, DAP and TUI | Done, 2026-12-20 |
| 0.1 ([#1388](https://github.com/JamalLyons/ferros/issues/1388)) | The first release that is not a beta: [What v0.1 promises](/docs/contract/) and its tests, child processes and `exec`, crash reports, missed breakpoints, starting programs as Cargo does, and notes that say why something is missing; `0.1.0` released | Done |

The first end-to-end test on real projects ([#40](https://github.com/JamalLyons/ferros/issues/40)) is done. The design behind Phase 3 is in [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md).

## Verified by automated tests today

Every area below is covered by tests in `crates/ferros-tests`, most of which debug real processes, plus unit and REPL tests in `crates/ferros` and `crates/ferros-lints`. Paths are relative to `crates/ferros-tests` unless they start with `crates/` or `scripts/`.

| Area | Covered by |
| --- | --- |
| Process control: launch suspended, attach by pid, resume, detach, timed wait, exit detection, signal pass-through, interrupt, kill | `tests/native/lifecycle/`, `tests/native/smoke.rs` |
| Mach exception loop: simultaneous stops, port lifecycle, restoring ports on detach | `tests/exceptions.rs` |
| Software breakpoints: hit counts, enable and disable, trap hiding, step-over on resume, cleanup on detach, conditions, logpoints, panic catchpoints | `tests/native/breakpoints.rs`, `tests/native/source_breakpoints.rs` |
| Hardware watchpoints | `tests/native/watchpoints.rs` |
| Hardware single-step and per-thread stepping | `tests/native/single_step/` |
| Source step over, into, and out | `tests/native/stepping.rs` |
| Unwinding: compact unwind, DWARF CFI, prologue and epilogue analysis, signal frames, inlined frames | `tests/native/backtrace.rs`, `tests/portable/unwind_eh_frame.rs` |
| Symbols, DWARF, dSYM loading, loader-reported images, universal slices | `tests/native/symbols.rs`, `tests/native/debuginfo.rs`, `tests/native/universal_images.rs`, `tests/images.rs` |
| REPL and machine front ends: interactive, piped, batch, `--json`, `ferros rpc`, `ferros dap` | `tests/native/cli.rs`, `tests/native/cli_json.rs`, `tests/native/cli_rpc.rs`, `tests/native/dap*.rs`, `tests/native/repl_pty.rs`, `crates/ferros/src/repl/tests.rs` |
| Terminal UI: panes, run keys, breakpoints from the gutter, mouse, terminal restore, workflows over a pty | `tests/native/tui/`, `crates/ferros/src/tui/` (unit and snapshot tests) |
| Frames, locals, `print` paths, statics, types, pretty-printers, the release window | `tests/native/frames.rs`, `tests/native/values*.rs`, `tests/native/types.rs` |
| Async: future state machines, Tokio 1.23+ task discovery, `tokio_unstable` spawn locations, await-aware stepping, REPL/JSON/RPC, DAP parked-task threads, TUI Async Tasks view | `tests/native/async_futures.rs`, `tests/native/async_tokio.rs`, `tests/native/async_tokio_unstable.rs`, `tests/native/async_stepping.rs`, `tests/native/cli.rs`, `tests/native/cli_rpc.rs`, `tests/native/dap_async.rs`, `tests/native/tui/async_tasks.rs` |
| Re-signed copies of hardened programs (`launch --resign`), `ferros report` | `tests/native/resign.rs`, `crates/ferros/src/report.rs` (unit tests) |
| Platform boundary and core layering | `scripts/check-boundary.sh`, `crates/ferros-lints/tests/platform_boundary.rs`, `crates/ferros-lints/tests/core_layers.rs` |

## Subsystem checklist

Concrete work toward feature parity with production debuggers such as LLDB, GDB, Delve, and rr, with a focus on complete Rust language support.

### `ferros-core` (debugger engine)

- [x] **Stop handling loop:** Event pump that listens for Mach exceptions and surfaces asynchronous stop reasons (`StopEvent` for signals, exits, breakpoints) to `Session::wait` without polling (`tests/exceptions.rs`, `tests/native/lifecycle/`).
- [ ] **Register writes + context switching:** Per-thread general-purpose `write_registers` / `write_registers_for` is implemented and exercised (`tests/exceptions.rs`, `tests/portable/backend_mock/`). Vector and floating-point registers are read and written by the arm64 macOS backend, and variables kept in them are shown ([#1407](https://github.com/JamalLyons/ferros/issues/1407)), but `registers` does not show them. The x86-64 register code is carried and unverified.
- [x] **Software breakpoints:** Software breakpoints (`BRK`), hit counting, enable/disable/toggle, trap hiding in memory reads, cleanup on drop/detach, serial step-over on resume (`tests/native/breakpoints.rs`), source breakpoints by `file:line` and function name (`tests/native/source_breakpoints.rs`), plus hit-count/value conditions, logpoints, and Rust panic catchpoints.
- [x] **Single-step execution:** Runs one instruction at a time in hardware (`MDSCR_EL1.SS`), per thread, and steps over a breakpoint automatically on resume (`tests/native/single_step/`, `tests/native/breakpoints.rs`). On top of that, `next`, `step`, and `finish` move by source line (`tests/native/stepping.rs`).
- [x] **Hardware breakpoints:** CPU debug-register execution breakpoints (`DBGBVR`/`DBGBCR` on ARM64), `break --hw` ([#1088](https://github.com/JamalLyons/ferros/issues/1088)), sharing the debug-register machinery of hardware watchpoints. x86-64 (`DR0`-`DR7`) waits for an Intel backend.
- [x] **Watchpoints:** Hardware data watchpoints (`watch <path> [read|write|access]`) on arm64 macOS, up to 4 at once ([#873](https://github.com/JamalLyons/ferros/issues/873); `tests/native/watchpoints.rs`). The TUI sets write watchpoints with `W` ([#874](https://github.com/JamalLyons/ferros/issues/874)).
- [x] **Stack unwinding & frame info:** Compact unwind, DWARF CFI (`__eh_frame`, `.eh_frame_hdr`, `.debug_frame`), prologue/epilogue analysis, signal and alternate-stack frames, inlined frames, and `FrameId`s (`tests/native/backtrace.rs`, `tests/portable/unwind_eh_frame.rs`).
- [x] **Symbol + DWARF ingestion:** Caching symbol layer (Mach-O and dSYM loading, demangling, line tables, function lookup, loaded-image identity), lazy `TypeTable`, and Rust pretty-printers for enums, trait objects, strings, collections, maps, smart pointers, cells, and async state machines (`tests/native/symbols.rs`, `debuginfo.rs`, `types.rs`, `values_*.rs`, `async_futures.rs`).
- [x] **Memory APIs:** Reads, writes, region lists, trap hiding, and page caching are tested.
- [x] **Async-aware runtime:** Finds the tasks of programs on stable Tokio 1.23 or newer, on multi-thread and current-thread runtimes and in a `LocalSet`, with spawn locations under `--cfg tokio_unstable`. Reads coroutine state machines and logical async call chains, and makes `next`, `step`, and `finish` await-aware. See [Async debugging](/docs/async/); the tests are in the async row of [the table above](#verified-by-automated-tests-today).
- [ ] **More async executors:** Task discovery for executors other than Tokio, such as `smol` or custom ones.
- [ ] **Remote/recording support:** `RecordingBackend` (`FERROS_RECORD_TRACE`) and `ReplayBackend` record and replay backend traces as JSONL on any OS. Full remote transport (TCP/Unix socket) for `ferros-protocol` and rr-style deterministic record/replay remain future work.
- [ ] **Cross-platform parity:** A Linux backend for x86-64 and arm64 (`LinuxBackend`, with ptrace, `/proc` and ELF), which comes next, and later a Windows one (`WindowsBackend`, with DbgHelp/DbgEng and PE/COFF). Each has to implement three traits: `Backend`, `ObjectFormat`, and `TargetRuntime`.
- [ ] **Testing & safety:** Real-process integration tests on macOS arm64, scripted `MockBackend` tests on any OS (`tests/portable/backend_mock/`), and `cargo-fuzz` targets in `fuzz/` with corpus replay in `just test`. Linux and Windows integration suites remain planned.

### `ferros` (CLI experience)

- [x] **Persistent session manager:** `ferros launch` and `attach` keep a session open in the terminal UI, or in a line-oriented REPL with `--no-tui`. In the REPL you can type commands, pipe them in, or pass them as a batch (`--batch`/`--command`). Other programs can drive a session with `--json`, `ferros rpc`, or `ferros dap`.
- [ ] **LLDB/GDB-compatible commands:** These are verified:

  | Area | Commands |
  | --- | --- |
  | Breakpoints and watchpoints | `break`, `condition`, `catch`, `watch` |
  | Signals | `handle` |
  | Process control | `run`, `continue`, `detach` |
  | Stepping | `step`, `next`, `finish`, `stepi`, `step-filter` |
  | Stack | `backtrace` (`bt --async`), `frame`, `up`, `down` |
  | Values | `locals`, `print`, `globals` |
  | Threads and tasks | `threads`, `thread`, `tasks`, `task` |
  | Machine state | `registers`, `memory`, `images`, `disassemble` |

- [ ] **Expression evaluation:** `print <path>` reads locals and statics and follows fields, `.0`, enum variant fields, indexes, map keys, and `*`. Not done: `expr`, function calls, operators, and MIR evaluation.
- [ ] **Configuration & scripting:** One [config file](/docs/configuration/) (`ferros config path|init|check`) holds defaults for each feature. Not done: user-defined aliases, macro commands, and scripting hooks.
- [x] **Cargo integration:** `ferros run` and `ferros test` build with Cargo and launch the program as `cargo run` and `cargo test` do: same directory, environment and library path (`tests/native/cargo_targets.rs`).
- [ ] **Remote targets:** `ferros connect <uri>` over `ferros-protocol`, similar to `lldb-server`/`gdbserver`.
- [ ] **Session transcripts:** Interactive history is saved (`~/.ferros_history` or `$FERROS_HISTORY`); a shareable transcript of command outcomes is not implemented.

### Terminal UI

The full-screen interface, opened with `ferros launch --tui`, `attach --tui` or `ferros tui` ([guide](/docs/tui/)). The code is in `crates/ferros/src/tui/`, and the tests that debug real processes are in `tests/native/tui/`.

- [ ] **Command palette / mini-console:** `:` runs every REPL command with history and completion, and its text goes to the Console pane (`tests/native/tui/console.rs`). No fuzzy palette.
- [x] **Source + breakpoint view:** Source pane with breakpoint marks, `b`/`F9` and gutter clicks, Rust token coloring, and `o` to find a file or function by fuzzy search before running (`tests/native/tui/source.rs`, `gutter.rs`, `breakpoints.rs`, `open_file.rs`).
- [x] **Call stack + frame locals:** Stack with folded runtime frames; Variables as a lazy tree kept open by path across stops (`tests/native/tui/stack.rs`, `variables.rs`).
- [x] **Thread/task explorer:** Threads pane displays thread names and per-thread stop marks (`tests/native/tui/threads.rs`, `threads_names.rs`); `a` switches to the Async Tasks view to list live Tokio tasks and inspect a task's await chain, source line, and locals (`tests/native/tui/async_tasks.rs`).
- [x] **Rust value pretty-printing:** The engine's pretty-printers, with shortened standard-library type names in the tree.
- [ ] **Breakpoint/watchpoint editors:** Breakpoints pane enables, disables, deletes and jumps to source, and lists and deletes hardware watchpoints set with `W` on a Variables row (`tests/native/tui/watchpoints.rs`). Conditions and log messages are edited with `:break` and `:condition`.
- [x] **Timeline/log panel:** Output pane with ANSI program colors, stdout, stderr, interactive program stdin (`tests/native/tui/stdin.rs`), logpoints, and dropped markers (`tests/native/tui/output.rs`). Stop history overlay on `H` ([#852](https://github.com/JamalLyons/ferros/issues/852)).
- [x] **Responsive layouts:** Wide, medium, compact and narrow classes, tab groups, zoom and `:layout` (`crates/ferros/src/tui/layout/tests.rs` snapshots at five sizes).

### Cross-cutting initiatives

- [x] **Unified protocol:** `ferros-protocol` defines JSON contract v1 (`--json`, `ferros rpc`) and hand-written DAP types (`ferros dap`) over the shared `Controller` (see [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md)); the TUI drives the same `Controller` and REPL command layer; remote TCP/socket transport remains future work.
- [x] **Documentation & tutorials:** A [walkthrough](/docs/walkthrough/), [async debugging guide](/docs/async/), [Terminal UI guide](/docs/tui/), and [editor configurations](/docs/editors/) exist, and all three editor setups (Zed, VS Code, nvim-dap) are smoke-tested.
- [ ] **CI & QA:** Linux CI builds the workspace and tests `ferros-core`. macOS CI runs format, clippy, unit tests, and the arm64 integration suite (`.github/workflows/rust.yml`). Attach/launch is not run on Linux or Windows, and there are no nightly stress tests.
- [ ] **Telemetry & crash reporting:** Opt-in crash dumps/hangs reporting.
