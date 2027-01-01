# ferros-tests

Integration test fixtures and test harness helpers for Ferros.

## Minimal example

Enough for the common case: one test that debugs a real fixture process. Read the reference
sections below only when this does not cover your test.

- Put the test in the area's module `tests/native/<area>.rs` (a new area is a new module, declared
  in `tests/native/main.rs`). Start each module with `#![cfg(target_os = "macos")]`.
- Run the whole body inside `harness::run(|t| { ... })` (30 s deadline). `t.launch*` returns a
  `Debuggee` that derefs to `ferros_core::Session`; dropping it kills and reaps the process.
- `fixture!("name")` resolves a fixture binary (names under [Fixtures](#fixtures)). Never write a
  `target/...` path.
- `fixture.marker_line("name")` gives the 1-based line of the `// BREAK: name` comment in the
  fixture source ([Marker Convention](#marker-convention)). Never write a line number.
- `t.launch_to_marker(&fixture, "name")` launches the fixture and runs it to that marker: it
  sets a line breakpoint there, resumes, checks the stop is that breakpoint's hit, selects the
  stopped thread, and deletes the breakpoint. `d.run_to_marker(&fixture, "name")` does the same
  for a `Debuggee` already launched (for example with `t.launch_with_args`).

```rust,ignore
#![cfg(target_os = "macos")]

use std::time::Duration;

use ferros_core::{BreakpointLocation, StopEvent};
use ferros_tests::{fixture, harness};

#[test]
fn stops_at_loop_call_then_exits()
{
    harness::run(|t| {
        let fixture = fixture!("loop_counter");
        let mut d = t.launch_with_args(&fixture, &["3"]);

        let id = d
            .set_breakpoint(BreakpointLocation::Line {
                file: "loop_counter.rs".to_owned(),
                line: fixture.marker_line("loop_call"),
            })
            .expect("set_breakpoint");

        d.resume().expect("resume");
        let stop = d.wait(Some(Duration::from_secs(5))).expect("wait").expect("a stop");
        assert!(matches!(stop, StopEvent::Breakpoint { .. }), "got {stop:?}");
        let hit = d.breakpoint_hit().expect("a logical breakpoint hit");
        assert_eq!(hit.id, id);
        assert_eq!(hit.site.position.line, Some(fixture.marker_line("loop_call")));

        d.delete_breakpoint(id).expect("delete_breakpoint");
        d.resume().expect("resume");
        let end = d.wait(Some(Duration::from_secs(10))).expect("wait").expect("an exit");
        assert!(matches!(end, StopEvent::Exited { code: 0 }), "got {end:?}");
    });
}
```

Most tests only need to start stopped at a marker. `launch_to_marker` replaces the launch,
breakpoint, resume, wait and delete above:

```rust,ignore
harness::run(|t| {
    let fixture = fixture!("nested_calls");
    let mut d = t.launch_to_marker(&fixture, "in_b");
    d.step_over().expect("next");
    // ...
});
```

Run one test (the cargo runner signs the executable; no sudo). [cargo-nextest](https://nexte.st)
(`brew install cargo-nextest`) runs each test in its own process; a bare filter matches any test
whose name contains it:

```sh
cargo nextest run -p ferros-tests --test native -E 'test(=<area>::<test_name>)'   # one test
cargo nextest run -p ferros-tests --test native <area>::                          # one area
just test-affected                                                                # what your changes can affect, unit tests included
just test-integration                                                             # all of them
```

Off macOS, every `#![cfg(target_os = "macos")]` target compiles empty and passes. Only `portable`
runs there:

```sh
cargo nextest run -p ferros-tests --test portable
```

On macOS `just test-integration` and `just test-values` run nextest under `ferros-dev reap
--watch`, which reports and kills any fixture the run leaked and then exits 86. After any other
run, check for leaked fixtures. It prints nothing when clean (it also lists other worktrees'
fixtures). Clean only this worktree's with `just kill-fixtures`; never `pkill -f`.

```sh
pgrep -fl ferros-fixture-
just kill-fixtures
```

Contents of the reference sections: [Fixtures](#fixtures) · [Marker Convention](#marker-convention) ·
[Running the integration tests](#running-the-integration-tests) (signing, environment switches) ·
[Golden files](#golden-files) (`FERROS_BLESS=1`) ·
[Generated programs](#generated-programs) (optimized code) ·
[Writing an integration test](#writing-an-integration-test) (launch variants, per-area test notes) ·
[Tests without a real process](#tests-without-a-real-process) ·
[Debug-info regressions](#debug-info-regressions)

## Purpose

This crate provides standalone fixture binaries and helper utilities used by Ferros
integration tests to verify debugger functionality against real processes.

## Fixtures

The separate `ferros-fixtures` package (`crates/ferros-tests/fixtures/Cargo.toml`) defines the
52 Cargo-built fixture binaries as `[[bin]]` targets with `[profile.dev.package.ferros-fixtures]`
(`debug = "full"`, `split-debuginfo = "packed"`), so `ferros-tests` test binaries skip `dsymutil`
and editing `ferros-core` or `ferros-macos` relinks no fixture. `crates/ferros-tests/build.rs`
also compiles `values_packed`, `inlined_calls`, `shared_lib`, `dlopen_lib`, `async_dylib`, and
`async_tokio_unstable` with `rustc` directly (see their entries), builds the old-Tokio fixtures
(`old_tokio`) with `cargo`, and emits
`FERROS_FIXTURE_BIN_<name>` for `fixture!`. `fixture!` fails loudly if a fixture binary is
missing or older than its source (`cargo build -p ferros-fixtures`, or `just test-integration`).
`fixture_table_covers_every_source` (`tests/native/symbols.rs`) checks that its fixture table
lists every `fixtures/*.rs` (excluding `build.rs`); update this list with it (`shared_lib` lives
in its own directory, so the table does not list it).

- `ferros-fixture-hello`: Prints a greeting line and exits normally with status 0.
- `ferros-fixture-launch_env`: Prints its working directory (`cwd=<dir>`) and requested environment variables (`env:<key>=<value>`).
- `ferros-fixture-exit_code`: Exits immediately with non-zero exit status 7.
- `ferros-fixture-loop_counter`: Iterates a counter in a loop with small sleeps, printing the final count. With `--exit-gate <file>` it waits for the test to write to the file first; with `--tick-gate <file>` it also calls `tick` while it waits.
- `ferros-fixture-inlined_calls`: Built by `build.rs` at `opt-level = 1` (#586), so every pc of
  `caller` is in an inlined `black_box`, and the call at marker `call_scaled` also in the
  `#[inline(always)]` `scaled` (marker `in_scaled`). Its markers' own lines can have no line rows.
- `ferros-fixture-shared_lib`: Built by `build.rs` from `fixtures/shared_lib/` (#598): `lib.rs`
  as the `cdylib` `libshared_lib.dylib` (functions `shared_lib::exported_fn` and the exported
  `shared_lib_entry`), and `main.rs` linked against it with the library's build directory as its
  run path. Both have a dSYM next to them. The loader maps the library after the launch stop,
  so tests run to `main` (marker `before_call`) before breaking in it. `Fixture::marker_line`
  finds markers of `main.rs`; read `lib.rs`'s with
  `fixture.marker_line_in("shared_lib/lib.rs", "in_exported")`.
- `ferros-fixture-old_tokio` and `ferros-fixture-old_tokio_1_22`: `fixtures/old_tokio/main.rs`
  built with Tokio 1.32 (one task list, before 1.35) and 1.22 (no task ids in task memory, older
  than the oldest Ferros reads) (#1408). One lockfile cannot hold two 1.x versions of a crate,
  so each is a workspace of its own (`fixtures/old_tokio/` and `v1_22/` in it), with a lockfile
  and a `deny.toml`; `build.rs` runs `cargo build --locked` in each, which fetches the crates the
  first time, into `old-tokio-fixtures/` in Cargo's profile directory (`target/debug/`), puts
  each program and its dSYM beside the other fixtures there, and skips the build while nothing
  they are built from has changed. The line markers are for the 1.32 build: its manifest is beside `main.rs`, while
  the 1.22 build's debug info names it through `..`, so that test breaks by function.
- `ferros-fixture-nested_calls`: Executes nested non-inlined function calls and prints the computed result.
  Markers `call_a`, `call_b` and `call_c` sit on the call lines, for backtrace call-site checks.
  `leaf_mix` is a frameless leaf (compact unwind `MODE_FRAMELESS`, no `__eh_frame` FDE) called
  from `main` at marker `call_leaf`.
- `ferros-fixture-frameless_stack`: Before `main`, a dyld initializer `_frameless_caller` calls
  `_frameless_spill`, a leaf with a 32-byte stack allocation and an x19/x20 save pair (compact
  unwind `MODE_FRAMELESS`, encoding `0x02002001`, no `__eh_frame` FDE). Both are assembly from
  `fixtures/asm/frameless_stack.s`, assembled and linked into this fixture only by `build.rs`
  (rustc gives such Rust leaves DWARF CFI in a debug build). Used for a backtrace stopped
  after the epilogue released the stack (issue #130). A second initializer
  `_unwind_only_caller` calls `_unwind_only_callee`, which saves the link register and
  frame pointer out of frame-record order (compact unwind `MODE_DWARF`: only its
  `__eh_frame` FDE describes it), then clears the frame pointer and points the link register
  at itself before a `nop`. Used for unwinding a copy stripped of its debug map and dSYM
  (`tests/native/debuginfo.rs`). Find them with `ferros_tests::symbols::raw_symbol_address`.
- `ferros-fixture-long_jump`: A C program (`fixtures/c/long_jump.c`, compiled and linked by
  `build.rs`; `fixtures/long_jump.rs` is a `#![no_main]` stub) whose markers live in the C
  source. Without arguments, `main` (marker `call_middle`) calls `middle` (marker
  `call_jumper`), whose callee `jumper` (marker `in_jumper`) `longjmp`s back to `main`
  (marker `after_jump`). With `--handler`, a SIGUSR1 handler (marker `in_handler`) leaves
  by `siglongjmp`, and its caller then calls `raise(0)` from the same frame (marker
  `raise_again`). Used for stepping across non-local exits (issue #141).
- `ferros-fixture-pthread_once`: A C program (`fixtures/c/pthread_once.c`, compiled and linked
  by `build.rs`; `fixtures/pthread_once.rs` is a `#![no_main]` stub) whose markers live in the
  C source. `main` (marker `call_once`) calls `pthread_once` on a static `pthread_once_t`. The
  callback `init_routine` (marker `in_init`) is entered from `__pthread_once_handler`, a static
  function of `libsystem_pthread` in the dyld shared cache. Used for a backtrace that names
  that function from the cache image's symbol table (issue #121).
- `ferros-fixture-dyld_aliases` opens a test library through absolute, relative,
  symlink, and hard-link paths. It reaches `_aliases_loaded` after every path resolves
  to the same symbol. The image test stops there and checks dyld's reported rows (#347).
- `ferros-fixture-caught_panic`: `inner` panics (marker `in_inner`) and `main`'s `catch_unwind`
  catches it; `middle` (marker `call_inner`) never sees the call return. `after_catch` is the
  first line after `catch_unwind`.
- `ferros-fixture-panics`: Uncaught and caught Rust panics (`--formatted`, `--static`, `--owned`,
  `--non-string`, `--caught`, `--caught-twice`, `--after-breakpoint`) with markers on each
  panicking call, for break-on-panic tests (issue #591).
- `ferros-fixture-step_targets`: Callees whose demangled names do not parse as paths: a trait
  method on `Gate` with a bracket const-generic argument (markers `call_trait`, `in_trait`) and
  a closure called through `&dyn Fn` (markers `call_closure`, `in_closure`). Also `with_owner`,
  whose call of `add` (marker `call_add`, callee line `in_add`, next line `after_add`) is a line
  with two breakpoint locations, before the call and after its return (issue #580). `route`
  holds the inlined `relay`, which calls `leaf` (issue #1440).
- `ferros-fixture-join_worker`: `run_on_worker` (marker `in_scope`, called at `call_scope`, next
  line `after_scope`) waits for a worker through `std::thread::scope`; `join_spawned` (marker
  `in_join`, called at `call_join`, next line `after_join`) through `thread::spawn` and `join`;
  both workers run `worker_sum` (marker `in_worker`). With `--shared-return`, a worker calls
  `hop` in a loop while `main` calls it once; only `main`'s call reaches `gate` (marker
  `in_gate`), after which `leaf` waits until the worker executes `hop`'s return from `leaf`
  (marker `after_leaf`). With `--dying-peer`, `recur` (markers `call_recur`, `after_recur`) calls
  itself while a joiner reaps a peer thread before the innermost call returns. Used for `next`
  and `finish` over calls that wait on another thread (issue #585).
- `ferros-fixture-recursion`: `descend` recurses to the depth given by the first argument (default 60);
  marker `bottom` is reached at the deepest call. Used for deep backtraces.
- `ferros-fixture-child_processes`: Runs three children in turn (the last on marker `spawn_child`,
  followed by plain arithmetic at `after_child` and `arithmetic`), then raises SIGURG and SIGWINCH.
  With `--count`, prints how many of each signal its handlers got (macOS, issue #1391).
- `ferros-fixture-crashes`: Overflows its stack in `recurse` (marker `recurse`) on the main thread
  (`--overflow`) or on a thread it starts (`--overflow-thread`), or calls `abort` (`--abort`).
- `ferros-fixture-hangs`: Never ends by itself. The first argument says how: `loop` (spins in
  `spin`, marker `in_spin`), `read` (waits in a system call for a pipe nobody writes to),
  `deadlock` (two threads, each waiting for the mutex the other holds, markers `first_waits` and
  `second_waits`), `calls` (calls `tick`, marker `in_tick`, as fast as it can), `errors` (every
  round passes an `Err` on with `?`, marker `passes_on`) or `signals` (raises SIGURG and SIGWINCH
  without a pause). With a file as the second argument, every one but `deadlock` exits with
  status 0 once that file exists. Used for runs with a deadline (issue #1530).
- `ferros-fixture-signal_handler`: Installs a SIGCONT observer and reports when it runs (macOS).
  With `--step-resume`, raises SIGUSR1 at itself and stops after the handler (marker `after_signal`).
  With `--interrupt`, `main` (marker `call_spin`) calls `spin`, which loops forever on marker
  `spin_line` until a SIGUSR1 sent from outside runs the handler `on_sigusr1` (marker
  `in_handler`). Used for backtraces through `_sigtramp`.
- `ferros-fixture-signal_tracing`: Keeps two threads alive and acknowledges SIGUSR1 through
  files in a test-owned directory (macOS). `--own-group` moves it into its own process group so
  job-control stop signals reach it; `--catch-tstp` handles SIGTSTP and writes `tstp`.
- `ferros-fixture-forked_child`: Starts a child that reaches code the parent has breakpoints in
  (`hit_me`, marker `in_hit_me`), prints its status and calls `hit_me("parent")` (macOS). The
  first argument picks the child: `fork` (the fork is on marker `call_fork`, the next line on
  `after_fork`), `fork-peer`, `fork-gated <file>`, `fork-thread`,
  `fork-handler`, `own-handler` (no child), `pre-exec` and `crash`. `outlive <shape> <directory>`
  (also `outlive-gated` and `outlive-exec`) leaves children that run on, steered by files in a
  test-owned directory. Used for children of the debugged process (issues #1392 and #1470).
- `ferros-fixture-exec_program`: Replaces its program: `exec_program <how> <program> [args...]`,
  where `<how>` is `exec` (marker `call_exec`), `blocked` (signals blocked), `setexec`, `thread` (while other threads run
  marker `in_tick`) or `gated <file>`. A failed `exec` reaches marker `old_program` and status 3
  (macOS, issue #1394).
- `ferros-fixture-thread_signals`: Two workers raise thread-directed SIGUSR1 independently and report
  which worker handlers ran, for selective delivery and retained-stop races (macOS).
- `ferros-fixture-step_races`: Two workers wait behind independent file gates before
  entering `step_site` (marker `step_site`). Each can raise its own SIGUSR1 afterwards.
  A fixture-side observer publishes the handler bitset on request; an exit gate releases
  both workers. With `--block-in-read`, worker 0 reads from an empty socket until the
  exit gate opens. Used to retain one exception while admitting the other worker, to observe
  carried-signal delivery, and to keep attached workers alive throughout teardown checks.
- `ferros-fixture-symbols`: Source-lookup targets read from its dSYM without a process: a generic
  function instantiated twice, an inherent method, a function in a module, an `#[inline(always)]`
  function inlined at two call sites (markers `call_inlined_first`, `call_inlined_second`), a
  comment-only line before marker `after_gap`, and two `twin` functions in two `twin.rs` files
  (`fixtures/symbols/left/`, `fixtures/symbols/right/`) for ambiguous name and file queries.
- `ferros-fixture-threads`: Spawns two named worker threads synchronized with a barrier. An optional
  first argument keeps the process running that many milliseconds after both workers exit; a second
  sets the worker sleep duration (default 50 milliseconds).
- `ferros-fixture-spawn_thread`: Starts one worker before a breakpoint location (`spawn_later`)
  and two afterward (`spawn_later`, then `spawn_second`). The later threads are normal pthreads
  and must stay stopped while the default resume action is `Suspend`. Ungated, it sleeps
  (1.5 s before `spawn_second`, 2 s in each worker); `pause=<milliseconds>` adds a delay before
  `spawn_later` so a test can attach first. `gate=<dir>` replaces every delay with file gates
  (`ready`/`spawn`, `second-ready`/`spawn-second`, `second-spawned`/`exit`; see the fixture's
  module docs). Thread-policy tests launch it gated through `ControlDir::gate_arg`; `debuginfo`'s `loaded_image_maps_after_its_file_is_removed` still uses `pause=`.
- `ferros-fixture-hot_loop`: Threads (first argument, default 8, main included) that call `spin_site`
  in a tight loop with no sleep, keeping it hot in every core's instruction cache (`one-line`: main only, in a loop on one source line, marker `spin_line`). It prints the
  address of the counter `spin_site` increments (`calls=<address>`) before spinning. `--nap` (second
  argument) makes every thread sleep 10 ms between calls: use it when the threads need not be busy.
- `ferros-fixture-workqueue`: Runs two GCD work items in turn, so the second normally reuses the
  first one's parked workqueue thread, which re-enters `_start_wqthread`. It prints whether it did (macOS).
- `ferros-fixture-soft_faults`: A C program (`fixtures/c/soft_faults.c`, compiled and linked
  by `build.rs`; `fixtures/soft_faults.rs` is a `#![no_main]` stub) whose markers live in the
  C source. `--null-store` stores through a null pointer (marker `null_store`).
  The other crash modes, such as `--write-low` (marker `write_low`), `--large-frames` and
  `--write-guard`, are listed at the top of that file.
  `--handler-once` raises SIGUSR1 once at a counting handler (marker `in_handler`) and
  prints `handler runs: <count>`. `--software-exception` sends its own thread's
  `EXC_SOFTWARE` exception with code `EXC_UNIX_ABORT` (not a Unix signal) to the task's
  exception handler and prints `exception reply: <code>` once answered. `--guard-page`
  maps a page of `0xa5` bytes followed by a `PROT_NONE` page, prints
  `boundary: 0x<protected page>` and sleeps. `--unmap-code` unmaps the page of
  `unmapped_code` (alone in segment `__UNMAPPED`, never called), prints
  `unmapped: 0x<page>` and sleeps, so a breakpoint planted there cannot be restored at
  detach. Used by `tests/exceptions.rs` (issue #244), `tests/native/memory_reads.rs`
  (issue #290) and `tests/native/dap.rs` (issue #609).
- `ferros-fixture-read_line`: Reads one line from stdin (marker `read_stdin`) and prints `read: <line>`,
  or `read: <eof>` at end of file. Used by `tests/native/cli.rs` to check which stdin `ferros launch` gives
  the program (issue #95).
- `ferros-fixture-terminal_check`: Prints whether stdin, stdout and stderr are terminals and whether
  it has a controlling terminal, stops at marker `checked`, then reads one line like `read_line`.
  Used by `tests/native/stdio_pty.rs` (issue #869).
- `ferros-fixture-stdio_burst`: Writes more than a pipe holds to stdout and a line to stderr,
  then stops at marker `after_burst`, for output capture while stopped.
- `ferros-fixture-stdio_streams`: Writes to stdout and stderr, stops at marker
  `after_first_lines`, then writes a burst and exits with status 3, for output that arrives
  just before exit.
- `ferros-fixture-async_futures` (`fixtures/async_futures/main.rs`): `async fn` and `async`
  block futures polled by hand into every coroutine state, including a `Pin<Box<dyn Future>>`,
  at marker `inspect`. Used by `tests/native/async_futures.rs` (issue #1075).
- Value fixtures, one per value-formatter area, each read by the `tests/native/values_*.rs`
  module of the same name (and `types.rs` for `values_types`): `values_basic` (scalars,
  structs, references; also links `fixtures/c/values_registers.c`), `values_collections`,
  `values_dyn`, `values_enums`, `values_ffi_strings`, `values_maps`, `values_misc`,
  `values_newtypes`, `values_paths`, `values_query`, `values_shared`, `values_statics`, `values_std`,
  `values_sync` and `values_types`. `just test-values` builds them with another toolchain
  (`scripts/value-fixtures.sh`; see "Debuggee toolchains"). `values_packed` is built by
  `build.rs` with `-Csplit-debuginfo=packed` and several codegen units (#415), always with
  the pinned toolchain.

## Inspecting fixture DWARF

`just dwarfdump TARGET [ARGS...]` runs `xcrun llvm-dwarfdump ARGS` on a built fixture, so you need not locate the tool:

```sh
cargo build -p ferros-fixtures               # builds the Cargo fixtures
just dwarfdump values_basic --debug-line     # line table
just dwarfdump values_basic --name=main      # one DIE
```

`TARGET` is a fixture name (`values_basic` or `ferros-fixture-values_basic`), a fixture library (`libshared_lib`, `libdlopen_lib.dylib`), or a path to a binary, library or `.dSYM`.
Linked binaries keep only a debug map to their object files, so the script dumps the DWARF inside the `.dSYM` next to the binary; without one it warns and dumps the binary.
It reads the target and build directories from `cargo metadata` (with `jq`) and also finds `values_packed`, `inlined_calls`, `shared_lib` and `dlopen_lib`, which `build.rs` writes into the build-script output directory (the newest copy wins).
`shared_lib` and `dlopen_lib` dump the fixture binary and its library together.
`--toolchain TC` (or `FERROS_FIXTURE_TOOLCHAIN=TC`) dumps the value fixture `scripts/value-fixtures.sh` built with rustup toolchain `TC`, chosen by the rustc release in its DWARF:

```sh
sh scripts/value-fixtures.sh 1.92
just dwarfdump --toolchain 1.92 values_basic --debug-line
```

An unbuilt fixture exits non-zero naming the command that builds it.

## Marker Convention

Fixture source files include line markers formatted as trailing comments on executable statements:

```rust
let x = std::hint::black_box(42); // BREAK: marker_name
```

Each marker name is unique within a fixture file. Test helpers resolve marker names to 1-based source
line numbers to set breakpoints precisely without hardcoding line numbers in tests.

`Fixture::marker_line` searches every primary source of the fixture that exists:
`fixtures/<name>.rs`, `fixtures/c/<name>.c` (a C fixture's program; its `.rs` file is a stub) and
`fixtures/<name>/main.rs` (a multi-file fixture's executable). A marker found in two of them is an
error. `Fixture::marker_location` turns a marker into a `BreakpointLocation::Line` whose file is
that source's path under `fixtures/` (`c/long_jump.c`, `shared_lib/main.rs`).
`Fixture::marker_line_in(file, marker)` reads any other file, named relative to `fixtures/`
(`"shared_lib/lib.rs"`). Never read fixture source to find a marker by hand.

## Running the integration tests

```sh
just test-integration    # quiet profile; VERBOSE=1 or `cargo nextest run -p ferros-tests` prints every test
```

Nextest settings are in `.config/nextest.toml`. A test fails if a child it started still holds
its stdout or stderr one second after it returns (`leak-timeout`): that is a leaked fixture, which
would otherwise hang the next command. A test still running after 150 s is killed
(`slow-timeout`), later than any `harness::run_with_timeout` deadline. CI uses the `ci` profile
(`NEXTEST_PROFILE=ci`), which writes `target/nextest/ci/junit.xml`.

The tests launch real fixture processes under the debugger, which needs `task_for_pid`. On arm64
macOS, `.cargo/config.toml` routes every executable cargo runs through
`scripts/cargo-test-runner.sh`, which ad-hoc signs it with the `com.apple.security.cs.debugger`
entitlement from `crates/ferros-macos/ferros.entitlements`. No sudo and no prompt are needed.
`just test` excludes this crate, so unit tests never depend on debugging permission.

Environment switches:

- `FERROS_TEST_UNSIGNED=1`: the runner re-signs the test executable without the entitlement, so
  the permission-failure path can be checked on purpose. The next normal run signs it again.
- `FERROS_TEST_FORCE_FAIL=1`: one harness test launches a fixture and then fails, for a manual
  leak check (`pgrep -fl ferros-fixture-` must print nothing afterwards).
- `FERROS_BLESS=1`: rewrites golden files under `crates/ferros-tests/golden/` in place instead of
  failing on a diff (see [Golden files](#golden-files)), and the checked-in replay trace (see
  [Replaying a recorded trace](#replaying-a-recorded-trace)).
- `FERROS_RECORD_DIR=<dir>`: every harness test saves each launch's backend trace there, pass
  or fail. Without it a failing test (panic, timeout, stalled launch) still saves its traces, to
  `target/<profile>/ferros-traces/`, and prints `ferros-tests: saved backend trace <path>`.

If a test fails with "task_for_pid was denied", the test executable is not signed with the
entitlement. Run through `just test-integration` (or sign it with the `codesign` command the
failure prints). If it is signed and still denied, run `just doctor`.

### Spinner and timing-window tests

Agents run integration tests in several worktrees on one Mac at once. Two kinds of test need
care when they do:

- **Spinner tests** launch a fixture that keeps threads busy without sleeping (`hot_loop`, 8
  threads unless told otherwise). `.config/nextest.toml` gives one with 4 or more threads a
  test slot per two of them (`threads-required`), so a run starts fewer tests beside it, and
  puts it in the `timing` group below; the light ones (one or two threads) share the
  `spinners` group, at most 4 at once. A new `hot_loop` test gets an override there.
- **Timing-window tests** assert a wall-clock window: both bounds of an elapsed time, a count of
  events inside a measured interval, or a sub-second response deadline. A saturated machine fails
  them, so each takes `harness::exclusive_timing()` before `harness::run`. A spinner test with 4
  or more threads takes `harness::spinner_load()` the same way. Every test that takes either
  is in the nextest `timing` group (one at a time per run), so no test sits on its slots
  waiting for a lock its own run holds.

```rust,ignore
#[test]
fn retries_back_off_within_their_window()
{
    let _timing = harness::exclusive_timing(); // before `run`: waiting does not use the deadline
    harness::run(|t| { /* measures a window */ });
}
```

Both are an `flock` on `~/Library/Caches/ferros/timing.lock`, one file per macOS user shared by
every worktree: exclusive for a timing test, shared for a spinner test. So a timing test runs
only while no other timing test and no heavy spinner test runs on the Mac, while spinner tests
of different runs still overlap. A test that waits prints `waiting for the ... timing lock` to its stderr.
The kernel releases the lock when the guard drops, including when the test panics, and when the
process exits or is killed; nothing is killed or deleted to take it, and no sudo is needed. In
`tests/exceptions.rs` take it before the file's own `shared()` or `exclusive()` lock.

An upper bound that only catches a hang (an operation expected to take milliseconds, given a
second) is not a window and takes no lock.

## Golden files

Long CLI, JSON-lines, DAP, and value transcripts live as tracked golden files under
`crates/ferros-tests/golden/` and are checked with `ferros_tests::golden::assert_golden`.

- Without `FERROS_BLESS=1`, a missing or differing golden file fails the test with a unified diff
  pointing at the golden path and the bless command.
- With `FERROS_BLESS=1`, `assert_golden` creates or rewrites the golden file in place:

```sh
FERROS_BLESS=1 cargo nextest run -p ferros-tests --test native cli::
git diff crates/ferros-tests/golden/
```

Review the `git diff` before committing to confirm every change is intentional.

Normalize volatile values before calling `assert_golden`:

- `golden::normalize_paths`: replaces the repository root (and its canonical path) with `<repo>`.
- `golden::normalize_transcript`: `normalize_paths` plus `0x<hex>`, `process <pid>`, `pid <pid>`,
  and `thread <tid>`.
- `golden::normalize_json`: `normalize_transcript` plus JSON `"pid":<pid>` and `"thread_id":<tid>`.
- `golden::normalize_dap_messages` (macOS): pretty-prints a slice of DAP wire messages with
  volatile `threadId` / thread `id` fields replaced by `"<tid>"` and string fields normalized with
  `normalize_transcript`.
- Fixture line numbers that could shift when a fixture is edited should be replaced with marker
  placeholders (for example `<line:callee_locals>`) rather than committed as raw numbers.

## Generated programs

`src/generated/program.rs` writes a Rust program from a seed: functions that compute locals of
several types in three stages and print them. Ferros stops at every stage and at every call of
`emit`, reads every variable, and each value is compared with what the variable really holds.
Tests written by hand do not cover this: optimized code moves variables between registers,
expressions and stack slots. About a third of the locals are computed and never printed, so the
optimizer may drop them. What they hold comes from a second, unoptimized build of the same source
(`--cfg truth`) that prints them too.

| Command | What it checks |
|---|---|
| `just test-integration` | Seed 1 at `opt-level` 0, 1, 2, 3 and `s` (`tests/native/generated_programs.rs`; `build.rs` compiles it) |
| `just generated-check` | Seeds 1 to 8, the same way. For a change to how values are found or read |
| `just generated-check --seeds 1-50` | More programs. Seeds above 8 have no recorded counts, and their compiler errors are not listed, so read the output |
| `just generated-check --toolchain beta` | The same programs built by another installed toolchain. No recorded counts and no excused values, so expect some failures and read the output |

It fails on:

- a wrong value that is not a known compiler error (below). For the first few, `just
  generated-check` prints what LLDB shows there;
- fewer readings or fewer values than `golden/generated/baseline.txt` records for that program and
  level, which is what a stop that does not come looks like, or more variables unavailable or
  missing from the list. The counts belong to the pinned compiler's release, so another one's are
  not compared;
- a known compiler error that no longer occurs (a note for one whose value differs between runs, since
  it can be right by chance);
- a timeout, a command that fails, or a program that does not reach its end.

After a deliberate change to the generator, the pinned compiler, or what ferros can read, record
the counts again with `just generated-check --bless` and review the diff. It never records a wrong
value.

**Wrong debug info.** The compiler's debug info is itself wrong now and then, and then every
debugger shows a wrong value. `golden/generated/compiler_errors.txt` lists those readings, one a
line: program, level, stage, stop and hit, variable, and the value shown. Any other wrong value
fails. Where the value is whatever the stack held before, it differs between runs and the line has
`*` instead: there, every value is accepted at that one stop.

A wrong value is a ferros bug until shown otherwise. To add a line, show from `dwarfdump` and the
disassembly that the location list is wrong at that address, and that LLDB reads the same value.
`just generated-check` prints the line to add, with a `?` where the kind of error goes
(`src/generated/compiler_errors.rs` explains them).

The file is for one compiler release, named on its `rustc` line. With a new pinned compiler every
wrong value fails: set that line to the new release, run `just generated-check`, remove the lines it
reports as gone, check the values it reports as new, then `--bless`.

The other command, `just corpus`, debugs real projects:
[Project corpus](../../CONTRIBUTING.md#project-corpus).

## Debuggee toolchains

Ferros builds with the pinned toolchain in `rust-toolchain.toml`. A debuggee is built with
whatever release its project uses, and the value formatters read private std layouts
(`RawVec`, `RcInner`, hashbrown, B-tree nodes, `Once`) that change between releases. A
printer keeps one probe function per layout, so a std change costs one more arm.

Supported debuggees form a rolling window, from about one year (8–9 stable releases)
before the newest stable up to the newest stable. The window is currently **1.92** to
stable (1.101.0 at the time of writing). `NEWEST_VERIFIED` in
`crates/ferros-core/src/values/release.rs` is the newest final release these tests passed with;
ferros tells the user when a program comes from a newer one. CI tests it in the `values-toolchains` job of
`.github/workflows/rust.yml`, which runs the `values*` areas with value fixtures built by:

| `just test-values …` | Fixture toolchain | Why |
|---|---|---|
| `oldest` | `fixture_oldest` in `JustFile` (1.92) | lower bound of the window |
| `middle` | `fixture_middle` (1.97) | `MaybeDangling` in `ManuallyDrop` (1.94–1.99), element-typed unsized payloads (before 1.98), v0 symbol names (from 1.97) |
| `pinned` | `rust-toolchain.toml` | what `just test-integration` uses; CI covers it there, not in `values-toolchains` |
| `stable` | newest stable | upper bound |
| `older` | `fixture_older` (1.91) | below the window; runs only `values_release` |

Each recipe installs its toolchain with rustup (`--profile minimal`) and runs:

```sh
FERROS_FIXTURE_TOOLCHAIN_DIR=$(sh scripts/value-fixtures.sh <toolchain>) &&
    export FERROS_FIXTURE_TOOLCHAIN_DIR &&
    cargo nextest run -p ferros-tests --test native <filter>
```

The filter is `values_release::` for `older` and `values` for the other entries.
You can also pass a rustup toolchain name such as `just test-values 1.95`. Fixtures
require Rust 1.85 or newer.

`.github/workflows/values-watch.yml` runs the same areas every night with Rust `beta` and
`nightly`, about six weeks before a std change is stable. `scripts/values-watch.sh run DIR beta
nightly` compares each with the pinned toolchain: a test counts only when it fails with the
upcoming one and passes with the pinned one, three attempts each. `scripts/values-watch.sh issue
DIR` then opens one issue labelled `values-watch`, or rewrites the open one. A toolchain that
could not be tested fails the job, and that night's report does not replace an open issue.

The CI jobs in `rust.yml` compile only the value fixtures. `integration-macos` packs its test binary, the
other fixtures and signed `ferros` with `just values-bundle`, and `just test-values` unpacks
that file over `target/` when `FERROS_VALUES_BUNDLE` names it. The test binary holds absolute
paths, so a bundle works only in a checkout at the path it was built in. In a fresh
checkout every source is newer than the unpacked fixtures, so `just test-values` compares the
fixture sources with the checksums in the bundle and fails when they differ. It then sets
`FERROS_FIXTURE_SOURCES_VERIFIED`, which turns off the "older than its source" check in
`fixture!`; do not set it by hand.

`scripts/value-fixtures.sh` compiles each `fixtures/values_*.rs` Cargo binary with that
toolchain's `rustc`, using the flags Cargo uses for the fixtures, into
`target/fixture-toolchains/<release>-<hash>/`, and prints that directory. The hash covers the
compiler and every input, so an unchanged build is reused; each is kept until `cargo clean`.
Tests read `FERROS_FIXTURE_TOOLCHAIN_DIR` at run time, and `fixture!` then returns those
builds: switching toolchains recompiles no test binary. The debugger, the test binaries, the
other fixtures and the packed-DWARF fixture `values_packed` keep the pinned toolchain. Tests
whose expected text depends on the debuggee's std branch at run time on
`ferros_tests::fixture::fixture_rustc_at_least(N)` (Rust 1.N or newer); `fixture_rustc()`
returns the release.

Older than the window, a std value prints its raw fields, then one note such as
`<Rust 1.91.1 std layout: pretty-printing needs 1.92.0 or newer>`; fields inside it are
raw too and carry no note of their own. The command still succeeds. The release comes from
each compilation unit's `DW_AT_producer`. Units that name no rustc release (C code) and
layouts rustc itself defines (enums, references, slices, `str`, boxes, trait objects) are
not limited. A layout no probe recognises inside the window prints raw fields and
`<unrecognized layout>`, and a `query` stage on it is an error, as it is on a value older than
the window. `just test-values older` checks the fallback, and so does the
mock test `std_values_older_than_the_window_show_raw_fields_and_one_note` in
`tests/portable/backend_mock/values.rs`, which runs everywhere.

To move the window forward when a stable release ships:

1. Raise `OLDEST_SUPPORTED` in `crates/ferros-core/src/values/release.rs` to the release
   about one year back, and set `fixture_oldest` to it and `fixture_older` to the one
   before it in `JustFile`. `values_release::justfile_window_matches_the_oldest_supported_release`
   fails until the two agree.
2. Drop probe arms, `fixture_rustc_at_least` branches and doc comments for releases now
   below the window.
3. When a std layout change falls inside the window, add its arm and point
   `fixture_middle` at a release on the side neither end covers.
4. Run `just test-values oldest`, `middle`, `stable` and `older` locally.
5. When only `values_release::the_newest_verified_release_is_current` fails with `stable`, raise
   `NEWEST_VERIFIED` to that release. The test fails on purpose, here and in CI's `stable` job,
   from the day a release is out until someone has looked at its result. It ignores betas and
   nightlies. A point release needs nothing.

## Writing an integration test

Real-process tests live in one test binary, `tests/native/`: `main.rs` declares one module per
area (`tests/native/<area>.rs`, or a directory with `mod.rs` such as `single_step/`). Each module
starts with `#![cfg(target_os = "macos")]`. One binary means an engine change relinks one test
executable instead of one per area. libtest names a test `<area>::<test>`, so run one area with
`cargo nextest run -p ferros-tests --test native <area>::`. Nextest runs each test in its own
process, but plain `cargo test` runs all areas in one: a test must not depend on process-wide state
(port counts, signal dispositions, environment variables, a global `tracing` subscriber) that tests
in other modules also touch. A test that does lives in its own binary, as `tests/exceptions.rs`
does. Nor may a test depend on another having run first: a process-wide cache (such as
`symbols::marker_address`'s offsets) filled by an earlier test can hide a test that fails alone. Run every test body under `harness::run` (30 second
deadline) or `harness::run_with_timeout`:

```rust,ignore
use std::time::Duration;

use ferros_tests::{fixture, harness};

#[test]
fn resume_runs_hello()
{
    harness::run(|t| {
        // Launched suspended at entry under a fresh `ferros_core::Session` (driving
        // `ferros_macos::MacOSBackend`); stdout/stderr are captured.
        let mut d = t.launch(&fixture!("hello"));
        // `d` dereferences to `ferros_core::Session`.
        d.resume().expect("resume");
        assert!(d.wait_for_stdout("hello from ferros fixture", Duration::from_secs(10)));
    }); // `d` is dropped here: the session kills and reaps its target; the tag sweep is a backstop.
}
```

- `t.launch_with_args(&fixture!("loop_counter"), &["100"])` passes fixture arguments; the harness
  appends a unique `--ferros-test-id=...` argument last.
- `t.launch_with_backend(&fixture, &args, backend)` launches under a `MacOSBackend` the test built
  first, for example to keep a test hook handle (`backend.reply_fault_injector()`) after the session
  owns the backend.
- `t.spawn(&fixture!("loop_counter"), &args)` starts a fixture outside the debugger (stdio null, tagged
  and killed on the deadline like a launch), for tests that attach to a running process; dropping the
  returned `Spawned` kills and reaps it.
- `t.session()` returns a new `Session` with no process whose backend is recorded like a launch's,
  for a test that attaches itself or hands the session to a `Controller`. A failing test saves its
  trace, including what the session's drop did; `ferros_macos::new_session()` records nothing.
- The returned `Debuggee` owns the session and kills the process when dropped, including when
  the test panics. Use `d.pid()`, `d.session()`, `d.stdout()` and `d.stderr()` as needed.
- The fixture's stdout and stderr go to two files in a per-launch temporary directory (stdin is
  `/dev/null`); background threads tail them, and the directory is removed when the `Debuggee`
  is dropped.
- Tests for behaviour that is not implemented yet stay in the suite as `#[ignore = "..."]`
  with a comment naming the issue. The external SIGKILL regressions for held signal
  stops (`tests/native/lifecycle/`) and breakpoint stops (`tests/exceptions.rs`) are enabled,
  including a signal deferred behind a breakpoint (issue #56). Client signal replies
  are answered early under task suspension; delivery decisions remain logical stops
  until resume requeues the selected signal on its original thread.
- `tests/native/signal_tracing.rs` covers selective per-thread signal delivery and a late exception published
  between resume lock sections, as well as private ptrace handshake races (#57): application signals
  arriving before or with the attach/detach SIGSTOP, and dropping a running backend or session
  whose signal stop is already pending. A one-shot diagnostic hook forces actual kernel signal
  requests into the two handshake orderings; the drop cases use naturally pending signals.
- `tests/native/lifecycle/` covers exit status and reaping, signals, interrupt/continue,
  timed waits, launch failures, ownership, drop, and death while stopped (issue #32).
  Process-gone assertions reject zombies.
- When the deadline passes, the harness kills that test's processes and fails the test with a
  "timed out" message. Permission failures fail within a few seconds with signing guidance.
  A test of that deadline calls `t.expire_in(...)` once its processes are up, instead of waiting out
  a deadline long enough to start them on a busy machine.
- Use the `// BREAK: <name>` markers through `fixture.marker_line("<name>")` rather than
  hard-coding line numbers.
- `fixture!("name")` returns a private copy of the built executable and its dSYM, taken once per
  test process under `$CARGO_TARGET_TMPDIR/ferros-fixtures/` (issue #84). Every Cargo command
  removes and recreates the uplifted `target/debug/ferros-fixture-*` files, so a test reading or
  launching that path while another Cargo command runs could find it missing. The copy keeps the
  executable's file name, and `fixture.path()` is the path the loader reports. Copies are keyed
  by Mach-O UUID and DWARF content (line-only rebuilds can keep the UUID), and removed by
  `cargo clean`. `tests/native/fixture_staging.rs` covers this.
- `tests/native/single_step/` covers single-step and per-thread suspension in the backend (issue #33),
  driven through `d.session_mut().backend_mut()`. It finds fixture functions with
  `ferros_tests::symbols::function_address(&mut d, &fixture, "tick")` (any stopped `Session`), which reads the
  executable's Mach-O symbol table (no DWARF) and translates through the Session image mapping.
- `tests/native/backtrace.rs` covers `Session::stack_trace` and the `backtrace`/`bt` command (issue #38):
  call-site lines from the `nested_calls` `call_*` markers, a stop on a function's first instruction,
  a spawned thread's trace ending at its base, a 60-level `recursion` trace under one second, and
  every frame pc in an executable region, an inlined frame in `symbols`, and a stop inside the
  frameless `leaf_mix`, and a stop on the `add sp` and the `ret` of the
  frameless `_frameless_spill` with a stack allocation (issue #130), and a stop in
  `pthread_once`'s `init_routine` that names the static `__pthread_once_handler` in the dyld
  shared cache from that image's symbol table (issue #121).
- `tests/native/code_writes.rs` checks that code the backend writes is what the target executes next
  (issue #80): a `brk` planted over an instruction the `hot_loop` threads have cached stops them.
- `tests/native/breakpoints.rs` covers software breakpoints through `Session` (issue #33): hits and hit
  counts, stepping over a breakpoint on resume, `step_instruction`, consecutive and overlapping
  breakpoints, enable/disable/remove, threads, writes over a trap, and trap removal on detach and
  drop. `Session::read_memory` hides traps, so raw bytes are read through
  `session.backend_mut().read_memory`.
- `transcript::ferros_command()` starts `ferros` with no config file, and with the log and the debug-info cache in a directory of the test's own, never in the real home. A test that starts `ferros` another way (a pseudo-terminal, `ferros-mcp`) sets the variables of `transcript::isolation()`.
- `tests/native/cli.rs` runs the real `ferros` binary (issue #36). `ferros_tests::transcript` builds it once
  per test process with `$CARGO build --package=ferros --message-format=json` and returns an
  ad-hoc signed copy (debugger entitlement) next to it, named after the binary's size and
  mtime, so only the first test process after a build signs it. Set `FERROS_BIN` to use a
  signed binary instead and skip cargo; `just test-integration` builds and signs one and sets it. `transcript::launch_batch(&tag, &fixture, &args, &commands)` runs it with
  `--command`s and returns stdout, stderr and the exit status; `transcript::Interactive` drives it
  over pipes with `send(cmd)`, which returns the output up to the next `(ferros) ` prompt.
  `transcript::launch_batch_with` and `Interactive::launch_with_options` add `launch` options such
  as `--stdin <file>`; `launch_batch_with` can also write bytes to ferros's own stdin (the program
  inherits it in batch mode).
  `transcript::normalize` replaces addresses, pids and thread ids with placeholders. Reserve the
  identifying argument with `t.tag()`: the helpers pass it to the fixture after `--`, and the
  harness kills every process carrying it on the deadline and when the `Tag` is dropped.
- `tests/native/tui/` drives `ferros launch --tui` on a 120x34 pseudo-terminal (issue #813) with
  `ferros_tests::tui_screen::TuiScreen`: `launch(&tag, &fixture)`, `send_keys(bytes)`,
  `wait_for(regex, timeout)` (the first matching row once every key sent is handled, drawn and
  answered by the engine; `wait_for_busy` for a screen shown while a request runs), `row(n)`, `find(text)`, and `dump()`, the whole
  screen grid that every failure message carries. `wait_exit()` returns the status and
  `terminal_modes()` the `stty -a` of the pty as `ferros` left it (a `/bin/sh` wrapper runs it on the
  same terminal). Assert on a row or a match, never a whole screen, pid, thread id, address or time.
- `tests/native/dap.rs` (issue #458), `tests/native/dap_breakpoints.rs` (issue #459) `tests/native/dap_inspect.rs` (issue #460) and `tests/native/dap_zed.rs` (Zed 1.31's recorded request shapes, issue #462) drive `ferros dap` with `ferros_tests::dap_client::DapClient`,
  which starts the same signed binary and decodes its `Content-Length` frames itself.
  `request(command, arguments)` sends a request and returns its response, `wait_event(name)` returns
  the next event of that name, and `received()` lists every message in order. Pass `tag.as_str()`
  as the launched program's last argument so the harness can kill it.
- Scratch files a test creates: `t.scratch_file(stem, suffix)` (or `t.remove_on_cleanup(path)` for a path from
  `scratch::create_dir` / `unique_path`) registers the path with the harness, which removes it (file or
  directory tree) after killing the test's processes on normal completion, on a panic and when the deadline
  fires. A drop guard alone leaks on a deadline because the abandoned worker never unwinds.
- `ferros_tests::arm64` decodes arm64 branches for tests that check where a step leaves the pc.
- `tests/exceptions.rs` covers the Mach exception plumbing (simultaneous stops, port rights, exception
  port restore on detach, failed replies). It reads Mach state through the safe
  `ferros_macos::diagnostics` module, and its two tests that measure the test process's own IPC space
  take an exclusive lock over the file's other tests. It is a separate binary, not a `native`
  module, so tests of other areas cannot change those counts.

## Tests without a real process

`tests/portable/` (`backend_mock/`, `unwind_eh_frame.rs`, `public_enums.rs`,
`error_code_page.rs`, and `failure_report.rs`) launches no process and does not use the harness.
`tests/portable/failure_report.rs` counts the tokens of the largest `failure_report` lines with the
tokenizer of `token_budget` and checks them against the limit `ferros-protocol` keeps.
`tests/portable/unwind_eh_frame.rs` runs the stack unwinder over a synthetic `MockObjectFormat`
image and fake stack memory, pinning that `__eh_frame` FDEs are matched by runtime address.
`tests/portable/backend_mock/` drives `ferros_core::backend::mock::MockBackend`, an in-memory,
scripted backend enabled through the `test-util` feature, to prove the portable `Backend` trait
and the mock work from outside `ferros-core`. With nothing to launch it needs no entitlement,
no fixtures and no `#![cfg(target_os = "macos")]` gate.

`MockBackend::stop_before_next_resume` (and `stop_before_nth_resume`, for a resume inside a
step-over) models a stop that arrives after the session's drain and before the backend checks
its queue: that resume is refused with `BackendError::StopPending`, as the macOS backend does.
The `*_reports_a_stop_that_arrives_after_its_drain` tests and
`step_over_reports_a_stop_that_arrives_before_its_final_continue` cover `resume`,
`step_instruction`, `step_out` and a step-over's final continue (#150); the native race behind
them is the one `lifecycle::replacement_signals_do_not_hide_later_signal_stops` hit under load.
A refused resume sent nothing, so it must lose no state: the next `ResumeRequest` still passes
the signals it held (`signal_of_a_refused_resume_is_passed_by_the_next_resume_with_signal`,
`refused_step_out_keeps_a_signal_carried_for_another_thread`,
`failed_step_instruction_keeps_the_threads_carried_signal`,
`refused_step_over_final_continue_keeps_another_threads_signal`), and a stopped handler's
rendezvous survives a refused step over its breakpoint
(`refused_step_over_keeps_a_stopped_handlers_rendezvous`) or over another one
(`unstarted_step_over_elsewhere_keeps_a_stopped_handlers_rendezvous`). When the session
consumes a handler's return in place of a deferred `resume_with_signal`, its continue passes
the signals that resume still held and drops them from those carried
(`handler_return_continue_passes_a_signal_carried_from_a_deferred_resume`).

Source steps drop stops that belong to no request where they drain or are refused (#148):
a breakpoint stop of a private trap that is gone, of any thread, queued for `start_line_step`
(`step_out_drops_another_threads_stale_trap_stop_queued_before_it`) or for the continue to
the return trap (`step_out_drops_a_stale_trap_stop_queued_for_its_return_continue`) or
refusing the continue from a deeper recursive frame
(`step_out_drops_a_stale_trap_stop_that_refuses_its_recursive_continue`), and an abandoned
step's late `SingleStep` refusing the step's first continue
(`step_out_drops_an_abandoned_steps_completion_that_refuses_its_continue`). A step that starts
at a user breakpoint drops one refusing the continue after the step off it
(`step_out_from_a_breakpoint_drops_a_stale_trap_stop_that_refuses_its_continue`). A queued
stop at an armed breakpoint is still reported
(`step_out_reports_a_real_breakpoint_stop_queued_for_its_return_continue`), and so is one at a
trap the program itself contains (an arm64 `brk #1`, not in the breakpoint table), queued
for `start_line_step` (`step_out_reports_another_threads_program_trap_queued_before_it`) or
for the continue to the return trap
(`step_out_reports_a_program_trap_stop_queued_for_its_return_continue`): only a stop with no
trap instruction of any form left at its address is stale.

Step-overs of breakpoints at the pc drop such a stop too (#158): one reported with the
internal step off a breakpoint, which the drain before the final continue drops
(`step_over_drops_a_stale_trap_stop_reported_with_its_internal_step`), and one refusing the
next step of a step-over with several sites, which is issued again
(`step_over_drops_a_stale_trap_stop_that_refuses_its_next_step`). The same stop at an armed
breakpoint or at a program `brk #1` is still reported at either point
(`step_over_reports_a_real_trap_stop_reported_with_its_internal_step`,
`step_over_reports_a_real_trap_stop_that_refuses_its_next_step`).

So do the internal resumes of a stopped signal handler's return (#165): a stale stop reported
with the handler's return to its rendezvous, or with a hit of its exit trap (a neutral
`MockRuntime` exit source standing in for `__longjmp`), is
dropped and the continue or exit followed on
(`handler_return_drops_a_stale_trap_stop_reported_with_it`,
`handler_exit_drops_a_stale_trap_stop_reported_with_it`); one refusing the reissued continue
or the exit's step is dropped and that resume issued again
(`handler_continue_drops_a_stale_trap_stop_that_refuses_it`,
`handler_exit_step_drops_a_stale_trap_stop_that_refuses_it`). A real trap's stop is still
reported at each point (the matching `*_reports_a_real_trap_stop_*` tests).

`MockBackend::die_refusing_nth_resume` models a target that dies right after a stop refuses
one of its resumes: memory writes then fail, and the terminal event comes after a delay (#155).
The cleanup after the refusal cannot put the traps back, and the death is still what `wait`
reports, for a step over the breakpoint at the pc
(`refused_step_over_on_a_dying_target_reports_its_death`) and for a source step's continue to
its return trap (`refused_step_out_continue_on_a_dying_target_reports_its_death`). A refused
internal resume inside `wait(Some(Duration::ZERO))` keeps to that budget: the session stays
running and the next `wait` reports the death
(`zero_timeout_wait_does_not_block_on_a_dying_targets_refused_continue`).


### Replaying a recorded trace

Every `harness::run` launch wraps its `MacOSBackend` in `RecordingBackend`, writing to memory
(`src/harness/trace.rs`). The saved JSONL trace (see `FERROS_RECORD_DIR` under
[Running the integration tests](#running-the-integration-tests)) replays through
`ferros_core::backend::record::ReplayBackend` on any OS: it checks each call against the next
recorded one and answers with the recorded result. `launch` matches any spec and `wait`
matches on whether a timeout was given; anything else that differs fails with
`BackendError::InvalidState("replay diverged at call #N: the engine called X, but the trace
has Y")`, and `ReplayHandle::finish` reports a divergence the engine swallowed or recorded
calls never made. Replay pairs with `MockObjectFormat`, so only a trace whose session parses no
image file (no symbol, line or frame lookup) replays off the machine that recorded it.

`tests/portable/backend_mock/replay.rs` replays `traces/hello_break_step_exit.jsonl`, recorded on macOS
by `tests/native/replay.rs` from the scenario both share
(`tests/replay_common/scenario.rs`). Re-record it with
`FERROS_BLESS=1 cargo nextest run -p ferros-tests --test native replay::`.

## Debug-info regressions

`tests/native/debuginfo.rs` checks matching and mismatched dSYMs, a standalone plain-Cargo
build with the default unpacked profile, validated cache reuse, tool failures and
timeouts, Session diagnostics and image refresh, and two distinct ASLR launches.
The Cargo-build test uses an isolated temporary package and keeps its object files
until `dsymutil` finishes. It launches no debuggee. Real launches use the normal
harness and verify both the main function and the reported library header addresses.

Lifecycle hardening (#58) covers detach's documented SIGCONT side effect, including a
previously job-control-stopped target; restore errors after teardown; independent reply
and task-resume failures; and reaping ownership across exit, kill, drop and detach.
The harness uses a shared `ChildCleanup` handle: only a detached, unreaped child grants
permission to wait. The real failed Mach-send cleanup is tested with isolated ports in
`ferros-macos`, without launching a fixture.

- `tests/native/exit_watcher.rs` covers a competing debugger thread reaping a tracee before
  its exit watcher (#57): errors remain observable after death and across repeated
  waits, and kill teardown releases backend resources and clears Session ownership.

Stepping race coverage (#71) uses controlled native orderings, with real macOS process
control and real kernel exception messages:

- `exceptions::kept_exception_rights_do_not_grow_during_steps` opens the first worker's
  gate, retains its breakpoint record with `Suspend`, then opens the second worker's
  gate. It checks that the first worker keeps an extra send-right reference during
  repeated step-overs of the second, while total names and send references stay stable.
  It never needs simultaneous traps or another launch.
- `single_step::breakpoint_cancels_a_real_step_without_a_stray_step_stop` steps a planted
  `brk`: the synchronous breakpoint precedes instruction completion. Immediately after
  `wait`, before any resume, MDSCR_EL1.SS is clear and every per-thread suspend count is
  zero. A plain continue produces no stray step.
- `single_step::signal_cancels_a_real_step_without_a_stray_step_stop` (#75) stops at
  the `svc` of a blocking read on arm64. With the socket empty and its writer gated,
  the test waits until Mach reports the stepping thread waiting, with MDSCR_EL1.SS set
  and its peers suspended. A thread-directed SIGUSR1 produces a real signal event
  before the step completes. The test checks the bit and suspend counts at event
  delivery, then releases the writer and requires a clean exit after plain continue.
- `single_step::interrupt_precedes_a_real_instruction_step` pauses publication of a real
  step exception, queues an interrupt first, and requires `Interrupted`. It checks the
  same immediate cleanup, then releases and observes the late real completion below
  Session before continuing without a stray step.
- `single_step::stray_step::` (#1361) sets MDSCR_EL1.SS behind the backend's back
  (`diagnostics::raise_stray_step`), so the kernel raises a real step exception no resume
  asked for. Alone, or two at once, it must not stop a continue; behind a requested step
  it must be dropped; published while stopped it must not refuse the next resume; and an
  interrupt that found it pending must still stop.
- `single_step::late_real_internal_step_is_dropped_after_abandonment` pauses publication
  of the internal step-over's real completion until the one-second Session drive times
  out. An interrupt abandons the plan; after release, publication is acknowledged and
  Session must silently consume the late `SingleStep`, without any intervening resume.
- `single_step::late_trap::` (#1498) pauses publication of the real exception of a `next`'s
  return trap, interrupts that `next`, and releases the pause once another `next` is
  running over the following call. That `next` must run on, never report its own return
  trap and leave no trap behind; a user breakpoint at the same address is still reported.
  The same order for a software or hardware breakpoint of the user's, deleted or disabled
  before its stop is published, must end neither `continue` nor `next`.
- `single_step::late_step::` (#1514) pauses publication of the real completion of an
  instruction step (`stepi`, or one of `next`'s), interrupts it, and publishes the completion
  before the next command, between its drain and its resume, or once it runs. That command
  (`continue`, a run to a location, `next`, `step`, `stepi`, `finish`) must run to its own
  stop, and a breakpoint set where the interrupted step ended is hit at the next arrival.
  When the backend swallowed the late completion itself, the completion of the next `stepi`,
  published behind an interrupt, is still returned.
- `single_step::arrival::` (#1515) interrupts the step that brings a thread to a software or
  hardware breakpoint, before the trap there runs. The next command (`continue`, `next`,
  `step`, `stepi`, `finish`) must report the hit once, and the `continue` after it must reach
  the next breakpoint. On an empty loop, one instruction that branches to itself, every
  second `stepi` must hit the breakpoint again, and `finish` must report a breakpoint at its
  return address. `every_call_is_hit_once_while_another_breakpoint_is_edited` forces
  nothing: four threads of `hot_loop` count their own calls after the breakpoint while the
  program is interrupted and another breakpoint edited, so each hit shows whether one was
  missed or reported twice.
- `single_step::event_batched_with_real_internal_step_is_reported_before_resume` uses a
  narrowly armed hook: once a real step exception arrives, it queues SIGUSR1 to a peer,
  temporarily balances that peer's one thread suspension, receives its real signal
  exception, then restores the suspension. Both kernel events are published together.
  Session must report the signal, leave the stepping pc at the decoded successor of the
  marker instruction, and keep every thread stopped. The hook synthesizes no `StopEvent`
  and is inactive when unarmed.
- `single_step::retained_signal_survives_abandoned_real_step_over_or_is_explicitly_dropped`
  retains worker 1's real thread-directed SIGUSR1 while worker 0 is at a breakpoint.
  Publication of worker 0's internal completion is paused and an interrupt abandons
  that step-over. The next `resume_with_signal` runs worker 1's handler (bitset 2).
  Plain `resume` suppresses it (bitset 0), and a subsequent `resume_with_signal` proves
  the decision was discarded permanently. Both branches acknowledge worker progress
  before requesting the handler snapshot.
- `single_step::detach_cleanup_after_starting_step_releases_suspended_threads` directly
  observes peer suspend counts of one while a real completion is publication-paused,
  then covers both attached Session drop and explicit interrupt/wait/detach, requiring
  a successful child exit. `single_step::backend_drop_releases_directly_observed_step_suspends`
  (#75) drops an attached backend without calling `wait`. A one-shot hook samples a
  known peer's Mach suspend count immediately before detach sends its real private
  SIGSTOP. The count must already be zero there, and the child must exit normally.

- `single_step::handler_return_reissues_a_real_peer_breakpoint_step` (#176) asks the
  backend for thread lists sorted by port name (`ReplyFaultInjector::sort_thread_lists`),
  so the peer Session steps first does not depend on `task_threads` order (#183). It
  sets the publication hook's deadline to the test's stop timeout.
- `single_step::publication_guard_disarms_an_armed_hook` (#183) drops the
  `ReleasePublication` guard while the hook is armed but not yet paused; the next real
  step must be published without a pause.

The four Session mock tests for late abandoned steps, pending events alongside step
completion, and delivery/drop of carried signals remain as fast, isolated complements;
these orderings now also have native coverage above. The completion-winning interrupt
policy branch (`interrupt_requested` with a completed internal step), and scripted
backend failure paths remain unit-test coverage rather than claims about the native
scenarios above. The separate, non-stepping
`simultaneous_breakpoints_on_two_threads_are_both_reported` test still uses bounded
launch attempts; it is not used as setup or evidence for the retained-rights test.

`new_threads_can_run_after_suspend_snapshot`
is the original regression for that snapshot: a thread created after resume now stays
stopped until a later continue, including across a single-step of its pthread entry.
Other threads stay suspended while that entry instruction is restored. A launch that
is still inside dyld holds a later pthread the same way, by stopping at the
executable entry once the library is mapped.
An engine breakpoint on the entry is reported and the newborn stays suspended, and the
backend keeps its own port right to that newborn. Session breakpoints on `_thread_start`
and on the executable entry survive the backend's traps there, and `read_memory` shows the
original instruction under a trap. A step from the launch stop followed by a continue
holds nothing. With the `workqueue` fixture, a reused workqueue thread told to `Continue`
runs its second work item instead of being held.
