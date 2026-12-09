---
title: Roadmap
description: Phases shipped and ahead, what automated tests verify today, and the subsystem checklist.
---

Items on this roadmap are ticked only once an automated test exercises them.

## Phases

Sequencing is recorded in [#41](https://github.com/JamalLyons/ferros/issues/41).

| Phase | Scope | Status |
| --- | --- | --- |
| 1 ([#26](https://github.com/JamalLyons/ferros/issues/26)) | Process control, exceptions, breakpoints, stepping, unwinding, symbols, CLI | Done, closed 2026-11-24 |
| 1.5 ([#210](https://github.com/JamalLyons/ferros/issues/210)) | 46 sub-issues, all closed | Done, closed 2026-11-26 |
| 2 ([#380](https://github.com/JamalLyons/ferros/issues/380)) | Inspecting values: `frame`, `locals`, `print <path>`, `globals`, the type layer, pretty-printers | Shipped |
| 3 ([#362](https://github.com/JamalLyons/ferros/issues/362)) | Session `Controller`, JSON contract v1 (`--json`, `ferros rpc`), Debug Adapter Protocol (`ferros dap`), conditional/panic breakpoints | Implemented; editor smoke-testing for VS Code & `nvim-dap` tracked in [#579](https://github.com/JamalLyons/ferros/issues/579) |
| 4 | Async debugging | Planned; depends on Phase 2 |

The owner walkthrough ([#40](https://github.com/JamalLyons/ferros/issues/40)) is unblocked and runs independently of Phase 2. Phase 3's design is in [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md).

## Verified by automated tests today

Every area below is covered by `crates/ferros-tests` (plus unit/REPL tests in `crates/ferros` and `crates/ferros-lints`):

| Area | Covered by |
| --- | --- |
| Process control: launch suspended, attach by pid, resume, detach, timed wait, exit detection, signal pass-through, interrupt, kill | `tests/native/lifecycle/`, `tests/native/smoke.rs` |
| Mach exception loop: simultaneous stops, port lifecycle, restoring ports on detach | `tests/exceptions.rs` |
| Software breakpoints: hit counts, enable and disable, trap hiding, step-over on resume, cleanup on detach, conditions, logpoints, panic catchpoints | `tests/native/breakpoints.rs`, `tests/native/source_breakpoints.rs` |
| Hardware single-step and per-thread stepping | `tests/native/single_step/` |
| Source step over, into, and out | `tests/native/stepping.rs` |
| Unwinding: compact unwind, DWARF CFI, prologue and epilogue analysis, signal frames, inlined frames | `tests/native/backtrace.rs`, `tests/unwind_eh_frame.rs` |
| Symbols, DWARF, dSYM loading, loader-reported images, universal slices | `tests/native/symbols.rs`, `tests/native/debuginfo.rs`, `tests/native/universal_images.rs`, `tests/images.rs` |
| REPL and machine front ends: interactive, piped, batch, `--json`, `ferros rpc`, `ferros dap` | `tests/native/cli.rs`, `tests/native/cli_json.rs`, `tests/native/cli_rpc.rs`, `tests/native/dap*.rs`, `tests/native/repl_pty.rs`, `crates/ferros/src/repl/tests.rs` |
| Frames, locals, `print` paths, statics, types, pretty-printers, the release window | `tests/native/frames.rs`, `tests/native/values*.rs`, `tests/native/types.rs` |
| Platform boundary and core layering | `scripts/check-boundary.sh`, `crates/ferros-lints/tests/platform_boundary.rs`, `crates/ferros-lints/tests/core_layers.rs` |

## Subsystem checklist

Concrete work toward feature parity with production debuggers such as LLDB, GDB, Delve, and rr, with a focus on complete Rust language support.

### `ferros-core` (debugger engine)

- [x] **Stop handling loop:** Event pump that listens for Mach exceptions and surfaces asynchronous stop reasons (`StopEvent` for signals, exits, breakpoints) to `Session::wait` without polling (`tests/exceptions.rs`, `tests/native/lifecycle/`).
- [ ] **Register writes + context switching:** Per-thread general-purpose `write_registers` / `write_registers_for` is implemented and exercised (`tests/exceptions.rs`, `tests/backend_mock/`). Vector and floating-point registers are read and written by the arm64 macOS backend but have no test and are not shown by `registers`. The x86-64 register code is carried and unverified.
- [x] **Software breakpoints:** Software breakpoints (`BRK`), hit counting, enable/disable/toggle, trap hiding in memory reads, cleanup on drop/detach, serial step-over on resume (`tests/native/breakpoints.rs`), source breakpoints by `file:line` and function name (`tests/native/source_breakpoints.rs`), plus hit-count/value conditions, logpoints, and Rust panic catchpoints.
- [x] **Single-step execution:** Hardware single-step (`MDSCR_EL1.SS`) and per-thread stepping, automatic step-over on resume (`tests/native/single_step/`, `tests/native/breakpoints.rs`), and source-level `next`, `step`, and `finish` (`tests/native/stepping.rs`).
- [ ] **Hardware breakpoints:** CPU debug-register execution breakpoints (DBGBVR/DBGBCR on ARM64, DR0-DR7 on x86-64). Helpers exist in `ferros-macos`; they are not on `Backend` or `Session` and no test exercises them.
- [ ] **Watchpoints:** Data watchpoints (read/write/read-write) using CPU debug registers. Unverified helpers in `ferros-macos`; not on `Session`.
- [x] **Stack unwinding & frame info:** Compact unwind, DWARF CFI (`__eh_frame`, `.eh_frame_hdr`, `.debug_frame`), prologue/epilogue analysis, signal and alternate-stack frames, inlined frames, and `FrameId`s (`tests/native/backtrace.rs`, `tests/unwind_eh_frame.rs`).
- [x] **Symbol + DWARF ingestion:** Caching symbol layer (Mach-O and dSYM loading, demangling, line tables, function lookup, loaded-image identity), lazy `TypeTable`, and Rust pretty-printers for enums, trait objects, strings, collections, maps, smart pointers, and cells (`tests/native/symbols.rs`, `debuginfo.rs`, `types.rs`, `values_*.rs`). Async state machines are Phase 4.
- [ ] **Memory APIs:** Reads, writes, region lists, trap hiding, and page caching are tested. Pattern search (`find_pattern`) is unused and untested, and there is no portable pattern-search API.
- [ ] **Async-aware runtime:** Understand async task schedulers (Tokio, async-std) by mapping generator frames back to async functions, surfacing pending tasks, and enabling await-aware stepping. Phase 4; depends on Phase 2 ([#41](https://github.com/JamalLyons/ferros/issues/41)).
- [ ] **Remote/recording support:** `RecordingBackend` (`FERROS_RECORD_TRACE`) and `ReplayBackend` record and replay backend traces as JSONL on any OS. Full remote transport (TCP/Unix socket) for `ferros-protocol` and rr-style deterministic record/replay remain future work.
- [ ] **Cross-platform parity:** `LinuxBackend` (ptrace + `/proc`, ELF) and `WindowsBackend` (DbgHelp/DbgEng, PE/COFF) implementing `Backend`, `ObjectFormat`, and `TargetRuntime`.
- [ ] **Testing & safety:** Real-process integration tests on macOS arm64, scripted `MockBackend` tests on any OS (`tests/backend_mock/`), and `cargo-fuzz` targets in `fuzz/` with corpus replay in `just test`. Linux and Windows integration suites remain planned.

### `ferros` (CLI experience)

- [x] **Persistent session manager:** `ferros launch` and `attach` open a line-oriented REPL (interactive, piped, `--batch`/`--command`, `--json`, `ferros rpc`, and `ferros dap`).
- [ ] **LLDB/GDB-compatible commands:** Verified: `break`, `condition`, `catch`, `run`, `continue`, `detach`, `step`, `next`, `finish`, `stepi`, `backtrace`, `frame`, `up`, `down`, `locals`, `print`, `globals`, `threads`, `thread`, `registers`, `memory`, `images`. Not done: `watch`.
- [ ] **Expression evaluation:** `print <path>` reads locals and statics and follows fields, `.0`, enum variant fields, indexes, map keys, and `*`. Not done: `expr`, function calls, operators, and MIR evaluation.
- [ ] **Configuration & scripting:** `.ferrosrc`, user-defined aliases, macro commands, and scripting hooks.
- [ ] **Cargo integration:** `ferros run` / `ferros test` wrappers that build with debug info and launch the resulting binary automatically.
- [ ] **Remote targets:** `ferros connect <uri>` over `ferros-protocol`, similar to `lldb-server`/`gdbserver`.
- [ ] **Session transcripts:** Interactive history is saved (`~/.ferros_history` or `$FERROS_HISTORY`); a shareable transcript of command outcomes is not implemented.

### `ferros-ui` (TUI)

`ferros-ui` is parked and excluded from the workspace while it is rebuilt on top of `Controller`.

- [ ] **Command palette / mini-console**
- [ ] **Source + breakpoint view**
- [ ] **Call stack + frame locals**
- [ ] **Thread/task explorer**
- [ ] **Rust value pretty-printing**
- [ ] **Breakpoint/watchpoint editors**
- [ ] **Timeline/log panel**
- [ ] **Responsive layouts**

### Cross-cutting initiatives

- [ ] **MIR integration:** Ingest MIR from `ferros-mir` to correlate machine state with high-level Rust constructs (drops, pattern matches, async state machines). Today `ferros-mir` is empty and the engine does not track borrows.
- [x] **Unified protocol:** `ferros-protocol` defines JSON contract v1 (`--json`, `ferros rpc`) and hand-written DAP types (`ferros dap`) over the shared `Controller` (see [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md)); TUI integration and remote TCP/socket transport remain future work.
- [ ] **Documentation & tutorials:** A [walkthrough](/docs/walkthrough/) and [editor configurations](/docs/editors/) exist (Zed is smoke-tested; VS Code and `nvim-dap` are tracked in [#579](https://github.com/JamalLyons/ferros/issues/579)). The owner walkthrough ([#40](https://github.com/JamalLyons/ferros/issues/40)) is unblocked. There is no async-debugging guide.
- [ ] **CI & QA:** Linux CI builds the workspace and tests `ferros-core`. macOS CI runs format, clippy, unit tests, and the arm64 integration suite (`.github/workflows/rust.yml`). Attach/launch is not run on Linux or Windows, and there are no nightly stress tests.
- [ ] **Telemetry & crash reporting:** Opt-in crash dumps/hangs reporting.
