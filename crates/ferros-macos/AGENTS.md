# ferros-macos map

macOS `Backend`, runtime, and all Mach-O knowledge. The only crate that allows `unsafe`. Root [`AGENTS.md`](../../AGENTS.md) Conventions bind here; this file only says where things are. The crate is `#![cfg(target_os = "macos")]`: it compiles empty elsewhere.

Open first: `src/lib.rs` (`new_session` pairs `MachOFormat` with `MacOSBackend`; launch, stops, resume, permissions), then `src/task/mod.rs`.

## Modules (`src/`)
- `lib.rs`: `new_session`, and the public surface: `session_with`, `MacOSBackend`, `MachOFormat`, `DebugInfoOptions`, `MacOSRuntime`, `PipeCapture`, `PtyCapture`, `entitlement`, `processes`, `programs`, `report`, `resign`, `terminal`. Other modules are `pub(crate)`; the ones `ferros-tests` needs are `pub` only with the `test-util` feature. Snapshots: `public-api.default.txt` and `public-api.txt`.
- `task/`: `MacOSBackend`. `mod.rs`: struct and inherent API; `backend.rs`: `Backend` impl and `Drop`; `handler.rs`, `thread_actions.rs`, `ptrace.rs`, `state.rs`: helpers. Mach task ports and exception messages live here; `posix_spawn` is `launch.rs`. `Backend::images` is `images.rs` (the dyld image list, not only the main executable).
- `exception/`: the Mach exception loop. `run.rs`: loop and release of held exceptions; `messages.rs`: exception-port messages and replies; `stops.rs`: exceptions to stop records; `event.rs`: exception to `StopEvent`; `children.rs`: lets child processes run on without the debugger; `exec.rs`: follows the process to its new task after an `exec`; `suspend.rs`: batches held behind a failed `task_suspend`; `fault_injector.rs`: test-only faults.
- `birth/`: holds threads born during a resume (pthread entry traps). `mod.rs`: `BirthPolicy`, trap patches, `stp` emulation; `sites.rs`: trap site resolution and the `libsystem_pthread` slice and `LC_UUID`/`LC_MAIN` parsing; `tests.rs`: unit tests.
- `memory/`: `mod.rs`: `read_memory`/`read_memory_into` (`mach_vm_read_overwrite`) and writes (`vm_write`, rollback, cache flush); `cache.rs`: `MemoryCache`; `protect.rs`: `MemoryProtectionGuard`, `mach_vm_protect`; `regions.rs`: `get_memory_regions` and region checks; `stack.rs`: whether a bad access is a stack overflow; `tests.rs`: unit tests.
- `images.rs`: `Backend::images`, the dyld image list.
- `fork_family.rs`: finds the forked copies of a process among all processes.
- `macho/`: `MachOFormat`, the `ObjectFormat` implementor. `image.rs`: segment layout and slices; `symtab.rs`: `LC_SYMTAB` names; `debuginfo.rs`: DWARF discovery (embedded, `.dSYM`, cache, `dsymutil`); `object_record.rs`: object-file state kept in a cache entry; `compact_unwind.rs`: `__unwind_info`; `fuzz.rs`: `cargo-fuzz` checks and corpus replay (`cfg(any(test, fuzzing))`); `tests.rs`: through a `Session` on the mock backend.
- `runtime.rs`: `MacOSRuntime` (libunwind, `__longjmp`, `_sigtramp` frame, `pthread_mutex_t` lock state).
- `registers/`: thread-state access (`arm64.rs`, `debug.rs` for single-step, watchpoint and hardware breakpoint debug state).
- `launch.rs`: `posix_spawn` and `PipeCapture`. `pty.rs`: `PtyCapture`, a launch on a pseudo-terminal whose input the controller writes. `lifecycle.rs`: death notification and reaping. `threads.rs`: thread listing.
- `guards.rs`: RAII guards. `terminal.rs`: job control, terminal settings, and ignored and held-back signals for the CLI. `programs.rs`: the symbols of a program file, read without starting it.
- `resign.rs`: `resigned_copy`, a copy of a hardened or platform program ad-hoc signed with only `get-task-allow` (`ferros launch --resign`).
- `setup.rs`: `sign_current_exe`, which re-signs the running `ferros` with the embedded debugger entitlements (`ferros setup`).
- `ffi.rs`, `constants.rs`, `types.rs`, `error.rs`, `diagnostics.rs`, `entitlement.rs`, `file_identity.rs`, `hash.rs`: bindings and support. `entitlement.rs` checks whether this process holds `com.apple.security.cs.debugger`.

## Loop
Unit tests: `just test-crate ferros-macos`. Behaviour is proven by `crates/ferros-tests/tests/native/` (`cargo nextest run -p ferros-tests --test native <area>::`). macOS only; a Linux checkout cannot build or test this crate.
