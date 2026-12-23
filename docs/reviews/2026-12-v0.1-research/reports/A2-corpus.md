# Track A2: Real-World Open-Source Rust Corpus Compatibility Report

Date: 2026-12-22
Debugger under test: `/opt/homebrew/bin/ferros` (`ferros 0.1.0-beta.3`, signed macOS arm64 release build)
Comparison oracle: `/opt/homebrew/bin/rust-lldb` (`lldb-2103.0.34.407`)
Drivers: `$HOME/ferros-v01-research/corpus/drivers/` (12 repeatable scripts)
Raw transcripts: `$HOME/ferros-v01-research/corpus/logs/`
Minimal repros: `$HOME/ferros-v01-research/corpus/min/` (`dyn_smart_ptr.rs`, `fork_sigchld.rs`, `line_tables_only.rs`)

## Executive Summary

Across 13 real open-source Rust projects on macOS arm64 (dev and release+debug=2 CLIs, Tokio async services, 211 MB `rust-analyzer`, `ruff`, `rayon-demo`, C-FFI `rusqlite`, PyO3 `cdylib` under Homebrew Python 3.15, `egui`/`eframe` Metal GUI, `no_std` `heapless` via `ferros test`, proc-macro + `build.rs`, and child-spawning `just`), Ferros 0.1.0-beta.3 is **already strong on standard Rust binaries** — often outperforming `rust-lldb` on Rust method breakpoints, nested std/struct formatting, and speed/memory — **but hits seven concrete, reproducible failures** that block specific real-world workflows (**Observed**, 2026-12-22):

1. **Crash/hang on raw `fork()` with an active software breakpoint** (`fork_sigchld.rs`): child inherits the parent's `BRK` trap and Mach exception port; `hold_exception` discards `request.task.name` and puts Ferros into an infinite breakpoint loop on the child's thread while the parent hangs in `waitpid`. LLDB passes cleanly.
2. **Complete blocker for `cdylib` and proc-macro debugging under stripped hosts** (`pyo3` under `python3`, `my_macro` under `rustc`): `searched_images()` hard-errors with `NoDebugInfo` when the main executable lacks DWARF instead of setting a pending breakpoint for `dlopen`'d libraries. LLDB resolves both on `dlopen`.
3. **`execve()` kills the debuggee with `SIGTRAP` (signal 5)** (`pyo3` under `/opt/homebrew/bin/python3` launcher): macOS delivers `SIGTRAP` on `execve`, which Ferros does not handle. LLDB stops cleanly with `stop reason = exec` and continues.
4. **Spurious `stopped: signal 20` (`SIGCHLD`) on every child exit** (`just`, `rustc`, `fork_sigchld.rs`): Ferros stops unconditionally whenever any spawned child exits, with no `handle SIGCHLD nostop pass` control. LLDB passes `SIGCHLD` silently.
5. **Tokio `tasks` fails on Tokio 1.32.0 (`mini-redis`)** with `1 Tokio task list(s) could not be read in full` (0 tasks returned) while working on Tokio 1.47.1 (`axum`), because `tokio.rs` assumes sharded `OwnedTasks::lists` instead of Tokio 1.32's unsharded `OwnedTasks::list`.
6. **Qualified function breakpoints stay pending on `debug = "line-tables-only"` (`ruff`) and `debug = 0` (`build.rs`)**: `FunctionIndex` ignores Mach-O `LC_SYMTAB` symbols when DWARF omits `DW_AT_linkage_name` or DWARF is absent. LLDB resolves both via `LC_SYMTAB`.
7. **`Arc<dyn Trait>` and parenthesized `Box<(dyn Trait + Send + Sync)>` fall back to raw fields with `<unrecognized layout>`** (`ripgrep` release, `egui`, `dyn_smart_ptr.rs`), even though single-bound `Box<dyn Trait>` resolves its concrete type via vtable.

Zero **SILENTLY WRONG** Ferros-specific value or line bugs were found after cross-checking against `rust-lldb` and source truth. (An apparent wrong-line / garbage-locals stop on `hello_world_simple::main` in `egui`, compiled with `rustc 1.95.0`, reproduced identically in `rust-lldb` and is a `rustc 1.95.0`/LLVM DWARF prologue/block-range issue.)

---

## 1. Results Matrix (Projects x Checklist)

Legend:
- `OK` = correct
- `HU` = honestly unavailable (e.g., `debuginfo=1` / `line-tables-only` has no variable DIEs, or optimized out)
- `MISS` = missing capability / failed to resolve where LLDB succeeds
- `SW` = SILENTLY WRONG
- `CH` = crash-or-hang (or infinite loop / killed debuggee)
- `SLOW` = too slow (timeout)
- `N/A` = not applicable (e.g., short-lived CLI for attach, non-Tokio binary for `tasks`)

All timing (`TFS` = wall time of minimal first-stop batch or full batch) and peak RSS (`/usr/bin/time -l`) numbers are **rough** because another research track (`matrix/run.py`) ran concurrently on this shared 10-core / 16 GB machine.

| # | Project (Profile) | Debugger | Launch | Attach | Break `file:line` | Break fn (plain/meth/gen/trait) | Step (n/s/fin) | Backtrace | Locals/Args | Nested Values | `catch panic` | Threads / Tasks | Clean Exit | Rough Time / Peak RSS |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 1a | **ripgrep** (dev) | **Ferros** | OK | N/A | OK | OK (all 4) | OK | OK | OK | OK (`Box<dyn>` raw) | OK (armed) | OK / HU (no tokio) | OK (0) | 0.50s TFS / 189 MB |
| 1a | ripgrep (dev) | LLDB | OK | N/A | OK | OK | OK | OK | OK | OK | N/A | OK / N/A | OK (0) | 1.52s / 267 MB |
| 1b | **ripgrep** (rel+dbg2) | **Ferros** | OK | N/A | OK | OK (inlined sites) | OK (inline-aware) | OK (`[inlined]`) | OK + HU (`opt out`) | MISS (`Arc<dyn>`, `Box<(dyn+)>` `<unrecognized layout>`) | OK (armed) | OK / HU | OK (0) | 0.65s TFS / 263 MB |
| 1b | ripgrep (rel+dbg2) | LLDB | OK | N/A | OK | OK | SLOW | OK | SLOW (hung >60s on opt-out `BString`) | SLOW | N/A | OK / N/A | SLOW (timeout) | >60s timeout |
| 2 | **bat** (dev, onig C) | **Ferros** | OK | N/A | OK | OK (incl. C `onig_new`; `Controller::new` lands on `}`) | OK | OK | OK | OK (`BTreeMap`, `Vec`, `Arc`) | OK (armed) | OK (2 thr) / HU | OK (0) | 1.55s full / 451 MB |
| 2 | bat (dev, onig C) | LLDB | OK | N/A | OK | MISS (2 Rust methods pending; C `onig_new` OK) | OK | OK | OK | OK | N/A | OK / N/A | OK (0) | 6.97s / 1149 MB |
| 3 | **mini-redis** (dev, Tokio 1.32) | **Ferros** | OK | OK (live after detach) | OK (async fn) | OK | OK | OK (67 frames) | OK | OK (`Arc<Mutex<State>>`, `Bytes`) | OK (armed) | OK (11 thr) / **MISS** (`tasks` unreadable) | OK (quit/detach) | 0.92s full / 219 MB |
| 3 | mini-redis (dev) | LLDB | OK | N/A | OK | MISS (`Set::parse_frames`, `Db::set` pending) | OK | OK | OK | OK | N/A | OK / N/A | OK (kill) | — |
| 4 | **axum** `key-value-store` (dev, Tokio 1.47) | **Ferros** | OK | N/A | OK (async fn) | OK | OK | OK (112 frames) | OK (`__arg0`/`__arg1` in async fn ctor) | OK (`Arc<RwLock<AppState>>`) | OK (armed) | OK (11 thr) / **OK** (`task 11 running`) | OK (quit) | 1.45s full / 251 MB |
| 4 | axum `key-value-store` | LLDB | OK | N/A | OK | OK | OK | OK | OK | OK | N/A | OK / N/A | OK (kill) | 2.06s / 377 MB |
| 5 | **rust-analyzer** `parse` (dev, 211 MB, `debug=1`) | **Ferros** | OK | N/A | OK | OK | OK | OK (30 frames) | HU (`debug=1`, prints `No variables in scope.`) | HU (`debug=1`) | OK (armed) | OK / HU | OK | 4.06s full (9.11s TFS) / 2.24 GB |
| 5 | rust-analyzer `parse` | LLDB | OK | N/A | OK | OK | OK | OK | HU (`debug=1`) | HU | N/A | OK / N/A | OK | 2.60s / 1.72 GB |
| 6 | **ruff** `check` (dev, `opt=1`, `line-tables-only`) | **Ferros** | OK | N/A | OK | **MISS** (qualified `ruff::commands::check::check` pending) | OK | MISS (unqualified `check`/`run` names) | HU (`line-tables-only`) | HU | OK (armed) | OK / HU | OK | 3.00s full (5.09s TFS) / 975 MB |
| 6 | ruff `check` | LLDB | OK | N/A | OK | **OK** (resolved via symtab) | OK | OK (bare name, symtab match) | HU | HU | N/A | OK / N/A | OK | 1.57s / 1.17 GB |
| 7 | **rayon-demo** `quicksort` (dev) | **Ferros** | OK | N/A | OK (2 monomorphs) | OK (generic + trait impl `Parallel::join`) | OK | OK (27 frames) | OK | OK (`&mut [u32]`) | OK (armed) | OK / HU | OK (0) | 0.91s full / 242 MB |
| 7 | rayon-demo `quicksort` | LLDB | OK | N/A | OK | OK | OK | OK | OK | OK | N/A | OK / N/A | OK (0) | 1.97s / 1290 MB |
| 8 | **rusqlite** `bundled`+`functions` (dev test) | **Ferros** | OK | N/A | OK | OK (C `sqlite3_step` + Rust callback `half`) | OK (C & Rust) | OK (mixed C/Rust 26 frames) | OK (C & Rust) | OK | OK (armed) | OK / HU | OK (0, 1 passed) | 0.40s full / 174 MB |
| 8 | rusqlite `bundled` | LLDB | OK | N/A | OK | OK | OK | OK | OK | OK | N/A | OK / N/A | OK (0) | 3.44s / 623 MB |
| 9 | **PyO3** `word-count` cdylib (Homebrew python3) | **Ferros** | **CH** (killed `SIGTRAP` on `execve`; direct `Python` launches OK) | N/A | **MISS** (hard error: host `NoDebugInfo`) | **MISS** (hard error: host `NoDebugInfo`) | N/A (never hit) | N/A | N/A | N/A | OK (armed) | N/A | **CH** (sig 5 on launcher) | 0.02s / 15.6 MB |
| 9 | PyO3 `word-count` | LLDB | OK (handles `exec`) | N/A | **OK** (pending -> resolves on `dlopen`) | **OK** (pending -> resolves on `dlopen`) | OK | OK (mixed Python/Rust) | OK (`line`, `needle`) | OK | N/A | OK / N/A | OK | 1.28s / 925 MB |
| 10 | **egui** `hello_world_simple` (dev, rustc 1.95.0) | **Ferros** | OK | N/A | OK (incl. UI closure) | OK (`main` hits rustc 1.95.0 line-16 quirk, same as LLDB) | OK | OK (21+ frames wgpu/winit) | OK (at line 15; garbage at line 16 same as LLDB) | MISS (`Arc<(dyn Fn+)>` `<unrecognized layout>`) | OK (armed) | OK / HU | OK (quit) | 4.65s full / 904 MB |
| 10 | egui `hello_world_simple` | LLDB | OK | N/A | OK | OK (same line-16 quirk) | OK | OK | OK (same line-16 quirk) | OK | N/A | OK / N/A | OK (kill) | 3.41s / 3011 MB |
| 11 | **heapless** (`no_std`, via `ferros test`) | **Ferros** | OK (`ferros test`) | N/A | OK | OK (`push_and_pop`, `from_panic`) | OK | OK | OK | OK (`MaybeUninit<[i32; 4]>`) | **OK** (caught panic + msg + line) | OK / HU | OK (0, passed) | 0.12s normal, 0.19s panic / 47 MB |
| 11 | heapless (test binary) | LLDB | OK | N/A | OK | OK | OK | OK | OK | OK | OK (`rust_panic`) | OK / N/A | OK (0) | 0.72s / 146 MB |
| 12a | **proc-macro** (`my_macro` under `rustc`) | **Ferros** | OK (spurious `SIGUSR1`/`SIGCHLD`) | N/A | **MISS** (hard error: `rustc` `NoDebugInfo`) | **MISS** (hard error: `rustc` `NoDebugInfo`) | N/A | N/A | N/A | N/A | N/A | N/A | killed | 0.09s / 120 MB |
| 12a | proc-macro (`rustc`) | LLDB | OK | N/A | **OK** (pending -> resolves on `dlopen`) | **OK** (pending -> resolves on `dlopen`) | OK | OK | OK (`base = 16`) | OK | N/A | OK / N/A | OK | 1.11s / 1105 MB |
| 12b | **build.rs** (`build_script_build`) | **Ferros** | OK | N/A | HU (`debug=0` default) / **OK** (`BUILD_OVERRIDE_DEBUG=2`) | **MISS** (`debug=0` rejects; LLDB uses symtab) / **OK** (`DEBUG=2`) | OK (`DEBUG=2`) | OK (`DEBUG=2`) | OK (`DEBUG=2`) | OK (`HashMap<String, Vec<Config>>`) | OK | OK / HU | OK (0) | 0.03s (`debug=0`) |
| 12b | build.rs | LLDB | OK | N/A | HU (`debug=0`) | **OK** (`debug=0` via `LC_SYMTAB`) | OK (asm) | OK | HU | HU | N/A | OK / N/A | OK (0) | 0.48s / 126 MB |
| 13 | **just** (spawns `sh` + recursive `just`) + `fork_sigchld.rs` | **Ferros** | OK | N/A | OK | OK (`just::run` re-export pending) | OK | OK | OK | OK (`BTreeMap`, `Arc`, `Command`) | OK (armed) | OK / HU | **MISS** (stops on `SIGCHLD` every spawn); **CH** on raw `fork()` with BP | 1.78s / 405 MB |
| 13 | just + `fork_sigchld.rs` | LLDB | OK | N/A | OK | OK | OK | OK | OK | OK | N/A | OK / N/A | **OK** (passes `SIGCHLD`, child runs clean on `fork()`) | 21.88s (`just`) / 1627 MB |

---

## 2. Ranked Failures

### F1. Crash/Hang: Raw `fork()` with an active software breakpoint traps Ferros in an infinite loop on the child's thread (`CH`)
- **Projects**: Minimal repro `$HOME/ferros-v01-research/corpus/min/fork_sigchld.rs` (motivated by Project #13; note `just` uses `posix_spawn`, which avoids this, so `just`'s children ran cleanly).
- **Exact command** (rerun twice, identical result):
  ```sh
  rustc -g $HOME/ferros-v01-research/corpus/min/fork_sigchld.rs -o $HOME/ferros-v01-research/corpus/min/fork_sigchld
  /opt/homebrew/bin/ferros launch --no-tui --capture-output -c 'break hit_me' -c continue -c continue -c locals -c continue -c locals -c quit $HOME/ferros-v01-research/corpus/min/fork_sigchld
  ```
- **Exact output excerpt** (**Observed**, 2026-12-22):
  ```text
  (ferros) continue
  SPAWN_OK
  stopped: signal 20 (thread 4355)
  (ferros) continue
  spawn_status=0
  stopped: breakpoint 1 at 0x10283e1a4 (thread 5923)
    fork_sigchld::hit_me at $HOME/ferros-v01-research/corpus/min/fork_sigchld.rs:10
    10      println!("hit_me: {who}");
  (ferros) locals
  No variables in scope.
  (ferros) continue
  stopped: breakpoint 1 at 0x10283e1a4 (thread 5923)
    fork_sigchld::hit_me at $HOME/ferros-v01-research/corpus/min/fork_sigchld.rs:10
  ```
- **Expected truth**: The forked child should execute `hit_me("child")` and exit with status 0; only the parent should stop at `hit_me("parent")` with `who = "parent"`.
- **Does LLDB get it right?**: **Yes.** `rust-lldb -b -o 'b hit_me' -o run -o c -o quit -- ./fork_sigchld` prints `fork_child exited=true sig=0 raw_status=0` and stops only in the parent at `hit_me(who="parent")`.
- **Root cause** (**Observed** in repo): `crates/ferros-macos/src/exception/stops.rs:246-279` (`hold_exception`) unconditionally drops `request.task.name` (`deallocate_right(request.task.name)` at line 267) without checking whether `request.task.name` matches the debugged parent's Mach task port. Because `fork()` on macOS inherits both COW text pages containing `BRK #0` and the task exception port, the child's `EXC_BREAKPOINT` arrives on Ferros's port. Ferros then restores the original instruction only in the *parent's* task memory, single-steps the *child's* thread, and immediately hits the child's still-patched `BRK #0` forever.
- **Existing issue?**: None found in `issues.json`.

### F2. Blocker (`MISS`): Stripped host executable prevents setting pending breakpoints in `dlopen`'d Rust `cdylib`s and proc-macros
- **Projects**: #9 (`pyo3` `word-count` under Homebrew Python 3.15), #12a (proc-macro `my_macro` under `/opt/homebrew/bin/rustc`).
- **Exact commands**:
  - `$HOME/ferros-v01-research/corpus/drivers/09_pyo3.sh` (log: `logs/09_pyo3_ferros.log`)
  - `$HOME/ferros-v01-research/corpus/drivers/12_proc_macro_build_script.sh` (log: `logs/12_proc_macro_ferros.log`)
- **Exact output excerpt** (**Observed**, 2026-12-22):
  ```text
  (ferros) break compute_answer
  error: No debug information for /opt/homebrew/Cellar/rust/1.100.1/bin/rustc: executable slice has no debug map for dsymutil. Build with debug symbols and split-debuginfo = "packed", or install/run dsymutil to generate a matching dSYM
  (ferros) break lib.rs:5
  error: No debug information for /opt/homebrew/Cellar/rust/1.100.1/bin/rustc: executable slice has no debug map for dsymutil. ...
  ```
  Identical error for `/opt/homebrew/Cellar/python@3.15/.../python3.15` and `.../Python.app/Contents/MacOS/Python`.
- **Expected truth**: `break count_line` / `break compute_answer` / `break lib.rs:5` should register a pending breakpoint and resolve when `word_count.so` or `libmy_macro-*.dylib` (which are built with full DWARF) are `dlopen`'d.
- **Does LLDB get it right?**: **Yes**, on both! `logs/09_pyo3_lldb.log` stops at `word_count::count_line(line="hello world hello ferros hello", needle="hello")` (`lib.rs:26`), and `logs/12_proc_macro_lldb.log` stops at `my_macro::compute_answer(base=16)` (`lib.rs:5`).
- **Root cause** (**Observed** in repo): `crates/ferros-core/src/session/location.rs:245-256` (`searched_images`) unconditionally calls `self.main_image()?`, which propagates `DebuggerError::NoDebugInfo` (from `crates/ferros-macos/src/macho/debuginfo.rs:336`) before `set_breakpoint` can either search loaded libraries with debuginfo or fall back to a pending breakpoint.
- **Existing issue?**: Related closed issues `#598`, `#599`, `#706`, `#774` implemented pending breakpoints for `dlopen`'d libraries, but assumed the main executable itself has debug info. No open issue covers stripped hosts.

### F3. Crash (`CH`): `execve()` kills the debuggee with `SIGTRAP` (signal 5)
- **Projects**: #9 (`pyo3` launched via `/opt/homebrew/bin/python3`, which is a Homebrew wrapper that `execve`s `Python.app/Contents/MacOS/Python`).
- **Exact command**: `$HOME/ferros-v01-research/corpus/drivers/09_pyo3.sh` (log: `logs/09_pyo3_ferros.log`).
- **Exact output excerpt** (**Observed**, 2026-12-22):
  ```text
  launched process 54466
  ...
  (ferros) continue
  process killed by signal 5
  ```
  Control test: launching `.../Python.app/Contents/MacOS/Python` directly (no `execve`) prints `RESULT: 2` and `process exited with status 0`.
- **Expected truth**: `python3 -c 'import word_count; ...'` should execute cleanly and print `RESULT: 2`.
- **Does LLDB get it right?**: **Yes.** `logs/09_pyo3_lldb.log` reports `stop reason = exec` at `dyld`_dyld_start`, and `c` continues into `Python` and hits the `word_count.so` breakpoint.
- **Suspected cause** (**Inferred**): Under `PT_TRACE_ME` / Mach exception tracing on macOS, `execve` delivers `SIGTRAP` (signal 5) to the new image; Ferros does not recognize or suppress/refresh images on `execve`, letting signal 5 terminate the process (`crates/ferros-macos/src/exception/event.rs:90`).
- **Existing issue?**: None found in `issues.json`.

### F4. Usability/Automation Blocker (`MISS`): Unconditional stops on `SIGCHLD` (signal 20) whenever a child process exits
- **Projects**: #13 (`just`, log: `logs/13_just_ferros.log`), #12a (`rustc`, log: `logs/12_proc_macro_ferros.log`, also hits `SIGUSR1` signal 30 from jobserver), and `min/fork_sigchld.rs`.
- **Exact command**: `$HOME/ferros-v01-research/corpus/drivers/13_just.sh`.
- **Exact output excerpt** (**Observed**, 2026-12-22):
  ```text
  (ferros) continue
  CHILD_ONE_OK
  stopped: signal 20 (thread 4099)
  (ferros) bt
  #0 0x00000001818474d0 * in __wait4
  ```
  Happened on every single spawned recipe command (`CHILD_ONE_OK`, `RECURSIVE_JUST_CHILD_OK`).
- **Expected truth**: `SIGCHLD` should be passed through without stopping the debugger by default (or configurable via a `handle` command, which Ferros lacks).
- **Does LLDB get it right?**: **Yes.** `logs/13_just_lldb.log` and `fork_sigchld` under LLDB pass `SIGCHLD` silently without stopping.
- **Root cause** (**Observed** in repo): `crates/ferros-macos/src/exception/event.rs:90` converts every `EXC_SOFTWARE`/`EXC_SOFT_SIGNAL` (including `SIGCHLD`) into `StopEvent::Signal`, and `crates/ferros-core/src/session/lifecycle.rs` has no default pass-through signal policy or REPL signal-handling table (`crates/ferros/src/repl/commands/mod.rs:272-289`).
- **Existing issue?**: None found in `issues.json`.

### F5. Async Regression (`MISS`): `tasks` fails on Tokio 1.32.0 (`mini-redis`) despite working on Tokio 1.47.1 (`axum`)
- **Projects**: #3 (`mini-redis` `3d93b42`, `tokio 1.32.0`, logs: `logs/03_mini_redis_ferros.log` and `logs/03_mini_redis_attach_ferros.log`). Contrast with #4 (`axum`, `tokio 1.47.1`, log: `logs/04_axum_ferros.log`, where `tasks` succeeded and showed `task 11 running (thread 3343) axum::serve::handle_connection::...`).
- **Exact command**: `$HOME/ferros-v01-research/corpus/drivers/03_mini_redis.sh`.
- **Exact output excerpt** (**Observed**, 2026-12-22):
  ```text
  (ferros) tasks
  1 Tokio task list(s) could not be read in full
  ```
  Occurred both on `attach` (idle server) and while stopped inside `<mini_redis::cmd::set::Set>::apply` on a worker thread actively polling a spawned connection task.
- **Expected truth**: At least 1 running task (`Listener::run::{closure#0}::{closure#0}`) should be listed.
- **Does LLDB get it right?**: N/A (LLDB has no Tokio task inspector).
- **Root cause** (**Observed** in repo + Tokio 1.32.0 source): `crates/ferros-core/src/async_rt/tokio.rs:462-463` assumes `OwnedTasks` is always sharded with a `lists: Box<[Mutex<LinkedList>]>` field (`member(self.types, list.ty, "lists")?`). In `tokio-1.32.0/src/runtime/task/list.rs:57-62`, `OwnedTasks` has a single unsharded `list: CountedLinkedList<...>` field, so `list_heads` returns `None` and increments `unreadable`. (Docs and `AGENTS.md` claim "Tokio, stable 1.x".)
- **Existing issue?**: None found in `issues.json`.

### F6. Breakpoint/Symbol Gap (`MISS`): Qualified function breakpoints fail on `debug = "line-tables-only"` (`ruff`) and `debug = 0` (`build.rs`)
- **Projects**: #6 (`ruff`, `[profile.dev] debug = "line-tables-only"`, log: `logs/06_ruff_ferros.log`), #12b (`build_script_build` default `debug = 0`, log: `logs/12_build_script_ferros.log`), and minimal repro `$HOME/ferros-v01-research/corpus/min/line_tables_only.rs`.
- **Exact command**:
  ```sh
  rustc -C debuginfo=line-tables-only $HOME/ferros-v01-research/corpus/min/line_tables_only.rs -o $HOME/ferros-v01-research/corpus/min/line_tables_only
  /opt/homebrew/bin/ferros launch --no-tui --capture-output -c 'break line_tables_only::inner::work' -c 'break line_tables_only.rs:4' -c continue -c bt -c continue $HOME/ferros-v01-research/corpus/min/line_tables_only
  ```
- **Exact output excerpt** (**Observed**, 2026-12-22):
  ```text
  (ferros) break line_tables_only::inner::work
  breakpoint 1 at line_tables_only::inner::work (pending: no function matching `line_tables_only::inner::work` in the loaded images; it may resolve when a library loads)
  ...
  (ferros) bt
  #0 0x00000001043f49e8 * in work at .../line_tables_only.rs:4
  ```
  Same on `ruff`: `break ruff::commands::check::check` stayed pending and `bt` showed unqualified `check`, `run_command`, `run`, `main`.
- **Expected truth**: `break ruff::commands::check::check` and `break line_tables_only::inner::work` should resolve to the function's entry/post-prologue address (and `break build_script_build::generate_config` should resolve via `LC_SYMTAB` when `debug = 0`).
- **Does LLDB get it right?**: **Yes**, on both `ruff` (`logs/06_ruff_lldb.log`: `Breakpoint 2: where = ruff'check + 80 at check.rs:43:17`) and `build_script_build` (`logs/12_build_script_lldb.log`: `Breakpoint 2: where = build_script_build'build_script_build::generate_config`).
- **Root cause** (**Observed** in repo): `crates/ferros-core/src/symbols/functions.rs:18-22, 528-580` indexes function names solely from DWARF `DW_AT_linkage_name` or enclosing-namespace `DW_AT_name`, never consulting the Mach-O `LC_SYMTAB` demangled symbol at `low_pc` when `line-tables-only` omits linkage names and namespaces.
- **Existing issue?**: None found in `issues.json`.

### F7. Pretty-Printer Fallback (`MISS`): `Arc<dyn Trait>` and multi-bound `Box<(dyn Trait + Send + Sync)>` print `<unrecognized layout>`
- **Projects**: #1b (`ripgrep` release, log: `logs/01_ripgrep_release_ferros.log`), #10 (`egui`, log: `logs/10_egui_ferros.log`), and minimal repro `$HOME/ferros-v01-research/corpus/min/dyn_smart_ptr.rs`.
- **Exact command** (rerun twice):
  ```sh
  rustc -g $HOME/ferros-v01-research/corpus/min/dyn_smart_ptr.rs -o $HOME/ferros-v01-research/corpus/min/dyn_smart_ptr
  /opt/homebrew/bin/ferros launch --no-tui --capture-output -c 'break inspect' -c continue -c locals -c continue $HOME/ferros-v01-research/corpus/min/dyn_smart_ptr
  ```
- **Exact output excerpt** (**Observed**, 2026-12-22):
  ```text
  b_single: alloc::boxed::Box<dyn dyn_smart_ptr::Greeter, ...> = dyn_smart_ptr::Hello(10) (type inferred from vtable methods) #1
  b_multi: alloc::boxed::Box<(dyn core::ops::function::Fn<(), Output=i32> + core::marker::Send + core::marker::Sync), ...> = ... { pointer: 0x1, vtable: 0x102b4c050 -> [...] } <unrecognized layout>
  a_single: alloc::sync::Arc<dyn dyn_smart_ptr::Greeter, ...> = ... { ptr: NonNull { pointer: *const ArcInner<dyn ...> { pointer: 0x1032cd3e0, vtable: ... } }, ... } <unrecognized layout>
  a_multi: alloc::sync::Arc<(dyn core::ops::function::Fn<(), Output=i32> + ...), ...> = ... <unrecognized layout>
  ```
- **Expected truth**: `b_multi`, `a_single`, and `a_multi` should format as `Arc(strong: 1, weak: 0) Hello(30)` / resolved trait object rather than dumping raw `NonNull`/`PhantomData`/`Global` fields with `<unrecognized layout>`.
- **Does LLDB get it right?**: Partially — LLDB prints `strong=1, weak=0` for `Arc` (without resolving the concrete `dyn` type) and does not emit `<unrecognized layout>`.
- **Root cause** (**Observed** in repo):
  1. `crates/ferros-core/src/values/pretty/dyn_trait.rs:24-28` checks `boxed.starts_with("dyn ")`, missing parenthesized multi-bound trait objects `(dyn ... + ...)`.
  2. `crates/ferros-core/src/values/pretty/shared.rs:178-185` (`shared_layout`) only handles thin pointers (`Arc<Sized>`) and slice fat pointers (`{ data_ptr, length }`), returning `None` for trait-object fat pointers (`{ pointer, vtable }`).
- **Existing issue?**: `#390` (closed) added trait-object vtable resolution, but left these two gaps.

### Minor UX/Diagnostic Notes (Non-Blocking)
- **Trivial constructor breakpoint lands on closing brace** (`02_bat`, `Controller::new` -> `controller.rs:39` `}`): when `lessopen` is disabled, `Controller::new` is a struct literal with no statements before the return; prologue-skipping lands on `}`.
- **Ambiguous function breakpoint hint** (`01_ripgrep`, `break Config::default`): lists all 15 candidates cleanly, but prints `hint: Use a line inside a function body, or break on the function name.` even though the user already passed a function name.
- **`debug=1` / `line-tables-only` locals message** (`05_rust_analyzer`, `06_ruff`): prints `No variables in scope.` rather than indicating the compilation unit has no variable debuginfo.
- **Re-exported function names** (`13_just`, `break just::run`): stays pending because DWARF records the defining path `just::run::run`, not `pub use` aliases.

---

## 3. What Worked Well (Including Wins Over `rust-lldb`)

- **Rust inherent/generic/trait method breakpoints**: Ferros resolved `bat::controller::Controller::new`, `bat::controller::Controller::run_with_error_handler`, `mini_redis::cmd::set::Set::parse_frames`, and `mini_redis::db::Db::set` on the first try. **`rust-lldb` failed to resolve all four** (leaving them pending) due to Rust v0 angle-bracket mangling (`<T>::method`).
- **Optimized release + `debug=2` debugging (`ripgrep` release)**: Ferros completed the full breakpoint + inline-aware stepping + locals + unwind script in **0.90s (277 MB RSS)** and honestly reported `mode = <unavailable: optimized out>`. **`rust-lldb` timed out (>60s)** trying to format an optimized-out `BString` with garbage length `4294967295`.
- **Deep async and GUI unwinding**: Cleanly unwound **112 frames** in `axum` (Tower/Hyper/Tokio), **67 frames** in `mini-redis`, **21+ frames** in `egui`/`eframe`/`wgpu`/`winit` on macOS Metal, and **26 mixed C/Rust frames** in `rusqlite` (`sqlite3_step` -> Rust callback `half` -> `sqlite3_step`).
- **Live `attach` + `detach` (`mini-redis`)**: Attached to a running 11-thread Tokio server, set a breakpoint in an `async fn`, hit it on a worker thread, inspected `Arc<Mutex<State>>` and `Bytes`, detached cleanly, and left the server alive and serving `GET` requests.
- **`ferros test` + `catch panic` (`heapless`)**: Built and launched the `no_std` unit-test binary in 0.12–0.19s, caught `from_panic` with the exact panic message (`called Result::unwrap() on an Err value: CapacityError`) and source line, and let the `#[should_panic]` test pass on `continue`.
- **Very large binaries (`rust-analyzer` 211 MB, `ruff`)**: Handled both in 3–4s (975 MB / 2.24 GB RSS) with accurate stepping, breakpoints, and `[inlined]` frames.
- **Speed and memory**: On nearly every project (`ripgrep`, `bat`, `axum`, `rayon-demo`, `rusqlite`, `egui`, `heapless`, `just`), Ferros was faster and used 1.5x–5x less peak RSS than `rust-lldb` (e.g., `egui`: 904 MB vs 3011 MB; `just`: 1.78s / 405 MB vs 21.88s / 1627 MB; `rusqlite`: 0.40s / 174 MB vs 3.44s / 623 MB).

---

## 4. What Was Left Out and Why

- **`attach` on short-lived CLIs and unit tests** (`ripgrep`, `bat`, `rust-analyzer`, `ruff`, `rayon-demo`, `rusqlite`, `heapless`, `just`, `build.rs`): these exit in milliseconds unless paused; `attach` was tested end-to-end on `mini-redis-server` (which stays alive under load).
- **`onig_new` hit in `bat`**: `02_bat.sh` passed `--color=never`, which bypasses syntax highlighting; `break onig_new` resolved to `onig_sys-69.9.3/oniguruma/src/regcomp.c:7746` cleanly, and full C-FFI execution + stepping + Rust-callback-from-C unwinding was exercised in `rusqlite` (`sqlite3_step` + `half`).
- **Step latency micro-benchmarks**: Not separately timed per-step because another track ran concurrently on the shared machine; rough end-to-end batch times and RSS are reported above, and `rust-analyzer`'s and `ruff`'s `target/` directories were preserved untouched for the lead to re-measure.

---

## 5. Project Commits, Profiles, and `rustc` Versions

| # | Project | Repo / Path | Commit | Tag / Ref | Profile Built | `rustc` Version |
|---|---|---|---|---|---|---|
| 1 | ripgrep | `corpus/ripgrep` | `669cb4c755db20b26c3af3d923c042ae224c7496` | `16.0.0` | default `dev` AND `release` with `CARGO_PROFILE_RELEASE_DEBUG=2` | `rustc 1.100.1 (20ddd0171 2026-11-25) (Homebrew)` |
| 2 | bat | `corpus/bat` | `a1a7917e6bdceb8ba0563254b339935df914c9db` | `v0.27.0` | default `dev` (includes `onig_sys` C dep) | `rustc 1.100.1 (Homebrew)` |
| 3 | mini-redis | `corpus/mini-redis` | `3d93b42bc363220f85af4fc9e1bebd35b588a4a3` | `master` (switched from `v0.3.0` which used Tokio 0.3.1; `master` uses Tokio 1.32.0) | default `dev` | `rustc 1.100.1 (Homebrew)` |
| 4 | axum | `corpus/axum` | `c59208c86fded335cd85e388030ad59347b0e5ae` | `axum-macros-v0.5.1` (`example-key-value-store`, Tokio 1.47.1) | default `dev` | `rustc 1.100.1 (Homebrew)` |
| 5 | rust-analyzer | `corpus/rust-analyzer` | `93f48034d8e96a3428438ad77da548025550bf84` | `2026-12-21` | project default `dev` (`debug = 1`, `split-debuginfo=unpacked`; 211 MB binary; `target/` preserved) | `rustc 1.100.1 (Homebrew)` |
| 6 | ruff | `corpus/ruff` | `9c57bfb5156c57d704518ceee4fbbc39545a5ace` | `0.17.8` | project default `dev` (`opt-level = 1`, `debug = "line-tables-only"`; `target/` preserved) | `rustc 1.100.0` (via `rust-toolchain.toml`) |
| 7 | rayon | `corpus/rayon` | `c9ced185ae3508246a9eb70c8407a1199bb1b77f` | `v1.12.0` (`rayon-demo`) | default `dev` | `rustc 1.100.1 (Homebrew)` |
| 8 | rusqlite | `corpus/rusqlite` | `2bf39cdd95c32d5eb83dd98acda531ac9acbd1b4` | `v0.44.0` (`--features "bundled functions"`) | default `dev` test binary | `rustc 1.100.1 (Homebrew)` |
| 9 | pyo3 | `corpus/pyo3` | `f168538672f2c32e32f7c1b702a502ee92de1edf` | `v0.30.1` (`examples/word-count` cdylib, Homebrew Python 3.15.3) | default `dev` | `rustc 1.100.1 (Homebrew)` |
| 10 | egui | `corpus/egui` | `4c9460b644b27168d16fdadf646f4390aab2250f` | `0.38.1` (`hello_world_simple`) | default `dev` | `rustc 1.95.0` (via `rust-toolchain`) |
| 11 | heapless | `corpus/heapless` | `ca95c4beaf7340d678acefe44817e87547a9b8b4` | `v0.9.3` | default `dev` (`ferros test --lib`) | `rustc 1.100.1 (Homebrew)` |
| 12 | proc-macro & build.rs | `corpus/proc_macro_demo` | local standalone workspace | N/A | default `dev` (`build.rs` `debug=0`) + `CARGO_PROFILE_DEV_BUILD_OVERRIDE_DEBUG=2` | `rustc 1.100.1 (Homebrew)` |
| 13 | just | `corpus/just` | `debd90f78f42da6b74bfd405435ed4c9fe5d84dd` | `1.60.0` | default `dev` | `rustc 1.100.1 (Homebrew)` |
