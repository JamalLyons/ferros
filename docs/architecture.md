# Ferros Architecture Guide

For agents: read [Platform Boundary](#platform-boundary) for the crate split and what must not enter `ferros-core`, [Core Components](#core-components) for `Session`, `Backend`, the CLI, RPC, and DAP, [Data Flow](#data-flow) for launch, attach, and quit, and [Future Architecture](#future-architecture) for ownership, lifetimes, and MIR (goals, not current behavior). Day-to-day rules are in [`AGENTS.md`](../AGENTS.md).

This document is the long-form narrative of how the debugger is built.

## Table of Contents

1. [Introduction](#introduction)
2. [High-Level Architecture](#high-level-architecture)
3. [Workspace Structure](#workspace-structure)
4. [Core Components](#core-components)
   - [ferros (CLI)](#ferros-cli)
   - [ferros-core](#ferros-core)
   - [ferros-ui](#ferros-ui)
   - [ferros-protocol](#ferros-protocol)
   - [ferros-mir](#ferros-mir)
   - [ferros-utils](#ferros-utils)
5. [Data Flow](#data-flow)
6. [Platform Boundary](#platform-boundary)
7. [Error Handling](#error-handling)
8. [Future Architecture](#future-architecture)

---

## Introduction

Ferros is a Rust-native debugger built as a workspace of multiple crates. The verified engine launches a macOS arm64 process, stops, steps, prints a backtrace, and reads and formats the values in a selected frame. Ownership, lifetimes, and MIR are goals, not current behavior: `ferros-mir` is an empty crate, and the engine does not track borrows or lifetimes. Open design choices are recorded in [`docs/adr/`](adr/README.md), and the Phase 3 controller, JSON contract, and DAP design is in [`docs/design/interface-layer.md`](design/interface-layer.md).

The architecture follows a **layered design** where each crate has a specific responsibility, allowing for clean separation of concerns and easy extensibility.

---

## High-Level Architecture

```
┌─────────────────────────────────────────────────────────────┐
│                      User Interface Layer                   │
│  ┌──────────────┐  ┌──────────────┐  ┌──────────────┐       │
│  │   ferros     │  │  ferros-ui   │  │ ferros-mir   │       │
│  │   (CLI)      │  │ (TUI, parked)│  │  (empty)     │       │
│  └──────┬───────┘  └──────┬───────┘  └──────┬───────┘       │
└─────────┼─────────────────┼─────────────────┼───────────────┘
          │                 │                 │
          └─────────────────┼─────────────────┘
                            │
┌───────────────────────────┼──────────────────────────────────┐
│                    Core Debugging Layer                      │
│  ┌────────────────────────────────────────────────────────┐  │
│  │              ferros-core                               │  │
│  │  ┌─────────┐  ┌──────────┐  ┌──────────┐               │  │
│  │  │Platform │  │Breakpoint│  │ Symbols  │               │  │
│  │  │  Abst.  │  │  Mgmt    │  │  & DWARF │               │  │
│  │  └────┬────┘  └────┬─────┘  └────┬─────┘               │  │
│  │       │            │             │                     │  │
│  │  ┌────┴────────────┴─────────────┴───────┐             │  │
│  │  │       Session and Backend              │             │  │
│  │  └───────────────────────────────────────┘             │  │
│  └────────────────────────────────────────────────────────┘  │
└───────────────────────────┬──────────────────────────────────┘
                            │
┌───────────────────────────┼──────────────────────────────────┐
│                  Platform Implementation Layer               │
│  ┌──────────────┐  ┌───────────────────────────────────┐     │
│  │   macOS      │  │  Linux, Windows: no crate yet     │     │
│  │  (Mach APIs) │  │  (see docs/adr/0001-...)          │     │
│  └──────────────┘  └───────────────────────────────────┘     │
└──────────────────────────────────────────────────────────────┘
```

The architecture is divided into three main layers:

1. **User Interface Layer**: the `ferros` CLI. The TUI (`ferros-ui`) is parked, and `ferros-mir` is empty.
2. **Core Debugging Layer**: the portable `Session` engine and the `Backend` trait
3. **Platform Implementation Layer**: `ferros-macos` only. Linux and Windows are not crates yet.

---

## Workspace Structure

Ferros is organized as a Cargo workspace with the following crates:

```
ferros/
├── crates/
│   ├── ferros/          # Command-line interface
│   ├── ferros-core/     # Portable debugging engine (no OS-specific code)
│   ├── ferros-controller/ # Controller: worker thread that owns the Session for front ends
│   ├── ferros-macos/    # macOS implementation (Mach APIs)
│   ├── ferros-tests/    # Integration test suite, harness, and fixtures
│   ├── ferros-utils/    # Shared utilities & structured logging
│   ├── ferros-mir/      # MIR integration & analysis (reserved)
│   ├── ferros-protocol/ # JSON contract v1 serde types
│   └── ferros-ui/       # Terminal User Interface (parked while being rebuilt)
```

Each crate has a specific responsibility and can be used independently or together. The workspace configuration is defined in the root [`Cargo.toml`](../Cargo.toml).

---

## Core Components

### ferros (CLI)

**Location**: [`crates/ferros/`](../crates/ferros/)

The `ferros` crate provides the command-line interface for the debugger. It is the entry point for users and handles command parsing, logging initialization, and routing commands to `Session`.

#### Main Entry Point

The main function in [`crates/ferros/src/main.rs`](../crates/ferros/src/main.rs) parses the command line with `clap`, initializes file-only logging (`--log-level`, `--log-format`, `--log-file`; nothing is logged to the terminal), creates the platform backend and hands one `Session` to the REPL in [`crates/ferros/src/repl/`](../crates/ferros/src/repl/).

#### Command Structure

- **`launch [--batch FILE] [--command CMD]... <program> [-- args...]`**: launch a process stopped at entry and open a session on it
- **`attach [--batch FILE] [--command CMD]... <pid>`**: attach to a running process and open a session on it
- **`launch --json` / `attach --json` without `--batch` or `--command`**: interactive JSON-lines; **`rpc launch [--stdin FILE] <program> [-- args...]`** / **`rpc attach <pid>`**: JSON-RPC 2.0 on stdio. [`crates/ferros/src/rpc/`](../crates/ferros/src/rpc/): a stdin reader thread feeds requests to a loop that owns the controller and writes its events between requests, so requests (`interrupt`, breakpoint edits, `status`) are served while the program runs. `wire.rs` parses and writes both framings over the REPL's command layer; commands that let the program run answer `running` at once and the stop follows as a `stopped` or `exited` event
- **`dap [--port PORT]`**: serve the Debug Adapter Protocol on stdio (or one TCP client on `127.0.0.1:PORT`) for an editor; the program comes from the client's `launch` or `attach` request. [`crates/ferros/src/dap/`](../crates/ferros/src/dap/): `transport.rs` frames messages, `mod.rs` dispatches requests to per-area handler modules and turns controller events into DAP events, `lifecycle.rs` serves `initialize`, `launch`, `attach`, `configurationDone`, `threads`, `disconnect` and `terminate`, `breakpoints.rs` the breakpoint requests, `execution.rs` `continue`, the steps and `pause`, and `inspect.rs` `stackTrace`, `scopes`, `variables` and `evaluate` with the stop-scoped ids of `handles.rs`
- **`find-logs`**: print the path to the Ferros log directory

The session reads commands interactively (rustyline), from a pipe (with a `(ferros) ` prompt per line) or from the batch list. Commands are registered in [`crates/ferros/src/repl/commands/mod.rs`](../crates/ferros/src/repl/commands/mod.rs), one module per area; see [`crates/ferros/README.md`](../crates/ferros/README.md) for the list.

#### Design Decisions

- **Separation of concerns**: CLI parsing and the REPL are separate from debugging engine logic
- **Platform abstraction**: CLI only names the platform backend in `crates/ferros/src/platform.rs`
- **Deterministic output**: the session logs to a file only, so batch transcripts can be compared in tests

---

### ferros-core

**Location**: [`crates/ferros-core/`](../crates/ferros-core/)

The `ferros-core` crate contains the portable debugging engine. `Session` applies debugging policy through the `Backend` mechanism interface; `Arch` contains CPU knowledge. Platform implementations live in their own crates.

#### Module Structure

```
ferros-core/src/
├── lib.rs              # Public API and re-exports, #![forbid(unsafe_code)]
├── session/            # Session: the portable engine (policy)
│   ├── mod.rs          # State machine, thread selection, registers, memory
│   ├── lifecycle.rs    # launch, attach, detach, resume, wait
│   ├── breakpoints.rs  # Software breakpoint table and logical breakpoints
│   ├── stepping.rs     # Resumable, serial software-breakpoint step-overs
│   ├── line_stepping.rs# Source-line step over, into, and out
│   ├── location.rs     # file:line, function, and address breakpoint locations
│   ├── stack.rs        # Stack traces and symbolication
│   ├── images.rs       # Loading the backend's image list into the symbol cache
│   ├── exits.rs        # Non-local exits (panic landing pads, longjmp)
│   ├── frames.rs       # Selected frame: select_frame, select_frame_at, reset on stop and resume
│   ├── variables.rs    # frame_variables, format_variable, format_path
│   ├── value_tree.rs   # Value-tree nodes and per-stop handles: variable_node, expand_value
│   └── statics.rs      # statics (globals) and static_variable (print fallback)
├── runtime/            # TargetRuntime: exit sources, signal frames, system mutexes (platform-supplied)
├── backend/            # Backend trait (mechanism), StopEvent, LaunchSpec, MockBackend, RecordingBackend
├── arch/               # CPU knowledge independent of the OS
├── breakpoints/        # Breakpoint types and store
├── symbols/            # Symbol resolution, DWARF parsing, unwinding
├── values/             # Variables, locations, types, value formatting, print paths, statics
├── types/              # Core type definitions
└── error.rs            # Error types

ferros-macos/src/       # macOS implementation (the only crate with OS code)
├── lib.rs
├── task/               # MacOSBackend: impl Backend
├── exception/          # Mach exception port loop, stop events
├── launch.rs           # posix_spawn with LaunchSpec
├── images.rs           # Backend::images (target dyld image list)
├── runtime.rs          # MacOSRuntime: libunwind/__longjmp exit hooks, _sigtramp frame
├── memory/             # Mach VM reads and writes, page cache, protection, regions
├── threads.rs
├── breakpoints.rs      # Hardware breakpoints and watchpoints (not on Session)
├── registers/
│   ├── arm64.rs
│   └── x86_64.rs       # carried along, untested
└── ...
```

`Session::new(backend: Box<dyn Backend>, format: Arc<dyn ObjectFormat>)` creates a session, and `Session::with_runtime(Arc<dyn TargetRuntime>)` gives it the platform's runtime knowledge: which system libraries and entry symbols a thread leaves frames through (unwinder resumes, `longjmp`), how a signal trampoline's saved registers are found, and whether a system mutex is held. `ferros_macos::new_session()` pairs `MacOSBackend`, `MachOFormat`, and `MacOSRuntime` on macOS. See [Platform Boundary](#platform-boundary) for how the pieces divide the work.

#### Platform Factory

The CLI factory is `crates/ferros/src/platform.rs`:

```rust
pub fn create_session() -> ferros_core::Result<ferros_core::Session>
```

It is the only CLI module that names a platform crate and the only `cfg(target_os)` switch outside platform and test crates.

#### Error Handling

Session and backend operations return the crate result type. The error types are defined in [`crates/ferros-core/src/error.rs`](../crates/ferros-core/src/error.rs) and use `thiserror` for structured error handling.

**Common Error Types**:
- `NotAttached`: Operation requires an attached process
- `PermissionDenied`: Insufficient permissions
- `InvalidArgument`: Invalid parameter
- `Io`: I/O error (file operations, memory access, etc.)

#### Stop channel

A stop is synchronous. `Session::wait` returns a [`StopEvent`](../crates/ferros-core/src/backend/types.rs) (`Breakpoint`, `SingleStep`, `Signal`, `Fault`, `Interrupted`, `Exited`, `Killed`, or `Other`). Backends produce that enum. The [controller](../crates/ferros-controller/src/) publishes it to front ends as `Stopped`/`Exited` events, and [`ferros-protocol`](../crates/ferros-protocol/) turns it into JSON contract v1 `stop` objects.

#### Breakpoint Management

`Session` installs software breakpoints: it reads the original instruction, writes `Arch::trap_instruction`, and records the original bytes. Hardware breakpoints and watchpoints are not `Session` operations (`BackendError::Unsupported`). Unverified debug-register helpers remain inside `ferros-macos` and are not on `Backend`.

**Key Types**:
- `BreakpointRequest`: Request to create a breakpoint. Only the `Software` variant is installed by `Session`.
- `BreakpointId`: Unique identifier for a breakpoint
- `BreakpointInfo`: Public information about a breakpoint
- `BreakpointStore`: The session's address-keyed table. It is a `HashMap` with `&mut self` methods, not a thread-safe store. The session uses it on the one thread that owns the backend.

**Code Reference**: [`crates/ferros-core/src/breakpoints/mod.rs`](../crates/ferros-core/src/breakpoints/mod.rs) and [`crates/ferros-core/src/session/breakpoints.rs`](../crates/ferros-core/src/session/breakpoints.rs)

#### Symbol Resolution

The `symbols` module provides symbol resolution, DWARF parsing, and type introspection. It uses the `gimli` crate to parse DWARF debugging information.

**Key Components**:
- **`SymbolCache`**: Caches symbol information for binary images
- **`Symbolication`**: Resolves addresses to function names and source locations
- **`TypeTable`** (`values/types/`, crate-internal): Resolves DWARF types per image through `BinaryImage::types` (see [Value Inspection](#value-inspection))
- **`BinaryImage`**: Represents a loaded binary and its DWARF sections. It holds an opaque extension slot where `values` keeps the image's type table and static index, so `symbols` never names `values` (#525)

**Code Reference**: [`crates/ferros-core/src/symbols/mod.rs`](../crates/ferros-core/src/symbols/mod.rs)

On macOS, `ferros_macos::MachOFormat` (the session's `ObjectFormat`; `ferros-core` only
consumes the DWARF bytes it returns) discovers debug information in this order: embedded DWARF, an adjacent
`<executable>.dSYM` with matching UUID and architecture, a validated UUID/architecture
cache entry, then `dsymutil`. Companion member names are not used as identity.
Generated DWARF is validated before an atomic cache publication, with a 30-second
per-tool deadline and cleanup on failure. The cache defaults to
`$XDG_CACHE_HOME/ferros/debuginfo`, or `$HOME/.cache/ferros/debuginfo`, falling back to
the temporary directory when neither variable is set. `ferros_macos::DebugInfoOptions` configures
these locations, tool selection (including disabling it), and the deadline through
`MachOFormat::with_debug_info_options`, passed to `SymbolCache::new`, `Session::new` or
`Session::with_object_format`.

`Session::symbolicate` returns `DebuggerError::NoDebugInfo` for a mapped image without
usable debug information, with `split-debuginfo` and `dsymutil` remedies. Stack traces
remain best effort and can return raw frames. Debug-map object files must still exist
for `dsymutil` to succeed on an unpacked Cargo build; Ferros does not parse them itself.

The macOS backend reads `TASK_DYLD_INFO` and the stopped target's dyld image array.
Before dyld initializes that array at the initial suspended launch stop, it locates
only the main executable's mapped header so pre-execution breakpoints still work.
Session combines loader header addresses with executable segment metadata for checked
runtime/file virtual-address conversions, excludes `__PAGEZERO` and segment gaps, and
prunes unloaded images on refresh. External DWARF never supplies runtime layout or
`__eh_frame`. Images present only in the system shared cache can be enumerated without
loading their debug information; system-library debug symbols remain out of scope.


#### Value Inspection

The `values` module reads and renders the values in a stopped frame. Everything it reads
comes from DWARF bytes the session's `ObjectFormat` returns and from target memory and
registers read through the `Backend`. It never runs target code.

- **Scope walk** ([`values/scope.rs`](../crates/ferros-core/src/values/scope.rs)):
  `frame_variables` finds the parameters and locals visible at a logical frame's lookup
  address. An inline frame sees only its inlined subroutine's scope; a physical frame
  sees its subprogram's, and each lexical block counts only when its ranges contain the PC.
- **Location evaluation** ([`values/location.rs`](../crates/ferros-core/src/values/location.rs)):
  evaluates each variable's DWARF location expression or location list against the
  frame's `FrameRegisters` (the registers and canonical frame address that
  `Session::stack_trace_with_registers` recovered for that frame) and target memory. A
  value it cannot read carries an `Unavailable` reason (optimized out, a register not
  saved in this frame, frame base unknown, unsupported DWARF location, a read over the
  1 MiB raw limit, and so on), which prints as `<unavailable: reason>`. An unrecovered
  AArch64 register is named (`register x0 not saved in this frame`); a DWARF number this
  engine does not name stays numeric (`DWARF register N not saved in this frame`).
- **Type layer** ([`values/types/`](../crates/ferros-core/src/values/types/mod.rs)):
  one `TypeTable` per image, built on the first call to `BinaryImage::types` (defined in
  `values`, kept in the image's extension slot and dropped with the image). Building it
  indexes type names and Rust vtable locations; types are resolved lazily by DIE offset or
  qualified Rust name into an arena of `TypeId`s, each once, so recursive types form a
  finite graph. It records each unit's Rust release from its producer string.
- **Formatting** ([`values/format.rs`](../crates/ferros-core/src/values/format.rs)):
  `ValueFormatter` renders a typed value with depth and element limits (`FormatOptions`,
  default depth 8 and 16 elements) and a node budget, reading memory behind pointers as it
  goes. Unmatched types use the generic struct, tuple, array and pointer rendering.
- **Pretty-printers** ([`values/pretty/`](../crates/ferros-core/src/values/pretty/mod.rs)):
  the `PrettyPrinter` trait and the `PRINTERS` list, tried in order. They cover enums
  (explicit tags and niches, including `Option` and `Result`), strings and C/OS strings,
  slices, `Vec` and other collections, `HashMap` and `BTreeMap`, `Rc`/`Arc`/`Weak`, cells,
  locks and atomics, std newtypes, and trait objects resolved through their vtable to the
  concrete type.
- **Release window** ([`values/release.rs`](../crates/ferros-core/src/values/release.rs)):
  printers that read private standard library layouts keep one layout probe per change,
  only for releases from `OLDEST_SUPPORTED` (about one year back) to the newest stable. A
  standard library value from a unit an older rustc compiled shows its raw fields and a
  note naming that release instead of a possibly wrong pretty form.
- **Paths** ([`values/path/`](../crates/ferros-core/src/values/path/mod.rs)): parses
  `print <path>` (fields, `.0`, enum variant fields, `[n]` and map-key indexes, `*`,
  parentheses, qualified static names) and evaluates it to a typed place, from memory
  where it can, so paths into large values work. Lookup compares target bytes and is
  bounded (map entries scanned, hash control bytes, key size).
- **Statics** ([`values/statics.rs`](../crates/ferros-core/src/values/statics.rs)):
  indexes an image's fixed-address variables (not thread-locals) under qualified names,
  impl statics by their demangled linkage name. Values are read at the loaded address,
  so they follow the image's load slide.
- **Value tree** ([`values/tree.rs`](../crates/ferros-core/src/values/tree.rs)): a
  `ValueNode` (name, type name, the `print` summary, children) for a value, with each
  printer's `PrettyPrinter::children` saying what a std value expands to. Children are
  listed a page at a time (at most `MAX_PAGE`); map pages count the entries before the
  page instead of reading them, and a page past a walk's budget is an error, not a short
  page. [`session/value_tree.rs`](../crates/ferros-core/src/session/value_tree.rs) has
  `variable_node`, `static_node`, `path_node` and `expand_value`, and the per-stop table
  of `ValueHandle`s, emptied at each stop and when the process ends.

`Session` ties these together: `frame_variables`, `selected_frame_variables`,
`format_variable`, `format_variables`, and `format_path` in
[`session/variables.rs`](../crates/ferros-core/src/session/variables.rs), and `statics`
and `static_variable` in [`session/statics.rs`](../crates/ferros-core/src/session/statics.rs).
Frame selection ([`session/frames.rs`](../crates/ferros-core/src/session/frames.rs):
`select_frame`, back to frame 0 after each stop, resume and thread switch, and
`select_frame_at`, which the controller calls on each stop it publishes to select the frame
the stop's position names, behind any callees inlined in front of it) picks the frame they read.
The REPL's `frame`, `up`, `down`, `locals`, `print` and `globals` commands
(`crates/ferros/src/repl/commands/frame.rs`, `values.rs`, `globals.rs`) only call these;
[`walkthrough.md`](walkthrough.md) shows them on a real program.

#### Type System

The `types` module defines core types used throughout Ferros:

- **`ProcessId`**: Process identifier (newtype wrapper)
- **`ThreadId`**: Thread identifier (platform-specific)
- **`Address`**: Memory address (newtype wrapper)
- **`Registers`**: CPU register state
- **`StackFrame`**: Stack frame information
- **`MemoryRegion`**: Memory region (segment) information
- **`Architecture`**: CPU architecture (ARM64, x86_64, etc.)

**Code Reference**: [`crates/ferros-core/src/types/mod.rs`](../crates/ferros-core/src/types/mod.rs)

#### Platform Implementation (macOS)

The `ferros-macos` crate implements `Backend` using macOS process and Mach APIs. `MacOSBackend` is its public backend type. `Backend::images` delegates to `crates/ferros-macos/src/images.rs`.

---

### ferros-ui

**Location**: [`crates/ferros-ui/`](../crates/ferros-ui/)

The `ferros-ui` crate provides a Terminal User Interface (TUI) built with `ratatui`. It provides an interactive debugging experience with multiple views.

#### Module Structure

```
ferros-ui/src/
├── lib.rs        # Public API
├── app.rs        # Application state and logic
├── tui.rs        # TUI initialization and event loop
├── ui.rs         # UI rendering
├── widgets.rs    # Custom widgets
└── event.rs      # Event handling
```

#### Application State

The `App` struct in [`crates/ferros-ui/src/app.rs`](../crates/ferros-ui/src/app.rs) manages the application state:

- **Debugger instance**: the parked TUI still holds the old `Debugger` trait object; it has not been ported to `Session` and is excluded from the workspace
- **View modes**: Overview, Registers, Threads, Memory Regions, Output
- **Table states**: For navigating registers, threads, memory regions
- **Process output**: Captured stdout/stderr from launched processes
- **Stop events**: a log of the removed `DebuggerEvent` values; porting the TUI means consuming controller events instead

**Code Reference**: [`crates/ferros-ui/src/app.rs`](../crates/ferros-ui/src/app.rs)

#### View Modes

The TUI supports multiple view modes:

1. **Overview**: General debugger information and status
2. **Registers**: CPU register values
3. **Threads**: List of threads in the process
4. **Memory Regions**: Memory map of the process
5. **Output**: Process stdout/stderr output

**Code Reference**: [`crates/ferros-ui/src/app.rs`](../crates/ferros-ui/src/app.rs)

#### Event Loop

The TUI event loop in [`crates/ferros-ui/src/tui.rs`](../crates/ferros-ui/src/tui.rs) handles:

- **Keyboard input**: User commands (suspend, resume, navigate, quit)
- **Terminal rendering**: Updates the display on each tick
- **Background tasks**: Reading process output and forwarding the removed `DebuggerEvent` values
- **Cleanup**: Detaching from process and restoring terminal state

**Key Features**:
- Async event handling with Tokio
- Non-blocking process output reading
- Debugger event forwarding
- Graceful shutdown with cleanup

**Code Reference**: [`crates/ferros-ui/src/tui.rs:70-172`](../crates/ferros-ui/src/tui.rs#L70-L172)

#### Keyboard Commands

- **`q`/`Esc`**: Quit
- **`1-5`**: Switch view modes
- **`s`**: Suspend process
- **`r`**: Resume process
- **`↑`/`↓`**: Navigate tables
- **`Ctrl+A`**: Attach to process (future)

**Code Reference**: [`crates/ferros-ui/src/app.rs:175-236`](../crates/ferros-ui/src/app.rs#L175-L236)

---

### ferros-controller

**Location**: [`crates/ferros-controller/`](../crates/ferros-controller/)

Front ends do not hold a `Session`. They hold a `Controller`: a handle to a worker thread that owns the session, serves typed requests (launch, attach, resume, step, interrupt, breakpoint edits, inspection) and publishes stops, exits and captured output as events. It depends on `ferros-core` only and is held to core's boundary rules (no OS, no object-file format, no `unsafe`). The traits a platform implements to capture a launched program's output (`StdioCapture`, `StreamProbe`) live in `ferros-core`'s `backend`, so `ferros-macos` does not depend on this crate. `ferros`, `ferros-protocol` and `ferros-tests` do.

**Code Reference**: [`crates/ferros-controller/src/lib.rs`](../crates/ferros-controller/src/lib.rs); file map in [`crates/ferros-controller/AGENTS.md`](../crates/ferros-controller/AGENTS.md)

---

### ferros-protocol

**Location**: [`crates/ferros-protocol/`](../crates/ferros-protocol/)

The `ferros-protocol` crate holds JSON contract v1: OS-neutral serde types for request, response, event and error envelopes (each tagged `"version": 1`), the `stop` object built from `StopEvent`, the `error` object with stable `snake_case` codes mapped from `DebuggerError`, and the breakpoint, frame, variable and other payloads, with `From` conversions from `ferros-core` and controller types. It depends only on `ferros-core`, `serde` and `serde_json`. Golden JSON unit tests pin every field name. The CLI emits these messages with `--json` alongside `--batch` or `--command` (#456), as interactive JSON-lines with `--json` alone, and inside JSON-RPC 2.0 envelopes from `ferros rpc` (#457). Its `dap` module holds the hand-written Debug Adapter Protocol types that `ferros dap` speaks (a separate protocol with its own framing and camelCase field names).

**Code Reference**: [`crates/ferros-protocol/src/lib.rs`](../crates/ferros-protocol/src/lib.rs)

**Design Reference**: [`docs/design/interface-layer.md`](design/interface-layer.md)

---

### ferros-mir

**Location**: [`crates/ferros-mir/`](../crates/ferros-mir/)

The `ferros-mir` crate is currently a placeholder for MIR (Mid-level Intermediate Representation) integration. This will enable debugging at the Rust compiler's intermediate representation level.

**Future Design**:
- MIR block visualization
- Symbolic execution of MIR
- Type and lifetime introspection
- Integration with `rustc` internals

**Code Reference**: [`crates/ferros-mir/src/lib.rs`](../crates/ferros-mir/src/lib.rs)

---

### ferros-utils

**Location**: [`crates/ferros-utils/`](../crates/ferros-utils/)

The `ferros-utils` crate provides shared utilities used across the workspace, primarily logging infrastructure.

#### Logging Module

The logging module in [`crates/ferros-utils/src/logging.rs`](../crates/ferros-utils/src/logging.rs) provides structured logging using `tracing`:

**Features**:
- Multiple output formats (pretty, JSON)
- Environment variable configuration (`RUST_LOG`, `FERROS_LOG_FORMAT`)
- File and console logging
- File-only logging for the CLI and the TUI (keeps stdout deterministic)

**The CLI session**: `ferros launch` and `ferros attach` call `start_file_logging`, which opens `--log-file`, else `FERROS_LOG_FILE`, else `YYYY-MM-DD-ferros-<pid>.log` in `log_directory()`, and returns a `LoggingSession`. The session owns the background worker that writes the file; `main` holds it until it returns, so the records written just before exit reach the file. Dropping the session flushes within a bound (about 100 ms to queue the shutdown, then up to about one second to drain); a worker still behind after that is abandoned, so exit never hangs on the log file.

**The log directory**: `log_directory()` is `~/.ferros` when `HOME` is set and not empty, otherwise the OS temporary directory, always made absolute (an empty `TMPDIR` means `/tmp`, a relative one is joined onto the working directory). The logger opens exactly that path, and `ferros find-logs` prints its raw OS bytes, so the printed directory is the one the logger opened.

**Key Functions**:
- `start_file_logging()`: File-only logging for a CLI session; returns the `LoggingSession` to hold until exit
- `log_directory()`: The directory every file logger opens (what `ferros find-logs` prints)
- `init_logging()`: Initialize with environment variables
- `init_logging_with_level()`: Initialize with explicit level/format
- `init_logging_for_tui()`, `init_logging_to_file()`: File-only logging written synchronously, for callers that cannot hold a session; nothing needs flushing at exit

Every initializer installs the tracing subscriber first and the `log` bridge second; an already installed `log` logger keeps the `log` records and tracing still works.

**Code Reference**: [`crates/ferros-utils/src/logging.rs`](../crates/ferros-utils/src/logging.rs)

---

## Data Flow

### Launching a Process

1. **User invokes**: `ferros launch ./target/debug/my_program`
2. **CLI parses command**: [`crates/ferros/src/main.rs`](../crates/ferros/src/main.rs)
3. **Create session**: `create_session()` pairs the platform backend with its object format (`Session::new`)
4. **Launch process**: `session.launch()` spawns process in suspended state
5. **Run commands**: the REPL drives the session (`continue`, `break`, `registers`, ...) until `quit` or the end of input
6. **End**: a launched process is killed with `session.kill()`; an attached one is released with `session.detach()`, which resumes it (only DAP `disconnect` with `suspendDebuggee` uses `session.detach_with(DetachMode::LeaveSuspended)`)

### Attaching to a Process

1. **User invokes**: `ferros attach <pid>`
2. **CLI parses command**: [`crates/ferros/src/main.rs`](../crates/ferros/src/main.rs)
3. **Create session**: `create_session()` supplies the platform mechanism and object format
4. **Attach to process**: `session.attach(pid)` asks the backend to stop the process. On macOS that takes a Mach task port. There is no Linux backend.
5. **Run commands & detach**: the REPL drives the session; at `quit` or the end of input `session.detach()` releases the process, which keeps running

### Reading Registers

1. **User or UI requests registers**: via `session.read_registers()`
2. **Session delegates**: reads register state for the selected or target thread via `Backend::read_registers(thread)`
3. **Platform implementation**:
   - macOS: `thread_get_state()` with `ARM_THREAD_STATE64` (the x86_64 flavor is carried and untested)
   - Linux: no backend yet (see [ADR 0001](adr/0001-object-file-boundary.md))
4. **Return registers**: `Registers` struct with all CPU registers
5. **Session exposes**: `registers.pc`, general-purpose registers, floating-point and vector registers

### Breakpoint Flow

The path of `break <location>` in the REPL to its `stopped:` banner. Each step names the function where a breakpoint stops on that path. JSON-lines and `ferros rpc` run the same REPL commands (step 1); DAP `setBreakpoints` starts at step 2.

1. **Parse**: `parse_location` ([`repl/commands/breakpoints.rs`](../crates/ferros/src/repl/commands/breakpoints.rs)) turns the text into a `BreakpointLocation` (function, `file:line`, or address).
2. **Request**: `Controller::set_breakpoint` ([`handle.rs`](../crates/ferros-controller/src/handle.rs)) sends `Request::SetBreakpoint` to the controller's worker thread, which owns the `Session`.
3. **Resolve**: `Session::set_breakpoint` ([`session/breakpoints.rs`](../crates/ferros-core/src/session/breakpoints.rs)) records a logical breakpoint and calls `resolve_location` ([`session/location.rs`](../crates/ferros-core/src/session/location.rs)), which maps the location to sites (addresses) in the main executable and in every loaded library with debug info (a library's site names it; libraries loaded after the location is resolved are #599).
4. **Install**: `insert_sites` calls `add_software_breakpoint` per site: it reads the original instruction with `Backend::read_memory`, writes `Arch::trap_instruction` with `Backend::write_memory`, and stores the original bytes in the `BreakpointStore`. `Session::add_breakpoint(BreakpointRequest::Software { address })` is the raw-address entry to the same function.
5. **Wait**: on `continue`, the worker resumes the target and waits in `Session::wait`, called from `Worker::wait_slice` ([`worker.rs`](../crates/ferros-controller/src/worker.rs)).
6. **Trap**: the target executes the trap. On macOS the kernel sends an `EXC_BREAKPOINT` message to the backend's exception thread, where `hold_exception` ([`exception/stops.rs`](../crates/ferros-macos/src/exception/stops.rs)) reads the pc and builds `StopEvent::Breakpoint { thread, pc }`; every thread is stopped. `Session::wait` returns it and records the hit. Memory reads through `Session::read_memory` hide the trap bytes.
7. **Publish**: `Worker::publish_stop` sends `ControllerEvent::Stopped` to the front ends.
8. **Banner**: the REPL's `describe_stop` and `with_position` ([`repl/output.rs`](../crates/ferros/src/repl/output.rs)) print `stopped: breakpoint <id> at <pc>`, the function and `file:line`, and the source line.
9. **Step over on resume**: `Session::resume` coordinates serial step-over (`stepping.rs`), restoring the original bytes, executing one instruction via hardware single-step while keeping other threads suspended, re-arming the trap, and resuming execution

---

## Platform Boundary

All operating-system code sits behind one trait. Three pieces of `ferros-core` define the boundary:

| Piece | Role | Where |
|-------|------|-------|
| `Backend` | Mechanism: control one process, read and write its registers and memory, list threads, regions and images, and report why it stopped (`StopEvent`). | [`crates/ferros-core/src/backend/`](../crates/ferros-core/src/backend/) |
| `Session` | Policy: the process state machine (not started, running, stopped, exited), thread selection, the software breakpoint table, stack traces and symbolication. It owns a `Box<dyn Backend>` and works with any backend. | [`crates/ferros-core/src/session/`](../crates/ferros-core/src/session/) |
| `Arch` | CPU knowledge that does not depend on the OS: trap bytes, which register is the pc, how to map the pc of a trap stop. | [`crates/ferros-core/src/arch/`](../crates/ferros-core/src/arch/) |

A backend never interprets what it is asked to do. Software breakpoints show the split: `Session` reads the original bytes with `Backend::read_memory`, writes `Arch::trap_instruction` with `Backend::write_memory`, and keeps the original bytes in its own table. The backend knows nothing about breakpoints; it reports a trap as `StopEvent::Breakpoint` with the raw pc, and `Session` maps that pc with `Arch::pc_after_trap` and counts the hit. The state machine and the full contract of every call are documented on the `Backend` trait and in the `session` module.

Two backends exist:

- `ferros_macos::MacOSBackend` in [`crates/ferros-macos/`](../crates/ferros-macos/) uses Mach process control (`task_for_pid`, thread state, `mach_vm` memory calls, Mach exception ports) and `posix_spawn`. `Backend::images` delegates to `src/images.rs`, which reads the stopped target's dyld image list (every image dyld published, plus dyld itself). Before dyld has filled that list, the bootstrap stop reports the main executable so breakpoints can be planted. Hardware breakpoints and watchpoints are not part of `Backend` or `Session`; that code stays inside the macOS crate and is not verified.
- `MockBackend` in `ferros_core::backend::mock` is a scripted, in-memory backend. It is compiled for `ferros-core`'s own tests and, through the `test-util` feature, for other crates' tests. The `Session` unit tests run against it on any OS, including the Ubuntu CI job.

### Rules

1. `ferros-core` has no OS dependency (`mach2`, `libproc`, `libc`, a platform crate), no OS `cfg` (`cfg(target_os)`, `cfg(unix)`, `cfg(windows)`, `cfg(target_family)`, including `cfg!` and `cfg_attr`) and no `unsafe`. It declares `#![forbid(unsafe_code)]`.
2. `unsafe` is allowed only in a platform crate, for raw OS bindings.
3. The CLI names a platform crate in exactly one module, [`crates/ferros/src/platform.rs`](../crates/ferros/src/platform.rs). That module is also the only `cfg(target_os)` switch outside the platform and test crates.
4. `ferros-core` names no system library and no kernel signal-frame layout: they come from the platform's `runtime::TargetRuntime` ([#201](https://github.com/JamalLyons/ferros/issues/201)).
5. Engine behaviour is tested twice: against `MockBackend` in `ferros-core`, and against real fixture processes in `crates/ferros-tests`.

The rules are enforced by `just check-boundary` ([`scripts/check-boundary.sh`](../scripts/check-boundary.sh)), which CI runs on both the Ubuntu and the macOS runner, and by [`crates/ferros-tests/tests/platform_boundary.rs`](../crates/ferros-tests/tests/platform_boundary.rs). The same recipe runs [`crates/ferros-tests/tests/core_layers.rs`](../crates/ferros-tests/tests/core_layers.rs), which keeps `ferros-core`'s lowest modules below the DWARF layer: `types` names neither `objfile` nor `symbols`, and `objfile` does not name `symbols`.

### How to Add a Platform

1. Create a new crate, for example `crates/ferros-linux`, that depends on `ferros-core` and implements `Backend` for one type, `ferros_core::objfile::ObjectFormat` for its object-file format, and `ferros_core::runtime::TargetRuntime` for its system libraries and signal frames. `ObjectFormat::file_identity_reader` is where that crate reports the host's file identity, so a rewritten image is re-read when its size and modification time are unchanged. Follow the state machine and error rules documented on the trait: an illegal call returns `BackendError::InvalidState`, an error never changes the state, and memory is returned exactly as it is in the target. Gate the crate with `#![cfg(target_os = "...")]` so it compiles as an empty crate elsewhere, as `ferros-macos` does.
2. Add the crate as a target-specific dependency of `crates/ferros` and add one arm to the factory:

```rust
pub fn create_session() -> ferros_core::Result<Session>
{
    #[cfg(target_os = "macos")]
    {
        ferros_macos::new_session()
    }

    #[cfg(target_os = "linux")]
    {
        Ok(Session::new(Box::new(ferros_linux::LinuxBackend::new()?), ferros_linux::ElfFormat::shared())
            .with_runtime(ferros_linux::LinuxRuntime::shared()))
    }
    // ...
}
```

3. Add integration tests for the platform in `crates/ferros-tests` that debug the fixture programs through `Session`.

`Session`'s process-control policy (state machine, software breakpoints, stepping) works with any `Backend`, and its symbolication works with any `objfile::ObjectFormat`. Per [ADR 0001](adr/0001-object-file-boundary.md) ([#193](https://github.com/JamalLyons/ferros/issues/193)), the Mach-O implementor (headers, universal slices, symbol tables, compact unwind, dSYM discovery) is `ferros_macos::macho::MachOFormat`; `LoadedImage.build_id` holds up to 32 bytes, so an ELF build-id fits. DWARF stays in core. A new platform implements `Backend`, `ObjectFormat`, and `TargetRuntime` ([#201](https://github.com/JamalLyons/ferros/issues/201)); `ferros-core` names no system library and no kernel signal-frame layout. A Linux or Windows crate implements the trait for its own format and does not receive Mach-O code, and `ferros-core` does not receive ELF or PE. If the new platform needs something the `Backend` trait cannot express, extend the trait (and `MockBackend`) rather than reaching around it.

---

## Error Handling

Ferros uses structured error handling with `thiserror` for library errors and `anyhow` for application errors.

### Error Types

**Library Errors** (`ferros-core`): Use `thiserror` for structured error types
- `DebuggerError`: Enum of all possible debugger errors
- Each variant includes context and source errors

**Application Errors** (`ferros`, `ferros-ui`): Use `anyhow` for flexible error handling
- Context chains for debugging
- Easy error propagation

### Error Propagation

Errors are propagated using the `?` operator:

```rust
let regs = session.read_registers()?;
```

**Code Reference**: [`crates/ferros-core/src/error.rs`](../crates/ferros-core/src/error.rs)

---

## Future Architecture

### MIR Integration

The `ferros-mir` crate will integrate with Rust compiler internals to provide:
- MIR block visualization
- Symbolic execution
- Type and lifetime introspection
- Integration with `rustc_driver` or `rustc_private`

### Remote Debugging

`ferros-protocol` is a types-only crate: it defines the JSON contract v1 messages (and the DAP messages) and does no I/O. The Debug Adapter Protocol (DAP) server `ferros dap` is implemented over stdio, with an optional `--port` TCP listener (one client) for adapter debugging, covering lifecycle, breakpoints, execution control, `stackTrace`, `scopes` (`Locals`, `Statics`, `Registers`), paged `variables`, and `evaluate`. JSON-lines mode (`--json`, batch or interactive) and the JSON-RPC loop (`ferros rpc`) are implemented as [`docs/design/interface-layer.md`](design/interface-layer.md) describes; both use stdio, and a TCP transport for JSON-RPC is out of Phase 3 scope.

### Performance Optimizations

- Caching of symbol information
- Lazy loading of DWARF sections
- Efficient memory region enumeration
- Optimized breakpoint management

---

## Conclusion

Ferros is designed with a clear separation of concerns, allowing each component to be developed and tested independently. The `Backend` mechanism interface and `Session` policy engine support platform implementations behind a stable boundary.

For contributors, the key entry points are:
- **CLI**: [`crates/ferros/src/main.rs`](../crates/ferros/src/main.rs)
- **Core API**: [`crates/ferros-core/src/session/`](../crates/ferros-core/src/session/)
- **Platform Implementation**: [`crates/ferros-macos/src/`](../crates/ferros-macos/src/)
- **TUI**: [`crates/ferros-ui/src/app.rs`](../crates/ferros-ui/src/app.rs)

Each module is well-documented with Rustdoc comments, and the codebase follows Rust best practices for safety, performance, and maintainability.

