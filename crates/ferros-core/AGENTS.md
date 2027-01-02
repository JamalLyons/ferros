# ferros-core map

Portable engine. Root [`AGENTS.md`](../../AGENTS.md) Conventions bind here (platform and format boundary, no `unsafe`); this file only says where each file is. Module docs carry the contracts.

Open first: `src/session/mod.rs` (`Session`), then `src/backend/mod.rs` (`Backend`).

## Contracts that are easy to miss
- `RecordingBackend` writes JSONL traces: the CLI enables it with `FERROS_RECORD_TRACE=<path>`, and a failing harness test saves one. `ReplayBackend` replays a trace on any OS.
- `objfile::same_build`: two distinct known ids are a new build; `Unknown` is no evidence; `Absent` never matches.
- `TargetRuntime` supplies non-local exits, signal saved state and mutex lock state. Without one, nothing is trapped.
- `AsyncRuntime`: a program with no known executor linked gives an empty task list with a diagnostic, not an error.
- `Session::wait` returns every stop as a `StopEvent`, except signals passed on without a stop (`Session::set_signal_pass`).

## `src/`
- `error.rs`: `DebuggerError`, `BackendError` (public as `backend::BackendError`), and `SourceLookupError` (public as `symbols::SourceLookupError`); both kept here so `error` names no module above it.
- `lib.rs`: module list, root re-exports, `spi` (the traits a platform crate implements: `Backend`, `ObjectFormat`, `TargetRuntime`, `Arch`, `StdioCapture`; not re-exported at the root), and `test_util` (`test-util` only): the type table, value formatter, printer trait, release window and stack unwinder that tests in other crates drive directly. `symbols/` and `values/` export only their `mod.rs` re-exports; their files are crate-internal.

## `src/session/`
- `mod.rs`: `Session` and the process state machine.
- `lifecycle.rs`: `launch`, `attach`, `detach`, `resume`, `kill`, `wait`.
- `breakpoints.rs`: logical breakpoints (file, function, address) and the software-breakpoint table.
- `disassemble.rs`: `Session::disassemble`: decoded instructions with `symbol + offset` and source lines, breakpoint traps masked.
- `conditions.rs`: judging a breakpoint hit: hit conditions, value conditions and logpoints (`LogpointMessage`).
- `stepping.rs`: step-over of software breakpoints and hardware breakpoint sites.
- `line_stepping.rs`: source-line step over, into, and out.
- `step_closures.rs`: `step_into`'s traps on the starting function's closures while it runs over a call.
- `inline_exit.rs`: `step_out`: the return address that leaves a frame, and when an inlined frame has been left.
- `listing.rs`: `Session::source_files` and `Session::functions`: paged, filtered listing across searched images.
- `location.rs`: `BreakpointLocation` to sites in the main executable and loaded libraries with debug info.
- `stack.rs`: `Session::stack_trace_with_registers`.
- `frames.rs`: selected frame (`Session::select_frame`, `Session::select_frame_at`).
- `variables.rs`: `Session::frame_variables` and `Session::selected_frame_variables`; `Session::no_variable_info` (why a frame has none to list).
- `unverified_compiler.rs`: `Session::take_unverified_compiler`: a loaded image built by a Rust release newer than `NEWEST_VERIFIED`.
- `statics.rs`: `Session::statics` and `Session::static_variable`.
- `images.rs`: `Backend::images` into the symbol cache (`types::same_build`).
- `image_loads.rs`: dynamic loader image-load hook and pending breakpoint re-resolution.
- `exits.rs`: non-local exits for step-out (`TargetRuntime`).
- `passed_signals.rs`: signals passed on without a stop (`Session::set_signal_pass`): taking the stop, delivering the signal, running on.
- `stale_traps.rs`: late breakpoint stops of traps the session removed: dropping them in `backend_wait` and letting the interrupted run go on (issue #1498).
- `arrivals.rs`: which threads at a breakpoint have hit it and are stepped over it, and which another stop left there before the trap ran, so that they still hit it (issue #1515).
- `late_steps.rs`: late completions of instruction steps another stop ended: dropping them in `backend_wait` the same way (issue #1514).
- `replaced_program.rs`: the process replaced its program (`StopEvent::Exec`): forgetting the old one without writing to the new one, also in the middle of a step.
- `panics.rs`: break-on-panic traps, payload decoding, and user-frame origin (`TargetRuntime`).
- `error_returns.rs`: `catch err` (`Session::set_error_catch`): traps on every copy of `Result::from_residual`, which `?` calls for an `Err`; the stop, the error's value and the program's frame it is from; whether the program's own code is optimized (`Session::is_own_code_optimized`).
- `error_catch.rs`: the types of the setting (`ErrorCatchMode`) and of what is told about it (`ErrorCatchStatus`, `ErrorRecording`, `OwnCode`), for the current program and for the recording.
- `error_chains.rs`: what `ErrorCatchMode::Record` keeps (`Session::error_chains`): which `?` goes on with an earlier one, by frame and by what the code proves.
- `error_paths.rs`: what the code proves about an error's way: whether the `Err` a call returned is the one a `?` passes on, and whether two places are one `?`.
- `value_tree.rs`: `Session::variable_node`, `path_node`, `expand_value`.
- `async_frames.rs`: `Session::async_frames` (and the place-based `async_frames_at`) and `AsyncFrame`: a future's logical async call chain as frame metadata (function, `CoroutineState`, `.await` file and line, address); `Session::async_frame_variables` reads a frame's locals, upvars and awaitee on demand.
- `async_stepping.rs`: await-aware continuation traps for `line_stepping` (`next`, `step`, `finish`) across `.await` suspension points, filtered by coroutine pointer across OS worker threads and concurrent tasks.
- `async_tasks.rs`: `Session::async_tasks` (an async runtime's live tasks) and `Session::async_backtrace` (a task's async call chain by id), both cached per stop in `AsyncCache`; answers `async_rt::Target` for the runtimes.
- `hardware_breakpoints.rs`: hardware execution breakpoints (`Session::set_hardware_breakpoint`): programming the debug registers, slot checks, and clearing them for a step-over.
- `watchpoints.rs`: hardware watchpoints (`Session::set_watchpoint`), and stepping a thread over the access a watchpoint stop reports.
- `tests.rs`: shared `Session` unit-test helpers on `MockBackend`.
- `tests/breakpoints.rs`: breakpoint unit tests.
- `tests/frames.rs`: selected-frame unit tests.
- `tests/lifecycle.rs`: lifecycle unit tests.
- `tests/logical.rs`: logical-breakpoint unit tests.
- `tests/passthrough.rs`: register and memory passthrough unit tests.
- `tests/process_control.rs`: process-control unit tests.
- `tests/replaced_program.rs`: `StopEvent::Exec` unit tests.
- `tests/resume_wait.rs`: resume and wait unit tests.
- `tests/stack.rs`: stack unit tests.
- `tests/stepping.rs`: stepping unit tests.
- `tests/symbol_tables.rs`: symbol-table unit tests.

## `src/values/`
- `mod.rs`: value-reading module root; `ImageValues`, the per-image types and statics kept in `BinaryImage`'s extension slot.
- `scope.rs`: DWARF scopes for a logical frame.
- `location.rs`: storage locations from frame registers and target memory.
- `types/mod.rs`: `TypeTable` storage and per-image types (`BinaryImage::types`, defined here, not in `symbols`).
- `types/model.rs`: DWARF type model (`Type`, `TypeKind`, `Composite`, `RustEnum`).
- `types/display.rs`: Rust-source-style display names (`format_rust_type_name`, `format_rust_type_names`, `rust_type_name`, `rust_type_names`, `display_type_name`) with default-parameter elision and collision fallback.
- `types/resolve.rs`: lazy DWARF type resolution into `TypeTable`.
- `types/definitions.rs`: which definition a name means when several types share it (`sole_type_named`).
- `types/methods.rs`: which type a method belongs to, from its own debug info (`self_type`), or from a function made for that type (`type_of_symbol`).
- `types/mangled.rs`: what a mangled name proves: the type arguments of a function (`argument_for`), items declared in functions, and which crates are the standard library (`Library`).
- `types/inhabited.rs`: which types can have no value (`is_uninhabited`), and so which variants an enum cannot be in (`is_impossible_variant`).
- `types/dwarf.rs`: DWARF unit indexing, derived type metadata, and attribute helpers.
- `format.rs`: text for `locals`, `print`, and `globals` (`ferros/src/repl/commands/`).
- `tree.rs`: value-tree nodes and paged children.
- `statics.rs`: static index (fixed-address variables, not thread-locals) and `BinaryImage::statics`.
- `path/mod.rs`: parsed `print <path>` (`Path`, `PathError`).
- `condition.rs`: breakpoint value conditions (`ValueCondition`, `CompareOp`) and logpoint templates (`LogMessage`).
- `path/parse.rs`: path grammar and parser.
- `path/eval.rs`: path evaluation against a stopped program.
- `release.rs`: rustc release window for std layouts (`OLDEST_SUPPORTED`, `NEWEST_VERIFIED`).
- `pretty/mod.rs`: `PrettyPrinter` and `PRINTERS`.
- `pretty/enums.rs`: enum printers.
- `pretty/strings.rs`: string printers.
- `pretty/vec.rs`: `Vec` printers.
- `pretty/collections.rs`: ring, list, and heap printers.
- `pretty/maps.rs`: map printers.
- `pretty/maps/keys.rs`: map-key printers.
- `pretty/shared.rs`: `Rc`, `Arc`, and `Weak` printers.
- `pretty/sync.rs`: lock, cell, atomic, and `Pin` printers.
- `pretty/newtypes.rs`: newtype printers.
- `pretty/dyn_trait.rs`: `dyn` trait printers.
- `pretty/futures.rs`: coroutine (`async fn`, `async` block) state printer, `CoroutineState`, and `coroutine_chain` (the awaited coroutines `Session::async_frames` reports).

## `src/async_rt/`
Sits above `values` and below `session`: a runtime reads the stopped program through the crate-internal `Target` trait, which `session/async_tasks.rs` implements.
- `mod.rs`: `AsyncRuntime` (one executor's task layout), `RUNTIMES`, `AsyncTasks`, `AsyncTask`, `AsyncTaskState`, `TaskFuture`, `TaskTarget`.
- `tokio.rs`: `Tokio`: stable Tokio 1.23+ tasks from `OwnedTasks` and `LocalOwnedTasks` lists found through runtime frames' variables, read with DWARF offsets.
- `tokio_unstable.rs`: `SpawnLayout`: a task's spawn location when Tokio was built with `--cfg tokio_unstable` (none on stable Tokio; Tokio keeps no task name in task memory).

## `src/backend/`
- `mod.rs`: `Backend` trait.
- `types.rs`: `StopEvent`, `LaunchSpec`, `LoadedImage`, `ResumeRequest`.
- `capture.rs`: `StdioCapture`, `StreamProbe`, `CapturedStream`, `CaptureEndpoints`: the per-launch output endpoints a platform makes for `ferros-controller`.
- `mock/mod.rs`: `MockBackend`, `MockState`, `MockRegisters`, `arm64_registers` (`test-util`).
- `mock/calls.rs`: `MockCall`, `MockCallKind`.
- `mock/memory.rs`: mock memory map and byte read/write helpers.
- `mock/script.rs`: `MockStop`, scripted stop effects, races, interrupts, and injected failures.
- `mock/backend.rs`: `Backend` implementation for `MockBackend`.
- `mock/tests.rs`: `MockBackend` unit tests.
- `record/mod.rs`: `RecordingBackend<B: Backend>` (`record` feature, enabled by `test-util`), writes every call and `StopEvent` to versioned JSONL.
- `record/replay.rs`: `ReplayBackend` (answers calls from a parsed `Trace`, fails on divergence), `ReplayHandle`, `ReplayError`, `ReplayDivergence`.
- `record/schema/mod.rs`: `TRACE_FORMAT_VERSION`, `TraceLine`, `TraceHeader`, `TraceRecord`, `BackendCall`, `TraceResult`, `BackendOutcome`, hex helpers.
- `record/schema/arch.rs`: serializable architecture, register, and duration trace types.
- `record/schema/process.rs`: serializable launch, resume, memory-region, and image trace types.
- `record/schema/stop.rs`: serializable stop-event and backend-error trace types.

## `src/objfile/`
- `mod.rs`: `ObjectFormat` (ADR 0001).
- `contents.rs`: bytes a format reads (layout, build id, symbols, DWARF, CFI, unwind hints).
- `mapping.rs`: `ImageMapping` and `ImageSegment` (file to runtime addresses).
- `load_inputs.rs`: `LoadInputs`, retry stamps for failed loads.
- `mock.rs`: `MockObjectFormat` (`test-util`).

## `src/runtime/`
- `mod.rs`: `TargetRuntime`, and `MemoryAccess` (the unwinder's memory reader). Set with `Session::with_runtime`; without one nothing is trapped.
- `mock.rs`: `MockRuntime` (`test-util`).

## `src/symbols/`
- `mod.rs`: DWARF and symbol module root.
- `image.rs`: `BinaryImage` through `ObjectFormat`, and its opaque extension slot (`BinaryImage::extension`). `symbols` never names `values` (`tests/core_layers.rs`).
- `cache.rs`: per-session symbol cache and address symbolication.
- `lines.rs`: line tables (`file:line` to addresses and back), and `unit_file_path` (a `DW_AT_decl_file` index to a path).
- `source_map.rs`: local names of recorded source paths: `..` resolved by the file system (`SourcePaths::resolved`), and the files of paths a build replaced (`SourceMap`, `SourceMapFinder`, `MissingSource`), applied by `lines.rs`, `image.rs` and `values/types/resolve.rs`.
- `full_names.rs`: the path of a function that debug info names without one (line tables only), from the linker's symbols.
- `functions.rs`: function name to entry and post-prologue address.
- `listing.rs`: `SourceFile` and `FunctionSymbol`: one image's source files and functions with line information.
- `frames.rs`: compilation unit and logical frames for a lookup.
- `unwind/mod.rs`: stack unwinder (`StackUnwinder`, outer walk, and register helpers).
- `unwind/cfi.rs`: DWARF CFI (`.eh_frame`, `.debug_frame`) evaluation.
- `unwind/bad_call.rs`: the caller of a call through a bad function pointer, from the link register.
- `unwind/proof.rs`: the innermost frame's caller when every path through its function agrees on it.
- `unwind/walk.rs`: unwind hints, instruction analysis, frame-pointer chain, and signal trampolines.
- `demangle.rs`: Rust and C++ demangling.

## `src/arch/`
- `mod.rs`: instruction-set module root; `Arch::decode_instruction` and `DecodedInstruction`.
- `arm64.rs`: arm64 instruction knowledge, and decoding through `exarmo-aarch64` (ADR 0003).
- `arm64_branch.rs`: arm64 calls and indirect jumps, for `symbols::unwind`.
- `arm64_flow.rs`: what an arm64 function has done to its caller's frame at an instruction, along every path, for `symbols::unwind`.
- `arm64_frame.rs`: arm64 prologue and epilogue analysis for `symbols::unwind`.
- `arm64_frame/tests.rs`: its unit tests.
- `arm64_values.rs`: where an arm64 function keeps what a call returned, for `session/error_paths.rs`.
- `arm64_values/decode.rs`: what an instruction does there.
- `arm64_values/tests.rs`: its unit tests.
- `arm64_vector.rs`: which SIMD and floating-point registers an arm64 instruction writes, for the three above.
- `x86_64.rs`: x86_64 placeholder.

## `src/breakpoints/`
- `mod.rs`: software breakpoint bookkeeping (`Session` owns the store).

## `src/types/`
- `mod.rs`: shared type re-exports.
- `address.rs`: `Address`.
- `build_id.rs`: `BuildIdentity` and `same_build`.
- `process.rs`: process, thread, and memory-region types.
- `registers.rs`: register values.
- `stack.rs`: `StackFrame`, `FrameRegisters`, `StackTrace`.
- `symbols.rs`: symbol and source-location types.

## `benches/`
- `micro/main.rs`: divan microbenchmarks (`just bench-micro`): DWARF load and index builds, line lookup, unwinding, value formatting.
- `micro/sample.rs`: generator and stale check for the sample image.
- `data/sample.mock`: checked-in sample image (mock object format) the benches read.

## Fast loop
```sh
cargo nextest run -p ferros-core session::tests::   # Session unit tests
cargo nextest run -p ferros-core symbols::lines::   # one module
just test-crate ferros-core                         # whole crate and its doctests, any OS
```
Engine behaviour still needs an integration test in `crates/ferros-tests` (root Rule).
