---
title: Architecture
description: The crate map, the Controller, Session, and Backend layers, the stop channel, data flows, and the platform boundary.
---

This page explains how Ferros is put together: which crate does what, how a command travels from the prompt down to the operating system, and the rules that keep the engine portable. It is aimed at contributors and anyone embedding Ferros. You do not need it to use the debugger.

One idea runs through the design. The engine (`ferros-core`) decides *what* to do: where breakpoints go, how to step, how to read a value. A platform crate (today only `ferros-macos`) knows *how* to do it on one operating system. The engine never touches the OS directly, so a Linux or Windows backend can be added later without changing it.

Design decisions are recorded in [`docs/adr/`](https://github.com/JamalLyons/ferros/blob/trunk/docs/adr/README.md), and the Phase 3 controller, JSON contract, and DAP design is in [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md).

## Workspace structure

Ferros is a Cargo workspace with one purpose per crate (generated from [`Cargo.toml`](https://github.com/JamalLyons/ferros/blob/trunk/Cargo.toml) and each crate's manifest via `just gen-docs`):

<!-- BEGIN GENERATED: workspace-crates -->
| Crate | Workspace | Description |
| --- | --- | --- |
| [`ferros`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros) | member | Rust debugger for macOS arm64: REPL, terminal UI (--tui), JSON-lines, JSON-RPC 2.0 (ferros rpc), and DAP (ferros dap) front ends. |
| [`ferros-controller`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-controller) | member | Controller for Ferros: a worker thread that owns the debugging session and serves front ends. |
| [`ferros-core`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core) | member | Portable debugging engine for Ferros. No OS-specific code. |
| [`ferros-lints`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-lints) | member | Workspace platform-boundary and layering lints for Ferros. |
| [`ferros-mcp`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-mcp) | member | Model Context Protocol server for Ferros: MCP clients launch, break, step and read state through `ferros rpc`. |
| [`ferros-macos`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-macos) | member | macOS (Mach) debugger implementation for Ferros. |
| [`ferros-protocol`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-protocol) | member | JSON contract v1 serde types and hand-written DAP types for Ferros (no I/O). |
| [`ferros-sdk`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-sdk) | member | Host-native facade for embedding Ferros: one call to spawn a Controller for the current OS. |
| [`ferros-test-affected`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-test-affected) | member | Chooses the tests a change can affect, for `just test-affected`. |
| [`ferros-tests`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-tests) | member | Integration test harness and tests for Ferros. |
| [`ferros-tests/fixtures`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-tests/fixtures) | member | Standalone debuggee fixture binaries for Ferros integration tests. |
| [`ferros-utils`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-utils) | member | Shared structured logging (tracing) utilities for Ferros. |
<!-- END GENERATED: workspace-crates -->

There is no `ferros-linux` or `ferros-windows` crate. The engine debugs from DWARF and machine state and does not track borrows or lifetimes.

## Layers

```text
ferros (CLI: REPL, TUI and ferros tui, --json, ferros rpc, ferros dap)
   │  Controller requests and events
ferros-controller
   │  Controller ─ owns ─▶ worker thread ─ owns ─▶ Session
ferros-core
   │  Session ─ calls ─▶ Backend, ObjectFormat, TargetRuntime (traits)
ferros-macos
   │  MacOSBackend, MachOFormat, MacOSRuntime
XNU / Mach
```

The CLI names a platform crate in exactly one file, [`crates/ferros/src/platform.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/platform.rs). Its `create_session()` calls `ferros_macos::new_session()`, which pairs the three macOS types at the bottom of the diagram.

Outside the platform and test crates, only that file and [`ferros-sdk`](#ferros-sdk) have a `cfg(target_os)` switch.

## Core components

### `ferros` (CLI)

**Location:** [`crates/ferros/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros)

The `ferros` binary starts in [`crates/ferros/src/main.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/main.rs). It:

1. Parses the arguments with `clap`.
2. Starts logging to a file (`--log-level`, `--log-format`, `--log-file`). Nothing is logged to the terminal.
3. Creates the platform session through `platform.rs`.
4. Hands the session to a `Controller`, driven by one of the front ends below.

- **REPL ([`src/repl/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/repl)):** `ferros launch` and `ferros attach` in interactive (rustyline), piped, or `--batch`/`--command` mode. Commands are registered in `src/repl/commands/mod.rs`, one module per area. See [Command reference](/docs/cli/).
- **JSON-lines and JSON-RPC 2.0 ([`src/rpc/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/rpc)):** the interfaces for scripts and agents. `ferros launch --json` and `attach --json` speak JSON-lines, in batch or interactively. `ferros rpc launch` and `rpc attach` speak JSON-RPC 2.0 on stdio.

  A reader thread feeds requests from stdin to a loop that owns the controller. The loop writes the controller's events between requests, so `interrupt`, breakpoint edits, and `status` are served while the program runs. `wire.rs` parses and writes both framings over the REPL's command layer.

- **Debug Adapter Protocol ([`src/dap/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/dap)):** `ferros dap [--port PORT]` serves editors over stdio, or one TCP client on `127.0.0.1:PORT`. See [Editor integrations](/docs/editors/). Its files:
  - `transport.rs` frames messages.
  - `mod.rs` dispatches requests and converts controller events into DAP events.
  - `lifecycle.rs`, `breakpoints.rs`, and `execution.rs` handle lifecycle, breakpoints, and execution control.
  - `inspect.rs` handles inspection, with stop-scoped handles in `handles.rs`.

- **Terminal UI ([`src/tui/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/tui)):** the default front end on an interactive terminal, and the `ferros tui` launcher. See [Terminal UI](#terminal-ui) below.

### Terminal UI

**Location:** [`crates/ferros/src/tui/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/tui). User guide: [Terminal UI](/docs/tui/). Thread model and message types (`msg.rs`): [TUI design](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/tui.md), section 4.

`ferros launch` and `attach` on an interactive terminal (or with `--tui`; `--no-tui` opts out) run the terminal UI. `ferros tui` (and bare `ferros` on a terminal, unless config sets `default_ui = "repl"`) opens a launcher first.

#### Lifecycle and signals

- `terminal.rs` takes over the terminal and restores it whenever ferros lets go: on quit, on a panic, on `SIGTERM` or `SIGHUP`, and while it is suspended with `Ctrl-Z` until `fg`.
- `signals.rs` turns those signals into messages through a watcher that `platform.rs` starts.
- `Ctrl-C` interrupts the program through an `Interrupter` the UI thread holds; it never ends ferros.

#### Input and event loop

- One input thread (`input.rs`) reads the terminal. The UI thread redraws on change, at most every 16 ms.
- A driver thread (`driver.rs`) owns the `Debugger`, wakes on commands and controller events, and sends a stamped stop snapshot after each stop. The UI thread applies each message to an `AppState` (`state/`).
- A `:` line runs through the REPL's command registry on the driver (`driver/commands.rs`), and its text goes to the Console pane. Resuming commands answer at once, as in `ferros rpc`.

These files turn input into actions:

| File | What it does |
| --- | --- |
| `keymap.rs` | Routes keys. Run control is in `actions/`. |
| `help.rs` | Builds the `?` overlay and the hints line from the same key tables. |
| `search.rs` | Serves the `/` search. |
| `picker.rs` | Draws the `o` overlay, a fuzzy picker over the source files and functions that `driver/listing.rs` reads at a stop. |
| `mouse.rs` | Hit-tests clicks. |

The TUI also adds commands of its own. They are looked up first, in `commands.rs`, and run on the UI thread:

| Command | What it does |
| --- | --- |
| `:mouse` | Turns mouse capture on or off. |
| `:output colors on\|off` | Shows or hides the program's ANSI colors. |
| `:layout` | Arranges the panes. |
| `:expand <path>` | Opens a value in Variables. |
| `:display <path>`, `:undisplay <n>` | Adds or removes a watch expression. |
| `:memory <address or path>` | Shows memory in its pane. The REPL keeps `memory <address> <len>`. |
| `:config path\|reload` | Shows where the config file is, or reads it again. |
| `:help` with no argument | Opens the help overlay. |

#### Panes

- Each pane is a `Pane` in `panes/`. Seven are always laid out: Source, Variables, Stack, Threads, Breakpoints, Output, Console. Three extra panes (Registers, Memory, Images; keys `8`, `9`, `0`) join a tab group the first time they are focused and read nothing until then.
- Source (`panes/source.rs`) shows the selected frame's file, or with `D` its disassembly (`panes/disasm.rs`, read by `driver/disasm.rs`).
- Variables draws the lazy value tree in `tree.rs`, which keeps expansion by path across stops and asks for pages of children only for the rows on screen. Watch expressions (`watch.rs`, evaluated by the driver in each stop snapshot) sit in a Watch section above the frame's values (`panes/watch.rs`), and a Statics section follows them (`panes/statics.rs`).
- Threads switches to an Async Tasks view (`driver/tasks.rs`) over [`AsyncRuntime`](#async-runtimes) discovery.
- Registers (`panes/registers.rs`) asks the driver for the selected frame's registers and marks values changed since the last stop. Memory (`panes/memory.rs`) reads only its rows on screen through `driver/memory.rs`. Images (`panes/images.rs`) lists the stop's images, which have debug information, and which loaded since the last stop.
- Output shows program stdout and stderr, with their ANSI colors unless `:output colors off`; with `--stdin tty` it also forwards typed input to the program.
- `layout.rs` picks a size class (wide, medium, compact, narrow) and tab groups. `theme.rs` and `glyphs.rs` map roles to the 16 ANSI colors and to Unicode or ASCII glyphs.

#### Launcher and config

- `launcher.rs` (and `launcher/`) is the `ferros tui` dialog: launch a binary with arguments, working directory and environment (path completion, persisted recent launches, re-signed copy, interactive stdin), or attach to a process picked from a fuzzy-searched process list. The chosen target starts on a worker thread behind a spinner, and the dialog hands its terminal to the debugging TUI without leaving the alternate screen.
- `config.rs` reads the `[tui]` tables of the unified `config.toml` (keymap overrides, theme colors, default layout, mouse, output colors, color, ASCII) at start and again on `:config reload`. Reference: [Configuration](/docs/configuration/).

### `ferros-controller`

**Location:** [`crates/ferros-controller/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-controller) (file map: [`crates/ferros-controller/AGENTS.md`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-controller/AGENTS.md))

Front ends do not hold a `Session`. They hold a `Controller`: a handle to a worker thread that owns the `Session` and is the only thread that ever calls it.

```text
front end                          worker thread
Controller::resume  ── Request ──▶ Session::resume, publishes Continued
                    ◀─ Response ─
next_event          ◀───────────── Session::wait in slices;
Interrupter         ── Request ──▶   requests are served between slices
                                   publishes Stopped or Exited
```

- Front ends read and edit the stopped program through typed requests: launch, attach, resume, step, interrupt, breakpoint edits, threads, frames, registers, memory, images, values, and stop details.
- While the program runs, the worker waits in short slices and serves requests between them, so an `Interrupter` on any thread can stop the program.
- Adding, removing, enabling, or disabling a breakpoint while the program runs interrupts it, applies the change, and resumes; that internal stop is not published.
- A run can have a time limit (`Controller::run_until_stop_or_deadline`): the worker interrupts a program that still runs when it passes, and reports that stop as a timeout.
- `Requester::set_error_catch` stops where the program passes an error up with `?`, or records it. It is applied as a breakpoint edit is, and the recording can be read in any state, also after the program has ended.
- Concurrency uses plain `std::thread` and `std::sync::mpsc`, with no async runtime.
- Dropping a `Controller` kills a launched process and detaches a stopped attached process (a running attach is interrupted and detached by `Session`'s drop). `Requester::shutdown` does the same from another thread; the CLI's signal watcher (`crates/ferros/src/termination.rs`) uses it on `SIGTERM` and `SIGHUP`.
- `ferros-controller` depends on `ferros-core` only and is held to core's boundary rules: no OS API, no object-file format, no `unsafe`.
- The output-capture traits, `StdioCapture` and `StreamProbe`, live in the engine (`ferros-core::backend::capture`), so `ferros-macos` does not depend on the controller crate.
- Its clients are every front end in `ferros` (the REPL, the terminal UI, JSON-lines, JSON-RPC and DAP), plus the `ferros-protocol`, `ferros-sdk` and `ferros-tests` crates.

### `ferros-sdk`

**Location:** [`crates/ferros-sdk/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-sdk)

A thin facade for programs that embed Ferros ([ADR 0002](https://github.com/JamalLyons/ferros/blob/trunk/docs/adr/0002-host-controller-facade.md)). It re-exports `ferros_controller::*` and adds one-call constructors that pick the host platform crate with `cfg(target_os)`:

| Constructor | Gives you |
| --- | --- |
| `native()` | A `Controller` with default options. |
| `native_with(options)` | A `Controller` with your options. |
| `native_capturing(options)` | The same, with the program's output captured. |
| `native_session()` | A `Session` without a controller. |
| `native_stdio_capture()` | The platform's output capture on its own. |

It still forbids `unsafe` and depends on no OS API or file-format parser.

### `ferros-core`

**Location:** [`crates/ferros-core/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core) (file map: [`crates/ferros-core/AGENTS.md`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-core/AGENTS.md))

The portable debugging engine splits policy from mechanism:

| Piece | Role | Where |
| --- | --- | --- |
| `Backend` | **Mechanism.** Launch, attach, detach, resume, kill; read and write registers and memory; list threads, memory regions, and loaded images; report why the process stopped (`StopEvent`). | [`ferros-core/src/backend/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/backend) |
| `Session` | **Policy.** Process state machine, thread and frame selection, software breakpoint table, stepping, stack traces, symbolication, and value inspection. Owns a `Box<dyn Backend>`. | [`ferros-core/src/session/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/session) |
| `Arch` | **CPU knowledge** independent of the OS: trap bytes, which register is the pc, how to adjust the pc after a trap. | [`ferros-core/src/arch/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/arch) |
| `ObjectFormat` | **Format-neutral image trait** (ADR 0001): segments, build identity, symbol tables, DWARF sections, per-function unwind hints. | [`ferros-core/src/objfile/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/objfile) |
| `TargetRuntime` | **Runtime knowledge:** non-local exit hooks (unwinder resumes, `longjmp`), signal trampoline saved state, system mutex lock state, signals passed on without a stop. | [`ferros-core/src/runtime/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/runtime) |
| `AsyncRuntime` | **Executor knowledge:** an async runtime's live tasks, read from target memory and DWARF types (today Tokio). | [`ferros-core/src/async_rt/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/async_rt) |

A backend never interprets what it is asked to do. Software breakpoints show the split:

- **`Session` sets the breakpoint.** It reads the original bytes with `Backend::read_memory`, writes the trap from `Arch::trap_instruction` over them with `Backend::write_memory`, and keeps the original bytes in its own `BreakpointStore`.
- **The backend reports a trap.** It knows nothing about breakpoints, so it returns `StopEvent::Breakpoint` with the raw pc.
- **`Session` works out what was hit.** It maps that pc with `Arch::pc_after_trap` and counts the hit.

The `Backend` interface is synchronous and deliberately small. Its implementations are:

- **`MacOSBackend`** (`crates/ferros-macos`): Mach process control (`task_for_pid`, thread state, `mach_vm` memory calls, Mach exception ports, `posix_spawn`) and dyld image enumeration.
- **`MockBackend`** (`ferros-core`, `test-util`): scripted, in-memory backend used by `Session` unit and integration tests on any OS, including Linux CI.
- **`RecordingBackend`** (`ferros-core`, `record` / `test-util`): wraps any other backend and writes a JSONL trace of what it does. In `ferros`, `FERROS_RECORD_TRACE=<path>` turns it on; the test harness saves a trace automatically when a test fails.
- **`ReplayBackend`** (`ferros-core`): replays a recorded JSONL trace deterministically on any OS without launching a target process.

#### Stop channel

A stop is synchronous. `Session::wait` returns a [`StopEvent`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-core/src/backend/types.rs):

| Variant | Meaning |
| --- | --- |
| `Breakpoint` | A thread hit a trap. |
| `SingleStep` | A hardware single-step completed. |
| `Signal` | A signal is about to be delivered. The backend holds it; the engine decides whether the program sees it, and passes `SIGCHLD`, `SIGURG` and `SIGWINCH` on without reporting a stop. |
| `Fault` | A thread raised a synchronous fault, such as a bad memory access. Carries the address it could not access and whether the thread ran out of stack. |
| `Interrupted` | The debugger asked the process to stop. |
| `Exec` | The process replaced its program (`exec`) and is stopped before the new one runs, or about 20 ms into it when `SIGTRAP` was blocked. The session has forgotten the old program and set the source breakpoints again. |
| `Exited` | The process exited with a status. |
| `Killed` | The process was killed by a signal, with the reason when Ferros knows it. |
| `Other` | Anything else the backend reports. |

On macOS, `MacOSBackend` produces these from a Mach exception-port loop that queues simultaneous stops across threads and restores original exception ports on detach.

#### Breakpoints

A logical breakpoint is what the user asked for: a `file:line`, a function path, or a raw address, with optional hit-count and value conditions. `Session` manages these, along with logpoints and Rust panic catchpoints. `BreakpointStore` finds a breakpoint by its id, or by its address and kind. The single thread running `Session` owns it.

Hardware breakpoints and watchpoints are `Session` operations too. They need the CPU's debug registers, so each has its own pair of backend calls:

| Kind | Code | Backend calls |
| --- | --- | --- |
| Software breakpoints | `session/breakpoints.rs`, `session/location.rs`, `breakpoints/mod.rs` | `Backend::read_memory`, `Backend::write_memory` |
| Hardware breakpoints | `session/hardware_breakpoints.rs` | `Backend::hardware_breakpoint_slots`, `Backend::set_hardware_breakpoints` |
| Hardware watchpoints | `session/watchpoints.rs` | `Backend::watchpoint_slots`, `Backend::set_watchpoints` |

A hardware breakpoint is a logical breakpoint with `hardware` set. The step-over in `session/stepping.rs` clears hardware breakpoints for the step.

#### Symbols, images, and unwinding

The `symbols` module ([`crates/ferros-core/src/symbols/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/symbols)) reads debug information. It consumes DWARF with `gimli`, demangles names with `rustc-demangle`, and caches each image as a `BinaryImage` in `SymbolCache`.

A build can replace the start of the source paths it records, as Cargo's `trim-paths` does. `SymbolCache` asks a `SourceMapFinder` for each image's `SourceMap` (`symbols/source_map.rs`) and applies it where a path leaves the debug info, so every front end gets the path of the local file. The finder is the CLI's (`crates/ferros/src/source_map.rs`): `--source-map`, then the `.trim-paths.json` file beside the image, then config `[source.map]`.

`symbols` never depends on `values`. Instead, each `BinaryImage` holds an opaque extension slot, where `values` stores its lazy `TypeTable` and static index.

See [Object files and DWARF](/docs/object-files/) and [Unwinding](/docs/unwinding/) for full details.

#### Value inspection

The `values` module ([`crates/ferros-core/src/values/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/values)) reads everything from DWARF bytes and target memory without ever executing code in the target:

- **Scope walk (`values/scope.rs`):** finds parameters and locals visible at a logical frame's lookup address, respecting lexical blocks and inlined subroutines.
- **Location evaluation (`values/location.rs`):** evaluates DWARF location expressions and lists against the frame's recovered `FrameRegisters` (general registers, V0-V31 in a stopped frame, the low halves of V8-V15 in a caller) and target memory, tagging unreadable values with `Unavailable` reasons (for example `<unavailable: optimized out>` or reads over the 1 MiB raw limit).
- **Type layer (`values/types/`):** one lazy `TypeTable` per image, indexing type names, vtable locations, and each unit's Rust release from its producer string into a finite `TypeId` arena.
- **Formatting and pretty-printers (`values/format.rs`, `values/pretty/`):** bounded rendering (`FormatOptions`, default depth 8 and 16 elements) with Rust pretty-printers for enums (including niches like `Option`/`Result`), strings, slices, collections, maps, smart pointers, cells, locks, atomics, std newtypes, and trait objects resolved via vtables.
- **Release window (`values/release.rs`):** layout probes for private std layouts cover Rust releases from about one year back (`OLDEST_SUPPORTED`) to the newest stable; older compilers fall back to raw fields with a note. `NEWEST_VERIFIED` is the newest release the value tests passed with; `Session::take_unverified_compiler` reports an image from a newer one.
- **Paths (`values/path/`):** parses and evaluates `print <path>` (fields, `.0`, enum variant fields, `[n]`, map keys, `*`, parentheses, statics) directly against target memory.
- **Statics (`values/statics.rs`):** indexes fixed-address variables (excluding thread-locals) under qualified names, following the image's load slide.
- **Value trees (`values/tree.rs`, `session/value_tree.rs`):** a `ValueHandle` names a value for the length of one stop, and expanding it returns its children as `ValueNode`s, a page at a time. DAP `variables` uses these.

#### Async runtimes

The `async_rt` module ([`crates/ferros-core/src/async_rt/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-core/src/async_rt)) finds an executor's live tasks in a stopped program without running target code:

- **`AsyncRuntime`:** one executor's task layout. `RUNTIMES` lists the runtimes discovery tries, in order; the first that finds itself linked into the program answers. Today that is `Tokio` (stable Tokio 1.23 or newer: multi-thread and current-thread schedulers and `LocalSet`s); a `tokio_unstable` build adds each task's spawn location.
- **`TaskTarget`:** the stopped program a runtime reads (stack frames and their variables, memory, image types). Only the engine builds it, so a runtime adapter needs no OS API.
- **`Session::async_tasks`:** the discovered `AsyncTasks`, cached per stop. No supported runtime linked (or none running) is an empty list with a diagnostic, not an error.
- **`Session::async_backtrace`:** a task's await chain from its root future, read the way `Session::async_frames` reads one from a variable (`session/async_frames.rs`, `session/async_tasks.rs`).

`Controller::async_tasks` serves these to front ends: the REPL's task commands and the TUI's Async Tasks view. See [Async debugging](/docs/async/).

### `ferros-protocol`

**Location:** [`crates/ferros-protocol/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-protocol)

Holds two protocol definitions with no I/O:

- **JSON contract v1:** OS-neutral serde types for request, response, event, and error envelopes (tagged `"version": 1`), `stop` objects built from `StopEvent`, `error` objects with stable `snake_case` codes mapped from `DebuggerError`, and breakpoint, frame, variable, and status payloads. Golden JSON tests pin every field name.
- **Debug Adapter Protocol (`src/dap/`):** hand-written DAP request, response, event, and capability types (camelCase framing) used by `ferros dap`.

Depends only on `ferros-core`, `ferros-controller`, `serde`, and `serde_json`, and is held to core's platform-boundary rules.

### `ferros-lints`

**Location:** [`crates/ferros-lints/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-lints)

Workspace boundary, layering and documentation tests run by `just check-boundary`. They launch nothing, so they run on any OS:

- `platform_boundary.rs`: enforces the platform and object-file format boundary across `ferros-core`, `ferros-controller`, and `ferros-protocol`, plus file-map checks on source files over 1,000 lines.
- `core_layers.rs`: keeps `ferros-core`'s lowest modules below DWARF. The layers are `types`, then `objfile`, then `symbols`, and neither of the first two may name a layer after it.
- `docs_invariants.rs`: every workspace crate appears on this page and in `AGENTS.md`, every CLI subcommand appears in the [command reference](/docs/cli/), the docs-site sidebar matches the files in `docs/guide/`, and relative links in the docs resolve.

### `ferros-test-affected`

**Location:** [`crates/ferros-test-affected/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-test-affected)

The tool behind `just test-affected`: it parses both versions of the changed code, asks a recorded coverage map which tests reached what differs, and runs only those. It depends on no other workspace crate. [How it chooses](https://github.com/JamalLyons/ferros/blob/trunk/CONTRIBUTING.md#test-affected-engine) is in the contributor guide.

### `ferros-macos`

**Location:** [`crates/ferros-macos/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-macos) (file map: [`crates/ferros-macos/AGENTS.md`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/AGENTS.md))

The macOS arm64 platform crate, and the only workspace crate permitted to use `unsafe` (for Mach FFI). Off macOS it compiles as an empty crate. It implements three of the engine's traits:

| Type | Trait | Where |
| --- | --- | --- |
| `MacOSBackend` | `Backend` | `task/`, `exception/`, `launch.rs`, `images.rs`, `memory/`, `threads.rs`, `registers/` |
| `MachOFormat` | `ObjectFormat` | `macho/` |
| `MacOSRuntime` | `TargetRuntime` | `runtime.rs` |

### `ferros-utils`

- **`ferros-utils`** ([`crates/ferros-utils/src/logging.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-utils/src/logging.rs)): structured `tracing` logging that goes only to a file. `start_file_logging` starts it and returns a `LoggingSession` whose flush is bounded. `log_directory()` returns `~/.ferros`, or the OS temp dir. [`session_files.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-utils/src/session_files.rs) has the cache directory and the file locks that mark what a running session needs: check `claim_unused` before removing a log or a cache work directory. `ferros-macos` uses only that module (`default-features = false`).

## Data flow

### Launching and attaching

1. Every front end starts the same way: it creates a `Session` via `platform::create_session()` and wraps it in a `Controller`.
2. `launch` spawns the target suspended at entry (`posix_spawn` on macOS) and publishes `Launched`; `attach` acquires the task port, stops the process, and publishes `Attached`.
3. Commands run against the stopped target through `Controller` requests until `quit`, `disconnect`, EOF, or a `SIGTERM` or `SIGHUP`.
4. On exit, a launched process is killed (`Session::kill`); an attached process is released with `Session::detach` (resumed by default, or left suspended with `DetachMode::LeaveSuspended`).

### Breakpoint flow

From `break <location>` in the REPL (or `--json` / `ferros rpc`; DAP `setBreakpoints` enters at step 2) to a stop:

1. **Parse:** `parse_location` (`crates/ferros/src/repl/commands/breakpoints.rs`) turns text into a `BreakpointLocation` (function, `file:line`, or address).
2. **Request:** `Controller::set_breakpoint` sends `Request::SetBreakpoint` to the worker thread.
3. **Resolve:** `Session::set_breakpoint` records a logical breakpoint and resolves sites in the main executable and loaded libraries with debug info (`session/location.rs`).
4. **Install:** `insert_sites` reads the original bytes, writes the trap instruction in their place, and records the originals in `BreakpointStore`.
5. **Wait:** on `continue`, the worker resumes the target and waits in `Session::wait` slices.
6. **Trap:** the target executes the trap. On macOS, the kernel sends `EXC_BREAKPOINT` to the backend's exception thread, which builds `StopEvent::Breakpoint { thread, pc }` with every thread stopped. `Session::wait` records the hit, and `Session::read_memory` hides trap bytes.
7. **Publish:** the worker selects the frame named by the stop position (`select_frame_at`) and sends `ControllerEvent::Stopped` to the front end.
8. **Step over on resume:** `Session::resume` coordinates serial step-over (`session/stepping.rs`), restoring the original bytes, single-stepping one instruction while holding other threads suspended, re-arming the trap, and resuming.

## Platform boundary

All operating-system and object-file format knowledge sits behind `Backend`, `ObjectFormat`, and `TargetRuntime`.

### Rules

1. The portable crates, `ferros-core`, `ferros-controller`, and `ferros-protocol`, know nothing about an operating system or a file format. They have no `unsafe` and none of these:

   | Not allowed | Names |
   | --- | --- |
   | OS dependency | `mach2`, `libproc`, `libc`, or a platform crate |
   | OS `cfg` | `target_os`, `target_family`, `unix`, `windows`, `std::os::unix`, `std::os::windows` |
   | Object-file parser dependency | `object` |

2. `unsafe` is forbidden workspace-wide (`unsafe_code = "forbid"` in root `Cargo.toml`) and allowed only in `crates/ferros-macos` for raw Mach FFI.
3. The CLI names a platform crate in exactly one file, `crates/ferros/src/platform.rs`. The only other `cfg(target_os)` switch outside the platform and test crates is `ferros-sdk`, which selects the host platform for embedders.
4. `ferros-core` names no Mach-O terms, system library names, or kernel signal-frame layouts, even in comments: those come from `ObjectFormat` and `TargetRuntime`.
5. Engine behavior is tested twice: against `MockBackend` in `ferros-core` / `tests/portable/backend_mock/` (any OS), and against real fixture processes in `crates/ferros-tests` (macOS arm64).

CI enforces these rules on both Linux and macOS. To run the same checks yourself, use `just check-boundary`. It runs [`scripts/check-boundary.sh`](https://github.com/JamalLyons/ferros/blob/trunk/scripts/check-boundary.sh) and the tests in `crates/ferros-lints/tests/` (`platform_boundary.rs`, `core_layers.rs`).

### How to Add a Platform

1. Create a new crate, for example `crates/ferros-linux`, that depends on `ferros-core` and implements:
   - `Backend` for process control (following the state machine and error contracts on the trait),
   - `ferros_core::objfile::ObjectFormat` for its object-file format (ELF for Linux, PE/COFF for Windows; `LoadedImage.build_id` holds up to 32 bytes for ELF build-ids, and `ObjectFormat::file_identity_reader` reports host file identity),
   - `ferros_core::runtime::TargetRuntime` for its system libraries and signal frames.
   Gate the crate with `#![cfg(target_os = "...")]` so it compiles as an empty crate elsewhere, as `ferros-macos` does.
2. Add the crate as a target-specific dependency of `crates/ferros` and add one arm to `create_session()` in `crates/ferros/src/platform.rs`:

```rust
pub fn create_session() -> ferros_core::Result<Session> {
    #[cfg(target_os = "macos")]
    {
        ferros_macos::new_session()
    }

    #[cfg(target_os = "linux")]
    {
        Ok(
            Session::new(
                Box::new(ferros_linux::LinuxBackend::new()?),
                ferros_linux::ElfFormat::shared(),
            )
            .with_runtime(ferros_linux::LinuxRuntime::shared()),
        )
    }
}
```

3. Add integration tests for the platform in `crates/ferros-tests` that debug the fixture programs through `Session`.

`Session`'s process-control policy, DWARF ingestion, unwinding, and value formatting are reused unchanged. If a new platform needs something `Backend` cannot express, extend the trait (and `MockBackend`) rather than reaching around it.

## Error handling

| Errors from | Form | Where |
| --- | --- | --- |
| The library (`ferros-core`) | Structured `DebuggerError` and `BackendError` enums, using `thiserror` | `crates/ferros-core/src/error.rs` |
| The application (`ferros`) | `anyhow` context chains | The CLI boundary |

## Testing

Every engine change lands with an integration test in `crates/ferros-tests` that fails without the change. Known-broken behavior keeps its test as `#[ignore = "..."]` naming the fixing issue. Unit tests and mock-backend tests run on any OS; real-process tests run on macOS arm64 under `cargo-nextest` with signed runners and leaked-fixture reaping (`ferros-dev reap --watch`).

## Future architecture

- **Linux backend (`ferros-linux`):** `ptrace` + ELF implementation behind `Backend`, `ObjectFormat`, and `TargetRuntime`.
- **Native expression evaluation:** operators and comparisons over DWARF values in `ferros-core`.
- **Remote debugging:** TCP or Unix socket transport for `ferros-protocol` beyond local stdio.
