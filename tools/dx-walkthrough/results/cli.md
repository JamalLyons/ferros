# CLI walkthrough (W2, issue 761)

- Date: 2026-12-09
- Ferros commit: `0b29e9b` (trunk), branch `t3/dx-walkthrough-cli-761`
- macOS: 27.2.1 (26B131), arm64. Developer Mode enabled. Xcode 27.2.0.
- Rust: `rustc 1.100.0 (0ef1bc386 2026-11-09)`
- `ferros --version`: `ferros 0.1.0-alpha.0` (from `just install`, `~/.cargo/bin/ferros`)
- Projects:
  - Demo: `tools/dx-walkthrough/demo` (`cargo build --manifest-path tools/dx-walkthrough/demo/Cargo.toml`). Markers from `rg -n 'BP-' tools/dx-walkthrough/demo`; on this commit `BP-VALUES` is `main.rs:206`, `BP-HITS` `main.rs:113`, `BP-LOG` `main.rs:114`, `BP-TICK` `main.rs:175`.
  - Real project: `~/Developer/Personal/convex-typegen` (`convex-typegen` bin, plain `cargo build`; `opt-level = 1`, deps `opt-level = 2`, `panic = "abort"`, rayon). Run as in #40: `ferros launch --cwd examples/basic target/debug/convex-typegen -- --schema convex/schema.ts --convex-dir convex --output /tmp/dxw/ct-out.rs`.
  - The walkthrough doc's own `$FERROS_DEMO` project (I8, I9).
- Driven from a terminal only: `env -i ... zsh -f` for install, a Python pty driver for the interactive REPL and Ctrl-C, stdin pipes for JSON-lines and `ferros rpc`.
- Evidence (git-ignored, under `tools/dx-walkthrough/results/`): `raw-*.txt` transcripts per session, traces `trace.jsonl` (R33), `r21-dlopen-function.jsonl` (F4), `ct-ambiguous-lib.jsonl` (F2), `ct-next-thread-gone-{1..4}.jsonl` (F1).

## Summary

| Surface | pass | partial | fail | n/a |
|---|---|---|---|---|
| Install I1-I12 | 12 | 0 | 0 | 0 |
| REPL R1-R34 (demo) | 31 | 2 | 1 | 0 |
| `--json` J1-J9 | 9 | 0 | 0 | 0 |
| JSON-lines L1-L10 | 10 | 0 | 0 | 0 |
| `ferros rpc` P1-P12 | 12 | 0 | 0 | 0 |
| REPL on convex-typegen (14 rows) | 10 | 1 | 1 | 2 |

- **C1** (install and CLI docs on a non-fixture project): met with findings. Every step of installation.mdx, signing.md, walkthrough.md and cli.md ran as written; walkthrough output matched line for line. Failures: F1, F2 (convex-typegen), F3 (stepping.mdx contradicts the engine).
- **C2, REPL half**: partial. Break on panic, hit-count and value conditions, logpoints, a breakpoint in the linked library, a `file:line` breakpoint in the dlopen'ed library (pending then resolved), `next`/`finish` over `std::thread::scope` and over rayon (no hang: #585 holds), and the inlined-frame banner all work. A function breakpoint in a library that is not loaded yet is rejected instead of pending (F4). `next` over the rayon call fails intermittently with an error (F1). walkthrough.md documents none of the Phase 3.5 features (F5-F8).
- **C3**: met. `--json` batch, interactive JSON-lines and `ferros rpc` each drove launch, break, continue, step, locals, print, `expand_value`, detach or kill as documented.

## 1. Install

| # | Result | Notes | Finding |
|---|---|---|---|
| I1 | pass | `sw_vers` 27.2.1, `uname -m` arm64, `rustc 1.100.0`, `xcode-select -p` `/Applications/Xcode-27.2.0.app/...`, `Developer mode is currently enabled.` | |
| I2 | pass | `just install` from `env -i` zsh: 17 s, `Installed signed ferros to /Users/.../.cargo/bin/ferros`, no sudo prompt. Replaced the older Dec 6 binary. Build prints a `ferros-core` warning: `unused import: crate::objfile::ByteOrder`. | F10 |
| I3 | pass | `codesign -d --entitlements -` lists `com.apple.security.cs.debugger` `true`. `which ferros` is `~/.cargo/bin/ferros` in the clean shell. | |
| I4 | pass | `ferros 0.1.0-alpha.0`; help lists launch, attach, dap, rpc, find-logs, help. | |
| I5 | pass | `just install /tmp/dx-ferros/ferros` and `FERROS_INSTALL_PATH=/tmp/dx-ferros/f2 just install` both wrote signed binaries with the entitlement; `/tmp/dx-ferros` removed. | |
| I6 | pass | `target/debug/ferros launch` prints `warning: .../target/debug/ferros lacks com.apple.security.cs.debugger ...` then `error: Permission denied: task_for_pid() failed with KERN_FAILURE, but process <pid> exists.`, exit 1. After `just sign-debugger target/debug/ferros` it launches, exit 0. | |
| I7 | pass | `cargo run -p ferros -- launch --command ...` on `nested_calls`: `level_a` at `nested_calls.rs:41`, `bt` 9 frames, `next` to 42, `step` into `level_b:33`, `finish` back to 42, `killed process`, exit 0. | |
| I8 | pass | Stops at lines 8, 9, 3, 9 (finish), 10; `result: 41`, `hello 4 two 20 36 -1`, `process exited with status 0`, exit 0. | |
| I9 | pass | Every `locals`, `up`, `frame`, `print`, `globals`, `down` line matched the doc's text exactly, types included. | |
| I10 | pass | `ferros find-logs` prints `~/.ferros`; `--log-level debug --log-file /tmp/dx.log` wrote 14 lines, nothing logged to the terminal. | |
| I11 | pass | Default run exits 0 with every `path:` line as in demo/README.md; `--panic` exits 101. | |
| I12 | pass | `pgrep -fl dx-demo`, `pgrep -fl ferros-fixture-` print nothing (exit 1). | |

Leftover check after the install session: `pgrep -fl dx-demo; pgrep -fl convex-typegen; pgrep -fl ferros-fixture-`: all empty, exit 1.

## 2. REPL (demo)

| # | Result | Notes | Finding |
|---|---|---|---|
| R1 | pass | Interactive (pty): `launched process <pid>`, `Type 'help' ...`, `(ferros)`. `help` lists the same 32 commands, in the same order, as cli.md's table. `help break` prints the clause and condition grammar. | |
| R2 | pass | `break dx_demo::main` then `continue`: `stopped: breakpoint 1 at 0x... (thread ...)`, `dx_demo::main at .../src/main.rs:186` and the source line. | |
| R3 | pass | `break main.rs:206` and `break src/main.rs:243` each resolve; both print `breakpoint <id>: 2 locations` (two `is_stmt` rows, #766). | #766 |
| R4 | pass | `inventory`, `numbers` `[1, ... 16] (len: 16, capacity: 16)`, `stock` 3 entries, `maybe` `Some(["a", "b"] (len: 2, capacity: 2))` (plus `mode`). | |
| R5 | pass | `inventory.owner: alloc::string::String = "ferros"`, `numbers[3]: u64 = 4`, `stock["bolts"]: u32 = 40`, `maybe ... = Some(["a", "b"] (len: 2, capacity: 2))`. | |
| R6 | partial | Works: `expand_value 2 0 4` prints `[0]: u64 = 1` .. `[3]: u64 = 4`; `expand_value 3` prints the 3 map entries; after `continue` the same handle is rejected: `error: value handle is not from the current stop`. But text `locals`/`print` never show a handle, so the user has to run `--json` first or guess that handles count up from 1. | F9 |
| R7 | pass | `globals dx_demo` lists `dx_demo::BANNER: &str = "dx-demo" @ 0x...`; `print BANNER` gives `BANNER (static dx_demo::BANNER): &str = "dx-demo"`. | |
| R8 | pass | At `BP-STEP-CALL`: `step` stops at `describe` `main.rs:79` (`BP-STEP-IN`), `finish` back to `main.rs:212`, `next` to 213. | |
| R9 | pass | `b`, `c`, `bt 3`, `f`, `f 1`, `p inventory`, `fin`, `n`, `d 1` each behave as their full command. | |
| R10 | pass | From `f 1`, `up` selects `#2 ... call_once`, `locals` `No variables in scope.`, `down` returns to `#1 ... * in dx_demo::main`, `locals` shows main's. From frame 0 `up` prints `#1 ... * in dx_demo::main`. | |
| R11 | pass | `catch` `catch panic: off`, `catch panic` `catch panic: on`; `continue` stops `stopped: panic: dx-demo panic: --panic at .../main.rs:166 (thread ...)` with the source line. `bt` shows 5 panic runtime frames then `#5 ... * in dx_demo::explode at src/main.rs:166` (selected). | |
| R12 | pass | `--caught-panic`: one stop at `BP-PANIC`, `continue` runs to `done`, exit 0. After `catch panic off` and `run`, no stop, exit 0. | |
| R13 | pass | After the exit, `run` prints `launched process <pid> (stopped at entry; address breakpoints were cleared)`; `continue` stops at the panic again. | |
| R14 | pass | `break dx_demo::accumulate hits == 4`: one stop, `step: u32 = 3`; `breakpoints` shows `hits=4 if hits == 4`. | |
| R15 | pass | Fresh `hits % 3`: stops at `step` 2, 5, 8. `condition <id> hit >= 9` on a fresh breakpoint: stops at `step` 8, 9. `hits == 2` then `condition 1 clear`: every hit stops (1, 2, 3). | |
| R16 | pass | `break main.rs:113 if step == 7` (2 locations, #766): one stop, `step: u32 = 7`, `*running: u64 = 42`. | #766 |
| R17 | pass | `break main.rs:113 if step +`: `error: expected <path> <op> <literal> with an operator ==, !=, <, <=, > or >=, got step +`; `breakpoints` shows none. | |
| R18 | pass | 10 lines `log 1: step=N running=M`, `step=0 running=0` to `step=9 running=90`, no stop, exit 0. | |
| R19 | partial | At the entry stop `images` lists only `dx-demo` and `/usr/lib/dyld` (dyld has not loaded the linked library yet, so the CHECKLIST expectation is wrong here), and `break dx_shared_checksum` fails: `error: no function matching dx_shared_checksum`. `break shared.rs:15` goes pending and resolves; the stop shows `dx_shared_checksum at libs/shared.rs:15` with `index`, `total` in `locals`. After a stop in `main`, `images` lists `libdx_shared.dylib` and `break dx_shared_checksum` prints `... at libs/shared.rs:12 in libdx_shared.dylib`. | F4 |
| R20 | pass | `break plugin.rs:8` at entry: `pending: no source file matching plugin.rs has line information`; `continue` stops in `dx_plugin_transform at libs/plugin.rs:8`, `value: u64 = 14`; `images` now lists `libdx_plugin.dylib`; `breakpoints` shows 2 sites `in libdx_plugin.dylib`. The pending reason does not say the file may appear when a library loads. | F4 |
| R21 | fail | `break dx_plugin_transform` at entry and after a stop in `main`: `error: no function matching dx_plugin_transform`; no breakpoint is created, so it can never resolve. Before the program starts, the same command is pending (`the program is not running`). Trace `r21-dlopen-function.jsonl`. | F4 |
| R22 | pass | `next` at `BP-SCOPE-CALL` stops at `BP-AFTER-SCOPE` (225) at once; `print total` = 136. | |
| R23 | pass | `finish` at `BP-SCOPE-ENTER` returns to `main.rs:224`; no hang, no worker stop. | |
| R24 | pass | `break main.rs:95` stops on a worker; `threads` lists 5 with `*` on the stopped one; each `continue` stops on a different worker (4 hits); `thread 1` and `thread --id <tid>` select. | |
| R25 | pass | Banner `dx_demo::scale at src/main.rs:71`; first `down` `error: already at the newest frame`; `bt` `#0 ... * in dx_demo::scale ... [inlined]`, `#1 ... in dx_demo::main at src/main.rs:215`; `locals` `value: u64 = 12`, `factor: u64 = 3`; `up` selects `main` with main's locals; `down` back to `scale`. (2 locations, #766.) | |
| R26 | pass | `--cwd /tmp` launches and stops in `main`. A relative program path resolves against ferros's own working directory, not `--cwd`. | |
| R27 | pass | `--env DX_PLUGIN=<path>` prints `[dx-demo] dlopen <that path>`; `--env DX_PLUGIN=/nonexistent` falls back to the build path, exit 0. | |
| R28 | pass | `ferros attach <pid>`, stop at `BP-TICK`, `print tick` 2, `print history` `[0, 10] (len: 2, capacity: 4)`, `detach` `detached from process <pid>`; dx-demo kept ticking (state `SN`, tick 5 two seconds later). Killed by pid. `status` right after attach says `at entry` though the process was mid-run. | F11 |
| R29 | pass | `detach --suspended`: `detached from process <pid>; it stays stopped until it gets SIGCONT`, `ps` `TN`; after `kill -CONT` `SN`; attach again and `quit`: `detached from process <pid>`, keeps running. | |
| R30 | pass | `--capture-output`: stdout carries only `launched`, `(ferros) continue`, `process exited`, `(ferros) quit`; all `[dx-demo]` lines on stderr. | |
| R31 | pass | `-- --loop 60`, `continue`, Ctrl-C after ~20 ticks: `stopped: interrupted`; `bt` in `__semwait_signal` / `dx_demo::run_loop`; `kill` `process killed by signal 9`; `quit`. | |
| R32 | pass | `No breakpoint with id 99`, `no frame 99 (the stack has 12 frames)`, `no variable or static named 'nope' in the selected frame`, `no thread with index 99 (the process has 1)`, `unknown command 'foo' (try 'help')`; session continues. | |
| R33 | pass | `FERROS_RECORD_TRACE=tools/dx-walkthrough/results/trace.jsonl` wrote 399 JSONL lines starting `{"type":"header","version":1,"architecture":"arm64"}`. | |
| R34 | pass | `pgrep -fl dx-demo` empty after every REPL session. | |

Leftover check after the REPL sessions: all three `pgrep` empty, exit 1.

## 3. `--json` batch and command

| # | Result | Notes | Finding |
|---|---|---|---|
| J1 | pass | `launched` event, one `response` per command, `continue`/`next`/`step`/`finish` return `"type":"stop"` (79, 81, then back in `main` 212, then `call_once`), `quit` `{"action":"killed"}`, exit 0. | |
| J2 | pass | `--batch` file with `#` comment lines, an indented comment and a blank line: same lines, comments ignored. | |
| J3 | pass | `print numbers` carries `children_handle: 1`; `expand_value 1 0 4` returns `total: 16` and children `1`..`4`; `expand_value 2` in that run is `stale_handle`. Handles are numbered per stop in request order, so the same command list gives the same numbers on every run, and a `locals` before `print` shifts them (numbers is 2 after `locals`). | |
| J4 | pass | All `[dx-demo]` lines are `output` events (`stream` stdout/stderr); stderr from ferros is empty. | |
| J5 | pass | `stop` with `reason: "panic"`, `detail: "dx-demo panic: --panic"`, location `dx_demo::explode`. | |
| J6 | pass | 10 `log` events `step=0`..`step=9`, then `stop` `reason: "exited"`, exit 0. cli.md did not mention `log` events in batch: fixed. | (doc fix) |
| J7 | pass | `error` line `code: "breakpoint_not_found"`, `detail: {"breakpoint_id": 99}`; exit 1. | |
| J8 | pass | `attached`, breakpoint, stop at `run_loop:175`, `print tick` 2, `detach` `{"action":"detached"}`; dx-demo kept ticking. Killed by pid. | |
| J9 | pass | `pgrep -fl dx-demo` empty. | |

Leftover check after `--json`: all three `pgrep` empty, exit 1.

## 4. Interactive JSON-lines

| # | Result | Notes | Finding |
|---|---|---|---|
| L1 | pass | `{"version":1,"kind":"response","id":1,"command":"break","type":"breakpoint","data":{...}}`. | |
| L2 | pass | `continue` answers `type: "status"`, `state: "running"` at once, then `continued`, `output`, `stopped` events. | |
| L3 | pass | `locals`, `print` `stock`, `expand_value` `{"handle":3,"start":0,"count":2}` returns 2 of `total: 3`; structured `print` `{"path":"numbers[3]"}` = 4. | |
| L4 | pass | From `BP-STEP-CALL`: `step` stopped in `describe:79`, `finish` `main:212`, `next` `main:213`, each `status` running then `stopped`. | |
| L5 | pass | `-- --loop 60`: `continue`, `status` while running (`state: "running"`), `break main.rs:175` answered while running, `stopped` follows; `disable` and `delete` also served. | |
| L6 | pass | `interrupt` with an id while running answered with `type: "stop"`, `reason: "interrupted"`. | |
| L7 | pass | `{not json`: `{"kind":"error","id":null,...,"code":"parse_error","message":"key must be a string at line 1 column 2"}`; next request served. | |
| L8 | pass | `delete 99`: `kind: "error"`, `code: "breakpoint_not_found"`, `detail: {"breakpoint_id": 99}`. | |
| L9 | pass | `kill` with an id answers `type: "stop"`, `reason: "killed"` (no separate `exited` event, as interface-layer.md says); closing stdin ends ferros with exit 0. Running to the end instead gives an `exited` event. | |
| L10 | pass | `pgrep -fl dx-demo` empty. | |

Leftover check after JSON-lines: all three `pgrep` empty, exit 1.

## 5. `ferros rpc`

| # | Result | Notes | Finding |
|---|---|---|---|
| P1 | pass | `event/launched` `{"version":1,"pid":...,"pending_breakpoints":[]}`. | |
| P2 | pass | `{"file":"main.rs","line":206}`, `{"function":"dx_demo::describe"}` and `{"args":"main.rs:243"}` each return `result` with `type: "breakpoint"`. | |
| P3 | pass | `hit_condition` `{"op":"equal","count":4}` stopped at `step` 3; `condition` `"step == 7"` stopped at `step` 7; `log_message` produced `event/log` notifications. | |
| P4 | pass | `continue`, `step`, `finish`, `next` each answer `status` running then `event/stopped`. `step` at `describe:79` entered `<core::fmt::rt::Argument>::new_display::<alloc::string::String>` (std code with line info). | F12 |
| P5 | pass | `locals`, `print {"path":"inventory.owner"}` `"ferros"`, `expand_value {"handle","start","count"}` paged children (`start` 4 of a 4-field struct returns `children: []`, `total: 4`). | |
| P6 | pass | `catch {"args":"panic on"}` returns `{"panic": true}`; `continue` with `-- --panic` gives `event/stopped` `reason: "panic"`, `detail: "dx-demo panic: --panic"`, in `dx_demo::explode:166`; then `event/exited` `exit_code: 101`. | |
| P7 | pass | `{"jsonrpc":"2.0","method":"interrupt"}`: no reply; `event/stopped` `reason: "interrupted"`. | |
| P8 | pass | `error.code` -32008, `data.code` `breakpoint_not_found`, `detail {"breakpoint_id":99}`, exactly as cli.md shows. | |
| P9 | pass | `rpc launch --env DX_PLUGIN=<copy> --cwd /tmp`: `event/output` `[dx-demo] dlopen /tmp/dxw/libdx_plugin_copy.dylib`. `--stdin <file>` runs; `--stdin /nonexistent` returns an `io_error` (-32019) with `id: null` and exits. | |
| P10 | pass | `rpc attach <pid>`, break at `BP-TICK`, `event/stopped`, `print tick` 2, `detach` `{"action":"detached"}`; dx-demo kept ticking. Killed by pid. | |
| P11 | pass | Every `[dx-demo]` line (stdout and the panic text on stderr) as `event/output`; `event/exited` last. cli.md's event list lacked `event/log`: fixed. | (doc fix) |
| P12 | pass | `pgrep -fl dx-demo` empty. | |

Leftover check after `ferros rpc`: all three `pgrep` empty, exit 1.

## 6. REPL on convex-typegen

| Check | Result | Notes | Finding |
|---|---|---|---|
| `break convex_typegen::main` (function) | pass | `src/bin/convex-typegen.rs:8`. | |
| `break convex-typegen.rs:43` (file:line) | pass | `convex_typegen::main at src/bin/convex-typegen.rs:43`. | |
| `break lib.rs:70`, `break src/lib.rs:70`, `break mod.rs:89` | fail | `error: src/lib.rs matches more than one source file: <21 dependency paths under ~/.cargo/registry>, .../convex-typegen/src/lib.rs, /cargo/deps/hashbrown-0.17.1/src/lib.rs` (one 2 KB line). The docs' `src/main.rs`-style suffix cannot name the project's own `src/lib.rs`. `break convex-typegen/src/lib.rs:70` or an absolute path works. Trace `ct-ambiguous-lib.jsonl`. | F2 |
| `continue`, `bt` | pass | | |
| `next` in `main` | pass | 8, 11, 12. | |
| `next` over the rayon call (`create_function_asts`, lib.rs:70) | partial | No hang (#585 fixed). But the second `next` (at lib.rs:72) failed in 4 of 5 runs: `error: not found: thread <tid> is not part of process <pid>`; the next `next` then works. Traces `ct-next-thread-gone-{1..4}.jsonl` (run 3 is a passing run). A `next` from a line with two breakpoint sites stops at the second site of the same breakpoint (#766). | F1, #766 |
| `step` into `generate` | pass | `src/lib.rs:127`. | |
| `finish` out of `generate` and out of `create_function_asts` (rayon) | pass | Back to `convex-typegen.rs:43` and `lib.rs:70`; no hang. | |
| `locals`, `print config.out_file` | pass | `config.out_file: std::path::PathBuf = "/tmp/dxw/ct-out.rs"`; `check_only`, `output_supplied` `<unavailable: optimized out>` at O1 (expected). `error` (not yet bound at line 43) prints `<unknown variant: 0x12>`. | |
| `up`/`down`/`frame`, inlined banner | pass | `bt` marks `[inlined]` frames; at `generate_javascript_ast` frame 0 is inlined `Allocator::default` and `*` sits on the banner's function. | |
| aliases `b c n fin f p d q`, `stepi` | pass | | |
| `threads`, `thread 0` | pass | 11 threads at the rayon breakpoint; main thread in `__psynch_cvwait`. | |
| `catch panic` | n/a | The project builds with `panic = "abort"` and `examples/basic` has no panic path. Covered on the demo (R11-R13). | |
| Ctrl-C / interrupt | n/a | The run takes under a second. Covered on the demo (R31) and over RPC (P7). | |

Exit: `continue` to the end gives `process exited with status 0`. Leftover check after the convex-typegen sessions: all three `pgrep` empty, exit 1.

## Findings

Filed as sub-issues of #758 with the `backlog` label: #771-#782.

Existing issues hit: #766 (two `is_stmt` rows give two stops; seen in R3, R16, R19, R25 and convex-typegen `next`). #585 (rayon hang) holds as fixed.

- **F1 #771 (bug)**: `next` over a rayon call fails intermittently with `error: not found: thread <tid> is not part of process <pid>`. convex-typegen, 4 of 5 runs. Traces `ct-next-thread-gone-*.jsonl`.
- **F2 #772 (bug/enhancement)**: a short `file:line` (`lib.rs`, `src/lib.rs`, `mod.rs`) is ambiguous in a real project because dependency sources match too; the error lists every match on one line. breakpoints.mdx and `help break` promise `src/main.rs`-style suffixes work.
- **F3 #773 (documentation)**: stepping.mdx "Other threads stay suspended" says every other thread is held for the whole step and a call that waits on another thread can block. The engine (and walkthrough.md) let other threads run during `next`/`step` over a call and `finish`; R22, R23 and convex-typegen confirm.
- **F4 #774 (bug)**: a function breakpoint in a library that is not loaded yet (linked library at the entry stop, or a `dlopen`ed one) is rejected with `no function matching`, while a `file:line` breakpoint goes pending and resolves on load. The `file:line` pending reason (`no source file matching plugin.rs has line information`) does not say it may resolve later. Trace `r21-dlopen-function.jsonl`.
- **F5 #775 (documentation)**: walkthrough.md does not cover `catch panic` (break on panic). Only breakpoints.mdx's table mentions it.
- **F6 #776 (documentation)**: walkthrough.md does not cover hit-count and value conditions (`hits`, `if`, `condition`).
- **F7 #777 (documentation)**: walkthrough.md does not cover logpoints (`log`), nor what they print in text and JSON.
- **F8 #778 (documentation)**: walkthrough.md does not cover breakpoints in shared libraries or `dlopen`ed libraries, and breakpoints.mdx does not say a pending breakpoint resolves when a library loads (it covers only relaunch).
- **F9 #779 (documentation/enhancement)**: text-mode `expand_value` needs a handle that text `locals`/`print` never show; `help expand_value` and cli.md do not say how to get one.
- **F10 #780 (bug, small)**: `ferros-core` builds with `warning: unused import: crate::objfile::ByteOrder` (`crates/ferros-core/src/values/format.rs:14`) outside `test`/`test-util`, so every `just install` and the docs' `cargo run` print it.
- **F11 #781 (enhancement)**: after `ferros attach`, `status` prints `at entry` (JSON `at_entry: true`) for a process that was attached mid-run.
- **F12 #782 (enhancement)**: `step` enters Rust standard-library code that has line info (`core::fmt::rt::Argument::new_display`, `Option::as_ref`) on lines a user reads as one call into their own function.

Doc fixes made in this task (small, owned files):
- `docs/guide/cli.md`: batch `--json` emits logpoint `log` events and `kill` also waits and returns `stop`; the `ferros rpc` event list adds `event/log`.
- `docs/guide/installation.mdx`: the `just public-api` comment named two crates; it checks five.

Notes for the checklist (not edited, not owned): R19 expects `images` to list `libdx_shared.dylib` at the entry stop; dyld has not loaded it there. L9 expects an `exited` event after `kill`; the `kill` response carries the stop instead, as interface-layer.md specifies.

## Verification

- `just check-boundary`: exit 0 (35 passed).
- `just docs-drift`: exit 0 (evidence only; owned docs listed as `current`).
- Final `pgrep -fl dx-demo; pgrep -fl convex-typegen; pgrep -fl ferros-fixture-`: all empty, exit 1.
