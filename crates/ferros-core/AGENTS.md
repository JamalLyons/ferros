# ferros-core map

Portable engine. Root [`AGENTS.md`](../../AGENTS.md) Conventions bind here (platform and format boundary, no `unsafe`); this file only says where things are. Module docs carry the contracts.

Open first: `src/session/mod.rs` (state-machine table), then `src/backend/mod.rs` (the `Backend` contract).

## Modules (`src/`)
- `session/`: `Session`, the policy engine. `lifecycle`, `breakpoints`, `stepping`, `line_stepping`, `location`, `stack`, `images`, `exits`: one row each in the root key-interfaces table. `frames`: the selected frame (`Session::select_frame`), reset to 0 on each stop. `variables`: `Session::frame_variables`, `format_variable`, `format_variables`, `format_path`. `statics`: `Session::statics` and `Session::static_variable` (see `values/` below).
  - `stack.rs`: stack traces and symbolication. `Session::stack_trace_with_registers` returns each frame's `FrameRegisters` and DWARF lookup address from the same unwind.
- `values/`: `scope.rs` discovers variables in a logical frame. `location.rs` evaluates DWARF locations using frame registers and target memory. `types.rs` resolves types lazily by DIE offset or qualified Rust name in the per-image `TypeTable` exposed by `BinaryImage::types`. `format.rs` renders values with depth and element limits, and `pretty/` registers type-specific printers (`mod.rs`: `PrettyPrinter`, `PRINTERS`; one file per family: `enums`, `strings`, `vec`, `collections`, `maps` with `maps/keys.rs`, `shared`, `sync`, `newtypes`, `dyn_trait`). `tree.rs` is the value tree (issue #450): `ValueNode` (name, type name, summary, children), `ValueHandle` and paged children, with each printer's `PrettyPrinter::children` saying what a std value expands to; `session/value_tree.rs` has `Session::variable_node`, `static_node`, `path_node` and `expand_value`, and the per-stop handle table. `release.rs` parses each unit's rustc release and holds `OLDEST_SUPPORTED`, the start of the one-year window whose std layouts the printers read; older values show raw fields and a note. `path.rs` parses `print <path>` (fields, `.0`, enum variant fields, `[n]` with Rust integer literals, `*`, parentheses) and evaluates it to a typed place, following smart pointers (`Rc`, `Arc`, `Weak`, `Pin`, cells, `Cow`) and indexing `VecDeque`s, strings and raw slices. In `session/variables.rs`, `Session::frame_variables` and `Session::selected_frame_variables` read arguments and locals, `Session::format_variables` supplies formatted text to `locals`, `Session::format_variable` formats a single variable (used by `globals` and bare-name fallbacks), and `Session::format_path` renders the value a path selects. `statics.rs` indexes an image's statics (fixed-address variables, not thread-locals) under qualified names; `session/statics.rs` has `Session::statics` for `globals` and `Session::static_variable`, which `print` falls back to when no local has the name.
- `session/tests.rs` + `session/tests/<area>.rs`: `Session` unit tests on `MockBackend`. Shared helpers live in `tests.rs`.
- `controller/`: `Controller`, the front-end handle (issue #451). `mod.rs`: `Request`/`Response`/`ControllerEvent`, `Target`, `ResumeMode`, `ControllerOptions` (signals `continue` does not pass back, as data; `max_queued_output_bytes`), the handle and `Interrupter`. `events.rs`: bounded event queue (issue #466): coalesces same-stream `Output` chunks, drops oldest output past the byte cap, never drops or reorders lifecycle events. `inspect.rs`: payloads and serving code of the typed inspection requests (breakpoints, threads, frames, registers, memory, images, locals/globals/print, stop details; issue #465), and the explicit-thread stack, register and value-tree requests DAP uses (issue #460). `stdio.rs`: captured program output (issue #453): the `StdioCapture` and `StreamProbe` traits the platform implements, reader threads, `Output` events settled before `Stopped` and drained before `Exited`. `worker.rs`: the thread that owns the `Session`, serves requests and waits in slices while the program runs. `breakpoints.rs`: breakpoint add/remove/enable/disable while the target runs (interrupt, apply, resume; issue #452). `with_session` exists only with `test-util`. Tests: `ferros-tests/tests/backend_mock/controller.rs`, `ferros-tests/tests/backend_mock/live_breakpoints.rs`, `ferros-tests/tests/native/stdio_capture.rs`, `ferros-tests/tests/native/live_breakpoints.rs`.
- `backend/`: `Backend` trait (`mod.rs`), `StopEvent`/`LaunchSpec`/`ResumeRequest` (`types.rs`), `BackendError` (`error.rs`), `MockBackend` (`mock.rs`, `test-util`).
- `objfile/`: `ObjectFormat`, the format-neutral image trait (ADR 0001). `contents.rs`: what a format reads. `mock.rs`: `MockObjectFormat`.
- `runtime/`: `TargetRuntime` (non-local exits, signal-frame state, system mutex lock state). `mock.rs`: `MockRuntime`.
- `symbols/`: DWARF and symbol work.
  - `image.rs`: `BinaryImage`, sections and segment mapping read through `ObjectFormat`.
  - `cache.rs`: per-session symbol cache, address symbolication.
  - `lines.rs`: line tables, `file:line` to addresses and back.
  - `functions.rs`: function name to entry and post-prologue address.
  - `unwind.rs`: stack walk (CFI, unwind hints, frame-pointer chain).
  - `demangle.rs`: Rust/C++ demangling. `load_inputs.rs`: retry stamps for failed loads.
- `arch/`: instruction-set knowledge. `arm64.rs`, `arm64_frame.rs` (prologue/epilogue analysis for `unwind.rs`), `x86_64.rs` (placeholder).
- `breakpoints/`: breakpoint and watchpoint bookkeeping; `builder.rs`.
- `types/`: `Address`, build identity, process/thread, registers, stack frames, symbols.
- `error.rs`: `DebuggerError`.

## Fast loop
```sh
cargo nextest run -p ferros-core session::tests::   # Session unit tests
cargo nextest run -p ferros-core symbols::lines::   # one module
just test-crate ferros-core                         # whole crate and its doctests, any OS
```
Engine behaviour still needs an integration test in `crates/ferros-tests` (root Rule).
