# DX walkthrough checklist

The contract the walkthrough tasks (W2, W3 of epic [#758](https://github.com/JamalLyons/ferros/issues/758)) fill in. Follow the docs a check names, as written; when the docs do not cover a shipped feature the check says so, and that gap is itself a finding. Fill **Result** with `pass`, `fail`, `confusing` or `n/a` (and a few words), and **Issue** with the issue filed for anything not `pass`. Copy this file to `results/<date>-<surface>.md` for a run instead of editing it in place.

Conventions used below:

- `DEMO=tools/dx-walkthrough/demo` and `BIN=$DEMO/target/debug/dx-demo`, after `cargo build --manifest-path $DEMO/Cargo.toml`. Markers are `// BP-<NAME>` comments ([demo/README.md](demo/README.md#markers)); find the line with `rg -n 'BP-<NAME>' $DEMO`. `<L:NAME>` below means that line number.
- `ferros` is the binary from `just install` (`~/.cargo/bin/ferros`), except in section 0, where it is the Homebrew one (`/opt/homebrew/bin/ferros`). Where a doc says `cargo run -p ferros --`, follow the doc.
- Doc paths are under `docs/guide/` unless they start with `crates/` or `tools/`. Epic criteria: C1 install and CLI docs, C2 Phase 3.5 features (REPL and at least one editor), C3 machine interfaces, C4 editors, C5 ferros-sdk. Section 10 (TUI) uses epic [#803](https://github.com/JamalLyons/ferros/issues/803)'s own criteria, named `#803 C<n>`.
- After **every** session (CLI or editor): `pgrep -fl dx-demo` must print nothing (exit 1). If a run was interrupted, `just kill-fixtures` for this worktree's test fixtures. Never `pkill -f ferros-fixture-`: it kills other worktrees' fixtures. Kill a leftover dx-demo by its own pid.

## 0. Homebrew install on a clean account ([#1052](https://github.com/JamalLyons/ferros/issues/1052))

Run as a macOS user account that has never had Ferros, a Ferros clone, or `~/.ferros` (System Settings, Users & Groups, Add User; log in to it at the screen, not over SSH, so the permission dialog can appear). Homebrew is shared across accounts, so `brew uninstall ferros` first if another account installed it. Record the whole terminal transcript and paste it into #1052.

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| H1 | Install | README.md "Quick start"; installation.mdx "Homebrew" | `brew install jamallyons/tap/ferros` | Builds and installs `/opt/homebrew/bin/ferros`; no sudo prompt (Homebrew 7 asks once to trust the tap: answer `y`) | | |
| H2 | On `PATH` | installation.mdx "Homebrew" | `ferros --version` | Prints the current release version | | |
| H3 | Report | installation.mdx "Homebrew" | `ferros report` | Every line under `checks:` says `pass`, or a failing one prints a fix that works | | |
| H4 | First debug session | README.md "Quick start"; installation.mdx "Homebrew" | `cargo new hello`, then the `ferros launch --no-tui -c ...` line as written | Stops at `hello::main at .../hello/src/main.rs:2` and prints a backtrace; note whether the **Developer Tools Access** dialog appeared | | |
| H5 | Walkthrough with the installed binary | walkthrough.md "Launch, break, inspect and step", from the home directory | the doc's `$FERROS_DEMO` project | Same output as I8 | | |
| H6 | Editor path | editors/index.md "Before you start"; one editor guide | `/opt/homebrew/bin/ferros dap` | The editor starts a session and stops at a line breakpoint | | |
| H7 | Uninstall | installation.mdx "Upgrade and uninstall" | `ferros clean`, `brew uninstall ferros`, `brew untap jamallyons/tap` | `command -v ferros` prints nothing; `~/.ferros`, `~/.ferros_history` and `~/.cache/ferros` are gone; `~/.config/ferros/config.toml` stays if one was written | | |

## 1. Install (C1)

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| I1 | Requirements hold | installation.mdx "Requirements" | `sw_vers`, `uname -m`, `rustc --version` (in repo), `xcode-select -p`, `DevToolsSecurity -status` | arm64 macOS, Rust 1.100.0, CLT present, Developer Mode enabled | | |
| I2 | `just install` | installation.mdx "Build" step 2; walkthrough.md intro | repo root | Release build signed and copied to `~/.cargo/bin/ferros`; no sudo prompt | | |
| I3 | Installed binary has the entitlement | signing.md; installation.mdx step 2 | `codesign -d --entitlements - ~/.cargo/bin/ferros` | Lists `com.apple.security.cs.debugger` | | |
| I4 | `ferros --version` and `ferros --help` | cli.md "Subcommands" | installed binary | Version matches `[workspace.package]` in `Cargo.toml`; help lists launch, attach, dap, rpc, find-logs | | |
| I5 | Install path override | installation.mdx step 2 | `just install /tmp/dx-ferros/ferros`, then `FERROS_INSTALL_PATH=/tmp/dx-ferros/f2 just install` | Both paths written and signed; remove `/tmp/dx-ferros` afterwards | | |
| I6 | Debug build loses the entitlement as documented | installation.mdx step 3; walkthrough.md intro | `cargo build -p ferros && target/debug/ferros launch $BIN` | Fails with `task_for_pid() failed with KERN_FAILURE` (or the documented message); `just sign-debugger target/debug/ferros` fixes it | | |
| I7 | First session on a fixture | installation.mdx "A first session" | `ferros-fixture-nested_calls`, commands as written | `break level_a`, `bt`, `next`, `step`, `finish` behave as described; exit 0 | | |
| I8 | Walkthrough example builds and runs | walkthrough.md "Build a small example project", "Launch, break, inspect and step" | the doc's `$FERROS_DEMO` project | Stops at lines 8, 9, 3, 10 as described; prints `result: 41`, `hello 4 two 20 36 -1`, exit status 0 | | |
| I9 | Walkthrough values session | walkthrough.md "Inspect values" | `values.ferros` as written | Every `print`/`locals`/`globals` line matches the doc's text (types may differ by toolchain: note it) | | |
| I10 | Logs | installation.mdx "Logs"; cli.md "Environment variables" | `ferros find-logs`; `ferros --log-level debug --log-file /tmp/dx.log launch -c quit $BIN` | Prints `~/.ferros`; `/tmp/dx.log` written; nothing logged to the terminal | | |
| I11 | Demo builds and runs bare | [demo/README.md](demo/README.md) | `cargo build --manifest-path $DEMO/Cargo.toml`; `$BIN`; `$BIN --panic` | Default exits 0 with every `path:` line; `--panic` exits 101 | | |
| I12 | Leftover processes | AGENTS.md "Leaked processes" | after I7-I10 | `pgrep -fl dx-demo` and `pgrep -fl ferros-fixture-nested_calls` print nothing | | |

## 2. REPL (C1, C2)

Interactive: `ferros launch --no-tui $BIN [-- <args>]` (without `--no-tui` a terminal opens the TUI). Batch: `ferros launch --batch <file> $BIN` or repeated `-c`.

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| R1 | Launch stops at entry; `help`, `help break` | installation.mdx "A first session"; cli.md "Session commands" | `ferros launch --no-tui $BIN` | `(ferros)` prompt, stopped at entry; `help` lists the cli.md table; `help break` prints the clause grammar | | |
| R2 | Function breakpoint, continue | breakpoints.mdx "Function" | `break dx_demo::main`, `continue` | `stopped: breakpoint 1 ...` banner with `dx_demo::main`, `src/main.rs:<L:MAIN>` and the source line | | |
| R3 | Line breakpoint by short and long file name | breakpoints.mdx "Source line" | `break main.rs:<L:VALUES>`, `break src/main.rs:<L:END>` | Each prints `breakpoint <id> at <addr>: dx_demo::main at .../main.rs:<line>` | | |
| R4 | `locals` | walkthrough.md "Inspect values" | at `BP-VALUES` | `inventory`, `numbers` `[1, 2, ... 16] (len: 16, ...)`, `stock` with 3 entries, `maybe` `Some([...])` | | |
| R5 | `print` paths | walkthrough.md "Inspect values"; `help print` | `print inventory.owner`, `print numbers[3]`, `print stock["bolts"]`, `print maybe` | `"ferros"`, `4`, `40`, `Some(["a", "b"])` (format as the doc shows) | | |
| R6 | `expand_value` by handle | cli.md (session commands, JSON structured arguments); docs/design/interface-layer.md `value_children`; `help expand_value` | text output prints no handle: take `children_handle` from `ferros launch --json ... -c locals`, then `expand_value <h> 0 4` | First 4 children; a handle after `continue` is rejected as stale | | |
| R7 | `globals` and static fallback | walkthrough.md "Inspect values" | `globals dx_demo`, `print BANNER` | Lists `dx_demo::BANNER`; `print BANNER` shows `BANNER (static dx_demo::BANNER): &str = "dx-demo"` | | |
| R8 | `step`, `finish`, `next` | stepping.mdx; walkthrough.md | at `BP-STEP-CALL`: `step`, `finish`, then `next` | `step` stops at `BP-STEP-IN`; `finish` returns to `main`; `next` moves one line | | |
| R9 | Aliases `p`, `fin`, `f`, `n`, `s`, `b`, `c`, `bt`, `d` | cli.md "Session commands" (Aliases column) | `b dx_demo::describe`, `c`, `bt`, `f`, `f 1`, `p inventory`, `fin`, `n`, `d 1` | Each behaves as its full command | | |
| R10 | `up`/`down`/`frame` selection | walkthrough.md "Inspect values" | in `describe`: `up`, `locals`, `down` | `up` prints `#1 ... * in dx_demo::main`; `locals` shows main's | | |
| R11 | Break on panic (`catch panic`) | breakpoints.mdx table (`catch`) | `ferros launch $BIN -- --panic`; `catch panic`, `continue` | `catch panic: on`; stop `stopped: panic: dx-demo panic: --panic at .../main.rs:<L:PANIC>`; `bt` shows `explode` | | |
| R12 | `catch panic` with a caught panic; `catch panic off` | breakpoints.mdx table | `-- --caught-panic`: `catch panic`, `continue`, `continue`; rerun with `catch panic off` | Stops once at `BP-PANIC`, then exits 0; with `off` it runs to exit 0 without a stop | | |
| R13 | `catch` persists across `run` | breakpoints.mdx table ("persists across relaunches") | after R11's exit: `run`, `continue` | Stops at the panic again | | |
| R14 | Hit-count clause | `help break`; breakpoints.mdx `condition` row | `break dx_demo::accumulate hits == 4`, `continue`, `print step` | One stop, `step` = 3; `breakpoints` shows `hits=4` | | |
| R15 | `condition <id> hit` / `% n` / `>= n` / `clear` | breakpoints.mdx `condition` row; `help condition` | `delete 1`, then a fresh `break dx_demo::accumulate hits % 3`, continue x3; `condition <id> hit >= 9` on another fresh breakpoint; `condition <id> clear` | Stops at `step` 2, 5, 8 (hits are 1-based and `condition` keeps the existing hit count, so reuse R14's breakpoint only after counting its hits); `>= 9` stops at `step` 8, 9; after `clear` every hit stops | | |
| R16 | Value condition | `help break` (Condition grammar) | `break main.rs:<L:HITS> if step == 7` | One stop, `step` = 7, `print *running` = 42 | | |
| R17 | Bad condition is a clear error | `help break` | `break main.rs:<L:HITS> if step +` | Rejected with a parser message, no breakpoint added | | |
| R18 | Logpoint | `help break` (`log` clause) | `break main.rs:<L:LOG> log "step={step} running={*running}"`, `continue` | 10 lines `log <id>: step=N running=M`, no stop; ends `step=9 running=90`; exits 0 | | |
| R19 | Breakpoint in a linked shared library | `help break` ("shared libraries with debug info"); breakpoints.mdx | `images`; `break dx_shared_checksum`; `break shared.rs:<L:SHARED>` | `images` at the entry stop may not list `libdx_shared.dylib` yet (dyld maps it after entry); after `break dx_demo::main`, `continue` it does; the breakpoint line ends ` in libdx_shared.dylib`; stops with `index`, `total` in `locals` | | |
| R20 | Breakpoint in a dlopen'ed library: pending then resolved | breakpoints.mdx "Breakpoints across runs" covers pending across relaunch only; resolving on an image load (dlopen) is not in docs | at entry: `break plugin.rs:<L:PLUGIN>`, `breakpoints`, `continue` | `breakpoints` shows `pending: <reason>`; `continue` stops in `dx_plugin_transform` with `value` = 14; `images` now lists `libdx_plugin.dylib` | | |
| R21 | dlopen breakpoint by function name | same | at entry: `break dx_plugin_transform`, `continue` | Pending, then stops in the plugin | | |
| R22 | `next` over `std::thread::scope` | walkthrough.md (rayon paragraph); stepping.mdx | at `BP-SCOPE-CALL`: `next` | Stops at `BP-AFTER-SCOPE` without hanging; `print total` = 136 | | |
| R23 | `finish` over the joins | stepping.mdx "Step out" | at `BP-SCOPE-ENTER`: `finish` | Returns to `main`; no hang, no stop in a worker | | |
| R24 | Breakpoint on worker threads; `threads`, `thread <n>` | stepping.mdx "Choosing the thread" | `break main.rs:<L:WORKER>`, `continue`, `threads` | Stop on a worker; `threads` lists main plus workers with `*` on the stopped one | | |
| R25 | Inlined-frame stop banner vs locals | walkthrough.md "Inspect values" (last paragraph); `help frame`, `help backtrace` | `break main.rs:<L:INLINE>`, `continue`, `bt`, `locals`, `down`, `up`, `locals`, `down`, `locals` | Banner names the function `locals` reads; `bt` lists `dx_demo::scale` with `[inlined]` above `dx_demo::main`; the stop already selects `scale` (`locals` shows `value`, `factor`); `up` selects `dx_demo::main`, `down` returns to `scale`; a first `down` before any `up` errors `already at the newest frame` | | |
| R26 | `launch --cwd` | cli.md "Subcommand options" | `ferros launch --cwd /tmp -c 'break dx_demo::main' -c continue -c quit $BIN` (and check `$BIN` resolves when relative) | Launches with cwd `/tmp` (no error); relative program path behaviour recorded | | |
| R27 | `launch --env` | cli.md "Subcommand options" | `ferros launch --env DX_PLUGIN=$(find $DEMO/target/debug/build -name libdx_plugin.dylib -not -path "*.dSYM/*") -c continue -c quit $BIN` | Output `[dx-demo] dlopen <that path>`; `--env DX_PLUGIN=/nonexistent` still finds the fallback | | |
| R28 | Attach by pid, break, detach | cli.md "Subcommands" (`attach`); processes.mdx | `$BIN --loop 120 &`; `ferros attach --no-tui <pid>`; `break main.rs:<L:TICK>`, `continue`, `print tick`, `detach` | Attaches; stops at `BP-TICK`; after `detach` dx-demo keeps ticking. Kill it by pid. | | |
| R29 | `detach --suspended` and `quit` on attach | cli.md table (`detach`, `quit`) | attach; `detach --suspended`; check the pid is stopped (`ps -o stat= -p <pid>` shows `T`), `kill -CONT <pid>`; attach again; `quit` | `--suspended` leaves it stopped; `quit` detaches (process keeps running); kill it by pid | | |
| R30 | `--capture-output` | cli.md "Subcommand options" | `ferros launch --capture-output -c continue -c quit $BIN` | Program output on ferros's stderr, stdout carries only ferros lines | | |
| R31 | Ctrl-C interrupt during `continue` | cli.md table (`continue`, `interrupt`); processes.mdx | `$BIN --loop 60` under `ferros launch --no-tui`, `continue`, Ctrl-C | Stops with an interrupt banner; `kill` then `quit` | | |
| R32 | Typed error text | not in docs: cli.md lists no errors | `delete 99`, `frame 99`, `print nope`, `thread 99` | Short, specific messages (`No breakpoint with id 99`, ...), session continues | | |
| R33 | `FERROS_RECORD_TRACE` | cli.md "Environment variables" | `FERROS_RECORD_TRACE=tools/dx-walkthrough/results/trace.jsonl ferros launch -c 'break dx_demo::main' -c continue -c quit $BIN` | JSONL trace written | | |
| R34 | Leftover processes | AGENTS.md "Leaked processes" | after R1-R33 | `pgrep -fl dx-demo` prints nothing | | |

## 3. `--json` batch and command (C3)

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| J1 | Full session with `-c` | cli.md "Batch `--json`" | `ferros launch --json -c 'break dx_demo::describe' -c continue -c locals -c 'print inventory' -c next -c step -c finish -c quit $BIN` | `launched` event, one `response`/`error` line per command, resuming commands return `"type": "stop"`; exit 0 | | |
| J2 | `--batch` file | cli.md "Batch `--json`" | same commands in a file with `#` comments | Same lines; comments ignored | | |
| J3 | `expand_value` from a `children_handle` | cli.md table; `help expand_value` | `-c 'break main.rs:<L:VALUES>' -c continue -c 'print numbers' -c 'expand_value <h> 0 4'` (handle from a first run) | `print` carries `children_handle`; `expand_value` returns 4 children. Note whether handles are stable across runs. | | |
| J4 | Program output as events | cli.md "Batch `--json`" ("interleaved output events") | J1 | `[dx-demo] ...` lines arrive as `output` events, never as raw stdout | | |
| J5 | Panic stop in JSON | breakpoints.mdx (`catch`) | `-c 'catch panic' -c continue -c quit $BIN -- --panic` | `stop` with reason `panic` and the message | | |
| J6 | Logpoint in JSON | `help break` ("a 'log' event in JSON mode") | `-c 'break main.rs:<L:LOG> log "step={step}"' -c continue` | 10 `log` events; exit 0 | | |
| J7 | Error exit code | cli.md "Batch `--json`" ("Exits 1 otherwise") | `-c 'delete 99' -c quit` | `error` line with `code` `breakpoint_not_found`; process exit 1 | | |
| J8 | Attach in batch | cli.md "Batch `--json`" | `$BIN --loop 60 &`; `ferros attach --json -c 'break main.rs:<L:TICK>' -c continue -c 'print tick' -c detach <pid>` | `attached`, stop, value, detach; dx-demo keeps running; kill by pid | | |
| J9 | Leftover processes | AGENTS.md | after J1-J8 | `pgrep -fl dx-demo` prints nothing | | |

## 4. Interactive JSON-lines (C3)

`ferros launch --json $BIN`, then one request per line on stdin (pipe from a file or type).

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| L1 | Request and response envelopes | cli.md "Interactive JSON-lines" | `{"version":1,"id":1,"command":"break","args":"main.rs:<L:VALUES>"}` | `{"version":1,"kind":"response","id":1,"command":"break","type":"breakpoint",...}` | | |
| L2 | Asynchronous resume | cli.md (resuming commands return `status` running) | `{"version":1,"id":2,"command":"continue"}` | Immediate `status` response with `"state":"running"`, then a `stopped` event | | |
| L3 | `locals`, `print`, `expand_value` | cli.md; interface-layer doc | `locals`, `print` with `args` `stock`, `expand_value` with structured `{"handle":H,"start":0,"count":2}` | Values match R4/R5; 2 children | | |
| L4 | `next`, `step`, `finish` | cli.md | from `BP-STEP-CALL` | Each: `status` running then `stopped` event at the expected line | | |
| L5 | Live edits while running | cli.md ("served live") | with `$BIN --loop 60` (`-- --loop 60`): `continue`, then `break` at `BP-TICK` while running, `status` | `break` answered while running; `stopped` follows | | |
| L6 | `interrupt` with an id | cli.md ("waits for and answers with the stop") | while running: `{"version":1,"id":9,"command":"interrupt"}` | Response is the `stop` | | |
| L7 | Malformed line | cli.md ("parse_error") | `{not json` | `parse_error` error envelope; session continues | | |
| L8 | Typed error | cli.md; ferros-protocol `ErrorCode` | `{"version":1,"id":10,"command":"delete","args":"99"}` | `error` envelope, `code` `breakpoint_not_found` with detail | | |
| L9 | `kill` / `detach` and exit | cli.md table | `kill` then close stdin | the `kill` response carries the final `stop` (interface-layer.md); ferros exits | | |
| L10 | Leftover processes | AGENTS.md | after L1-L9 | `pgrep -fl dx-demo` prints nothing | | |

## 5. `ferros rpc` (C3)

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| P1 | Launch and events | cli.md "JSON-RPC 2.0" | `ferros rpc launch $BIN` | `event/launched` notification | | |
| P2 | `break` with string and structured params | cli.md "JSON-RPC 2.0" | `{"jsonrpc":"2.0","id":1,"method":"break","params":{"file":"main.rs","line":<L:VALUES>}}`; also `{"function":"dx_demo::describe"}` | `result` with `"type":"breakpoint"` | | |
| P3 | Structured conditions | interface-layer doc (`hit_condition`, `condition`, `log_message`) | `{"file":"main.rs","line":<L:HITS>,"hit_condition":{"op":"equal","count":4}}`; `{"...","condition":"step == 7"}`; `{"file":"main.rs","line":<L:LOG>,"log_message":"step={step}"}` | Stops at `step` 3 and 7; log arrives as an event notification | | |
| P4 | `continue`, `next`, `step`, `finish` | cli.md | as L2/L4 | `status` running result, then `event/stopped` | | |
| P5 | `locals`, `print` `{"path"}`, `expand_value` `{"handle","start","count"}` | cli.md "JSON-RPC 2.0" | at `BP-VALUES` | Values match R4/R5; paged children | | |
| P6 | `catch` panic over RPC | docs/design/interface-layer.md command table (`catch [panic [on|off]]`) | `{"jsonrpc":"2.0","id":5,"method":"catch","params":{"args":"panic on"}}` then continue with `-- --panic` | `event/stopped` with reason `panic` | | |
| P7 | `interrupt` notification | cli.md ("Notification (no id)") | while running `--loop 60`: `{"jsonrpc":"2.0","method":"interrupt"}` | No reply; `event/stopped` arrives | | |
| P8 | Error response | cli.md "Error response" | `{"jsonrpc":"2.0","id":9,"method":"delete","params":{"id":99}}` | `error.code` -32008, `data.code` `breakpoint_not_found` | | |
| P9 | `rpc launch --cwd/--env/--stdin` | cli.md "Subcommand options" | `ferros rpc launch --env DX_PLUGIN=<path> $BIN` | `event/output` shows `dlopen <path>` | | |
| P10 | `rpc attach` | cli.md "JSON-RPC 2.0" | `$BIN --loop 60 &`; `ferros rpc attach <pid>`; break at `BP-TICK`, continue, `detach` | Stop, then dx-demo keeps running; kill by pid | | |
| P11 | stdout/stderr as `event/output` | cli.md | P1 run to exit | Every `[dx-demo]` line as `event/output`; `event/exited` at the end | | |
| P12 | Leftover processes | AGENTS.md | after P1-P11 | `pgrep -fl dx-demo` prints nothing | | |

## 6. Zed (C2, C4)

Setup: [editors/zed.md](../../docs/guide/editors/zed.md); open `tools/dx-walkthrough/demo` in Zed with `.zed/debug.json` per the guide (program `$ZED_WORKTREE_ROOT/target/debug/dx-demo`). For DAP logs point `dap.CodeLLDB.binary` at `tools/dx-walkthrough/ferros-logged` in the project-local `.zed/settings.json` (git-ignored). Drive with `target/dx-drive --app dev.zed.Zed`; keys as in [Driving Zed](README.md#driving-zed). Checks 1-17 are the [editor smoke checklist](README.md#editor-smoke-checklist).

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| Z1 | Launch with the "Ferros: Launch" config | editors/index.md "Supported capabilities"; editors/zed.md setup sections | `dx-demo`, no args | Session starts, program runs to the first breakpoint or exits 0; DAP log shows `initialize`/`launch`/`configurationDone` | | |
| Z2 | Line breakpoint set before launch | editors/zed.md; README.md smoke checklist 2 | `BP-VALUES` | Stops at `BP-VALUES`, editor highlights that line; breakpoint shown verified | | |
| Z3 | Locals | editors/index.md "Inspection" (`scopes`: Locals) | stop at `BP-VALUES` | Locals scope lists `inventory`, `numbers`, `stock`, `maybe` with values | | |
| Z4 | Expand a `Vec` | editors/index.md "Inspection" (`variables` paging) | `numbers` at `BP-VALUES` | 16 children `1`..`16`; `stock` expands to 3 entries; `inventory` to 4 fields | | |
| Z5 | Hover a value | editors/index.md "Inspection" (`evaluate` hover) | hover `inventory.slots` at `BP-VALUES` | Tooltip shows `12` | | |
| Z6 | Step into | editors/index.md "Execution control" (`stepIn`) | from `BP-STEP-CALL` | Stops at `BP-STEP-IN` in `describe` | | |
| Z7 | Step out | `stepOut` | from `BP-STEP-IN` | Back in `main` after the `describe` call | | |
| Z8 | Step over | `next` | from `BP-STEP-CALL` (rerun) | Next line of `main`; `describe` not entered | | |
| Z9 | Continue | `continue` | any stop | Runs to the next breakpoint or exits 0 | | |
| Z10 | Breakpoint added while running | README.md smoke checklist 10 | `dx-demo --loop 60`, add at `BP-TICK` while running | Stops at `BP-TICK` within ~1 s | | |
| Z11 | Vec length at that stop matches the loop counter | README.md smoke checklist 11 | `history` vs `tick` at `BP-TICK` | `history` has `tick` elements (push not yet run) | | |
| Z12 | Function breakpoint | editors/index.md "Breakpoints" (`setFunctionBreakpoints`) | `dx_demo::describe` | Stops in `describe`; if the editor has no UI for it, record that (Zed 1.31 had none) | | |
| Z13 | stdout and stderr in the Debug Console | editors/index.md (capture); nvim-dap.md Notes | `dx-demo --loop 5` | `[dx-demo] tick N` lines from both streams in the console | | |
| Z14 | Pause | `pause` | `dx-demo --loop 60` | Stops; stack shows `run_loop` or `sleep` on the main thread | | |
| Z15 | Stop leaves no process behind | `terminate`/`disconnect` | stop from any state | Session ends; `pgrep -fl dx-demo` prints nothing | | |
| Z16 | Attach by pid, breakpoint, detach | editors/zed.md "Ferros: Attach" config | `dx-demo --loop 120`, pid from its first line | Attaches; `BP-TICK` hits; detach leaves dx-demo running (its ticks continue), then kill it by pid | | |
| Z17 | Console evaluate | `evaluate` (`repl` context) | `stock["bolts"]` and `inventory.owner` at `BP-VALUES` | `40` and `"ferros"` | | |
| Z18 | Rust panic exception filter | editors/index.md "Exception breakpoints"; editors/zed.md Notes | enable "Rust panic", run `dx-demo --panic` | `stopped` with `reason: "exception"`, text `panic: dx-demo panic: --panic`; top user frame `explode` at `BP-PANIC`; `exceptionInfo` gives the message | | |
| Z19 | Rust panic filter, caught panic | editors/index.md "Exception breakpoints" (caught or not) | "Rust panic" on, `dx-demo --caught-panic` | Stops at `BP-PANIC`; continue reaches `done`, exit 0 | | |
| Z20 | Hit-count condition | editors/index.md "Breakpoints" (`hitCondition`) | `BP-HITS` with hit condition `== 4` | One stop, `step` = 3 | | |
| Z21 | Hit-count `% <n>` and `>= <n>` | same | `BP-HITS` with `% 3`, then `>= 9` | `% 3` on a fresh breakpoint: stops at `step` 2, 5, 8. `>= 9` on a fresh breakpoint (editing keeps the hit count): stops at `step` 8, 9 | | |
| Z22 | Value condition | editors/index.md "Breakpoints" (`condition`, `<path> <op> <literal>`) | `BP-HITS` with `step == 7` | One stop, `step` = 7, `*running` = 42 | | |
| Z23 | Unparsable condition | editors/index.md "Breakpoints" | `BP-HITS` with `step +` | Breakpoint shown unverified with the parser's message; session continues | | |
| Z24 | Logpoint | editors/index.md "Breakpoints" (`logMessage`) | `BP-LOG` with `step={step} running={*running}` | 10 console lines, no stop; last is `step=9 running=90` | | |
| Z25 | Breakpoint in a linked shared library | not in editor docs: breakpoints.mdx "Function" / `help break` ("shared libraries with debug info") | `BP-SHARED` in `libs/shared.rs` | Verified at launch; stops in `dx_shared_checksum`; locals show `index`, `total` | | |
| Z26 | Breakpoint in a dlopen'ed library | not in editor docs: `help break` | `BP-PLUGIN` in `libs/plugin.rs`, set before launch | Unverified (pending) at launch, verified after `dlopen`; stops with `value` = 14 | | |
| Z27 | Step over scoped-thread code | stepping.mdx; walkthrough.md "rayon" paragraph | `next` at `BP-SCOPE-CALL` | Stops at `BP-AFTER-SCOPE`, no hang, no stop in a worker | | |
| Z28 | Step out over scoped-thread joins | stepping.mdx "Step out" | `stepOut` from `BP-SCOPE-ENTER` | Back in `main` at the `parallel_sum` call line; no hang | | |
| Z29 | Breakpoint on worker threads | editors/index.md (`threads`) | `BP-WORKER` | Stops on a non-main thread; Threads view lists the scope workers | | |
| Z30 | Inlined frame in the stack | editors/index.md "Inspection" (`stackTrace` includes `[inlined]` frames) | `BP-INLINE` | Top frame `dx_demo::scale` marked inlined (or `[inlined]`), next frame `dx_demo::main`; record which frame the editor selects and whose locals it shows | | |
| Z31 | Statics and Registers scopes | editors/index.md "Inspection" (`scopes`) | any stop | Statics and Registers scopes expand with values | | |
| Z32 | launch `cwd` and `env` | editors/index.md "Lifecycle" (`launch` `cwd`, `env`) | config with `"cwd": "/tmp"`, `"env": {"DX_PLUGIN": "/nonexistent"}` | `dx-demo` still finds the plugin (falls through to the next candidate) and exits 0; to see env apply, `"env": {"DX_PLUGIN": "<abs path of libdx_plugin.dylib>"}` makes the `dlopen` line print that path | | |
| Z33 | Guide Status line | epic C4 | the editor's guide page | Status line updated to this run (W2/W3 PR) or a finding filed | | |
| Z34 | Leftover processes | AGENTS.md "Leaked processes" | after the editor session | `pgrep -fl dx-demo` prints nothing (exit 1); `just kill-fixtures` reports nothing | | |

## 7. VS Code (C2, C4)

Setup: [editors/vscode.md](../../docs/guide/editors/vscode.md) (local `ferros-dap` extension, `.vscode/launch.json` in `tools/dx-walkthrough/demo`, git-ignored here). For DAP logs set the extension's `program` to `tools/dx-walkthrough/ferros-logged`. Drive with `target/dx-drive --app com.microsoft.VSCode`. VS Code is not installed until owner task #759 approves it. Checks 1-17 mirror the [editor smoke checklist](README.md#editor-smoke-checklist).

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| V1 | Launch with the "Ferros: Launch" config | editors/index.md "Supported capabilities"; editors/vscode.md setup sections | `dx-demo`, no args | Session starts, program runs to the first breakpoint or exits 0; DAP log shows `initialize`/`launch`/`configurationDone` | | |
| V2 | Line breakpoint set before launch | editors/vscode.md; README.md smoke checklist 2 | `BP-VALUES` | Stops at `BP-VALUES`, editor highlights that line; breakpoint shown verified | | |
| V3 | Locals | editors/index.md "Inspection" (`scopes`: Locals) | stop at `BP-VALUES` | Locals scope lists `inventory`, `numbers`, `stock`, `maybe` with values | | |
| V4 | Expand a `Vec` | editors/index.md "Inspection" (`variables` paging) | `numbers` at `BP-VALUES` | 16 children `1`..`16`; `stock` expands to 3 entries; `inventory` to 4 fields | | |
| V5 | Hover a value | editors/index.md "Inspection" (`evaluate` hover) | hover `inventory.slots` at `BP-VALUES` | Tooltip shows `12` | | |
| V6 | Step into | editors/index.md "Execution control" (`stepIn`) | from `BP-STEP-CALL` | Stops at `BP-STEP-IN` in `describe` | | |
| V7 | Step out | `stepOut` | from `BP-STEP-IN` | Back in `main` after the `describe` call | | |
| V8 | Step over | `next` | from `BP-STEP-CALL` (rerun) | Next line of `main`; `describe` not entered | | |
| V9 | Continue | `continue` | any stop | Runs to the next breakpoint or exits 0 | | |
| V10 | Breakpoint added while running | README.md smoke checklist 10 | `dx-demo --loop 60`, add at `BP-TICK` while running | Stops at `BP-TICK` within ~1 s | | |
| V11 | Vec length at that stop matches the loop counter | README.md smoke checklist 11 | `history` vs `tick` at `BP-TICK` | `history` has `tick` elements (push not yet run) | | |
| V12 | Function breakpoint | editors/index.md "Breakpoints" (`setFunctionBreakpoints`) | `dx_demo::describe` | Stops in `describe`; if the editor has no UI for it, record that (Zed 1.31 had none) | | |
| V13 | stdout and stderr in the Debug Console | editors/index.md (capture); nvim-dap.md Notes | `dx-demo --loop 5` | `[dx-demo] tick N` lines from both streams in the console | | |
| V14 | Pause | `pause` | `dx-demo --loop 60` | Stops; stack shows `run_loop` or `sleep` on the main thread | | |
| V15 | Stop leaves no process behind | `terminate`/`disconnect` | stop from any state | Session ends; `pgrep -fl dx-demo` prints nothing | | |
| V16 | Attach by pid, breakpoint, detach | editors/vscode.md "Ferros: Attach" config | `dx-demo --loop 120`, pid from its first line | Attaches; `BP-TICK` hits; detach leaves dx-demo running (its ticks continue), then kill it by pid | | |
| V17 | Console evaluate | `evaluate` (`repl` context) | `stock["bolts"]` and `inventory.owner` at `BP-VALUES` | `40` and `"ferros"` | | |
| V18 | Rust panic exception filter | editors/index.md "Exception breakpoints"; editors/vscode.md Notes | enable "Rust panic", run `dx-demo --panic` | `stopped` with `reason: "exception"`, text `panic: dx-demo panic: --panic`; top user frame `explode` at `BP-PANIC`; `exceptionInfo` gives the message | | |
| V19 | Rust panic filter, caught panic | editors/index.md "Exception breakpoints" (caught or not) | "Rust panic" on, `dx-demo --caught-panic` | Stops at `BP-PANIC`; continue reaches `done`, exit 0 | | |
| V20 | Hit-count condition | editors/index.md "Breakpoints" (`hitCondition`) | `BP-HITS` with hit condition `== 4` | One stop, `step` = 3 | | |
| V21 | Hit-count `% <n>` and `>= <n>` | same | `BP-HITS` with `% 3`, then `>= 9` | `% 3` on a fresh breakpoint: stops at `step` 2, 5, 8. `>= 9` on a fresh breakpoint (editing keeps the hit count): stops at `step` 8, 9 | | |
| V22 | Value condition | editors/index.md "Breakpoints" (`condition`, `<path> <op> <literal>`) | `BP-HITS` with `step == 7` | One stop, `step` = 7, `*running` = 42 | | |
| V23 | Unparsable condition | editors/index.md "Breakpoints" | `BP-HITS` with `step +` | Breakpoint shown unverified with the parser's message; session continues | | |
| V24 | Logpoint | editors/index.md "Breakpoints" (`logMessage`) | `BP-LOG` with `step={step} running={*running}` | 10 console lines, no stop; last is `step=9 running=90` | | |
| V25 | Breakpoint in a linked shared library | not in editor docs: breakpoints.mdx "Function" / `help break` ("shared libraries with debug info") | `BP-SHARED` in `libs/shared.rs` | Verified at launch; stops in `dx_shared_checksum`; locals show `index`, `total` | | |
| V26 | Breakpoint in a dlopen'ed library | not in editor docs: `help break` | `BP-PLUGIN` in `libs/plugin.rs`, set before launch | Unverified (pending) at launch, verified after `dlopen`; stops with `value` = 14 | | |
| V27 | Step over scoped-thread code | stepping.mdx; walkthrough.md "rayon" paragraph | `next` at `BP-SCOPE-CALL` | Stops at `BP-AFTER-SCOPE`, no hang, no stop in a worker | | |
| V28 | Step out over scoped-thread joins | stepping.mdx "Step out" | `stepOut` from `BP-SCOPE-ENTER` | Back in `main` at the `parallel_sum` call line; no hang | | |
| V29 | Breakpoint on worker threads | editors/index.md (`threads`) | `BP-WORKER` | Stops on a non-main thread; Threads view lists the scope workers | | |
| V30 | Inlined frame in the stack | editors/index.md "Inspection" (`stackTrace` includes `[inlined]` frames) | `BP-INLINE` | Top frame `dx_demo::scale` marked inlined (or `[inlined]`), next frame `dx_demo::main`; record which frame the editor selects and whose locals it shows | | |
| V31 | Statics and Registers scopes | editors/index.md "Inspection" (`scopes`) | any stop | Statics and Registers scopes expand with values | | |
| V32 | launch `cwd` and `env` | editors/index.md "Lifecycle" (`launch` `cwd`, `env`) | config with `"cwd": "/tmp"`, `"env": {"DX_PLUGIN": "/nonexistent"}` | `dx-demo` still finds the plugin (falls through to the next candidate) and exits 0; to see env apply, `"env": {"DX_PLUGIN": "<abs path of libdx_plugin.dylib>"}` makes the `dlopen` line print that path | | |
| V33 | Guide Status line | epic C4 | the editor's guide page | Status line updated to this run (W2/W3 PR) or a finding filed | | |
| V34 | Leftover processes | AGENTS.md "Leaked processes" | after the editor session | `pgrep -fl dx-demo` prints nothing (exit 1); `just kill-fixtures` reports nothing | | |

## 8. nvim-dap (C2, C4)

Setup: [editors/nvim-dap.md](../../docs/guide/editors/nvim-dap.md). Neovim runs in a terminal, so drive it with `:lua` commands, not dx-drive (e.g. `:lua require("dap").set_exception_breakpoints({"rust-panic"})`, `:lua require("dap").set_breakpoint(nil, "4")` for a hit count, `:lua require("dap").set_breakpoint("step == 7")`, `:lua require("dap").set_breakpoint(nil, nil, "step={step}")`). For DAP logs set `command` to `tools/dx-walkthrough/ferros-logged`. Checks 1-17 mirror the [editor smoke checklist](README.md#editor-smoke-checklist); "hover" is `require("dap.ui.widgets").hover()`.

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| N1 | Launch with the "Ferros: Launch" config | editors/index.md "Supported capabilities"; editors/nvim-dap.md setup sections | `dx-demo`, no args | Session starts, program runs to the first breakpoint or exits 0; DAP log shows `initialize`/`launch`/`configurationDone` | | |
| N2 | Line breakpoint set before launch | editors/nvim-dap.md; README.md smoke checklist 2 | `BP-VALUES` | Stops at `BP-VALUES`, editor highlights that line; breakpoint shown verified | | |
| N3 | Locals | editors/index.md "Inspection" (`scopes`: Locals) | stop at `BP-VALUES` | Locals scope lists `inventory`, `numbers`, `stock`, `maybe` with values | | |
| N4 | Expand a `Vec` | editors/index.md "Inspection" (`variables` paging) | `numbers` at `BP-VALUES` | 16 children `1`..`16`; `stock` expands to 3 entries; `inventory` to 4 fields | | |
| N5 | Hover a value | editors/index.md "Inspection" (`evaluate` hover) | hover `inventory.slots` at `BP-VALUES` | Tooltip shows `12` | | |
| N6 | Step into | editors/index.md "Execution control" (`stepIn`) | from `BP-STEP-CALL` | Stops at `BP-STEP-IN` in `describe` | | |
| N7 | Step out | `stepOut` | from `BP-STEP-IN` | Back in `main` after the `describe` call | | |
| N8 | Step over | `next` | from `BP-STEP-CALL` (rerun) | Next line of `main`; `describe` not entered | | |
| N9 | Continue | `continue` | any stop | Runs to the next breakpoint or exits 0 | | |
| N10 | Breakpoint added while running | README.md smoke checklist 10 | `dx-demo --loop 60`, add at `BP-TICK` while running | Stops at `BP-TICK` within ~1 s | | |
| N11 | Vec length at that stop matches the loop counter | README.md smoke checklist 11 | `history` vs `tick` at `BP-TICK` | `history` has `tick` elements (push not yet run) | | |
| N12 | Function breakpoint | editors/index.md "Breakpoints" (`setFunctionBreakpoints`) | `dx_demo::describe` | Stops in `describe`; if the editor has no UI for it, record that (Zed 1.31 had none) | | |
| N13 | stdout and stderr in the Debug Console | editors/index.md (capture); nvim-dap.md Notes | `dx-demo --loop 5` | `[dx-demo] tick N` lines from both streams in the console | | |
| N14 | Pause | `pause` | `dx-demo --loop 60` | Stops; stack shows `run_loop` or `sleep` on the main thread | | |
| N15 | Stop leaves no process behind | `terminate`/`disconnect` | stop from any state | Session ends; `pgrep -fl dx-demo` prints nothing | | |
| N16 | Attach by pid, breakpoint, detach | editors/nvim-dap.md "Ferros: Attach" config | `dx-demo --loop 120`, pid from its first line | Attaches; `BP-TICK` hits; detach leaves dx-demo running (its ticks continue), then kill it by pid | | |
| N17 | Console evaluate | `evaluate` (`repl` context) | `stock["bolts"]` and `inventory.owner` at `BP-VALUES` | `40` and `"ferros"` | | |
| N18 | Rust panic exception filter | editors/index.md "Exception breakpoints"; editors/nvim-dap.md Notes | enable "Rust panic", run `dx-demo --panic` | `stopped` with `reason: "exception"`, text `panic: dx-demo panic: --panic`; top user frame `explode` at `BP-PANIC`; `exceptionInfo` gives the message | | |
| N19 | Rust panic filter, caught panic | editors/index.md "Exception breakpoints" (caught or not) | "Rust panic" on, `dx-demo --caught-panic` | Stops at `BP-PANIC`; continue reaches `done`, exit 0 | | |
| N20 | Hit-count condition | editors/index.md "Breakpoints" (`hitCondition`) | `BP-HITS` with hit condition `== 4` | One stop, `step` = 3 | | |
| N21 | Hit-count `% <n>` and `>= <n>` | same | `BP-HITS` with `% 3`, then `>= 9` | `% 3` on a fresh breakpoint: stops at `step` 2, 5, 8. `>= 9` on a fresh breakpoint (editing keeps the hit count): stops at `step` 8, 9 | | |
| N22 | Value condition | editors/index.md "Breakpoints" (`condition`, `<path> <op> <literal>`) | `BP-HITS` with `step == 7` | One stop, `step` = 7, `*running` = 42 | | |
| N23 | Unparsable condition | editors/index.md "Breakpoints" | `BP-HITS` with `step +` | Breakpoint shown unverified with the parser's message; session continues | | |
| N24 | Logpoint | editors/index.md "Breakpoints" (`logMessage`) | `BP-LOG` with `step={step} running={*running}` | 10 console lines, no stop; last is `step=9 running=90` | | |
| N25 | Breakpoint in a linked shared library | not in editor docs: breakpoints.mdx "Function" / `help break` ("shared libraries with debug info") | `BP-SHARED` in `libs/shared.rs` | Verified at launch; stops in `dx_shared_checksum`; locals show `index`, `total` | | |
| N26 | Breakpoint in a dlopen'ed library | not in editor docs: `help break` | `BP-PLUGIN` in `libs/plugin.rs`, set before launch | Unverified (pending) at launch, verified after `dlopen`; stops with `value` = 14 | | |
| N27 | Step over scoped-thread code | stepping.mdx; walkthrough.md "rayon" paragraph | `next` at `BP-SCOPE-CALL` | Stops at `BP-AFTER-SCOPE`, no hang, no stop in a worker | | |
| N28 | Step out over scoped-thread joins | stepping.mdx "Step out" | `stepOut` from `BP-SCOPE-ENTER` | Back in `main` at the `parallel_sum` call line; no hang | | |
| N29 | Breakpoint on worker threads | editors/index.md (`threads`) | `BP-WORKER` | Stops on a non-main thread; Threads view lists the scope workers | | |
| N30 | Inlined frame in the stack | editors/index.md "Inspection" (`stackTrace` includes `[inlined]` frames) | `BP-INLINE` | Top frame `dx_demo::scale` marked inlined (or `[inlined]`), next frame `dx_demo::main`; record which frame the editor selects and whose locals it shows | | |
| N31 | Statics and Registers scopes | editors/index.md "Inspection" (`scopes`) | any stop | Statics and Registers scopes expand with values | | |
| N32 | launch `cwd` and `env` | editors/index.md "Lifecycle" (`launch` `cwd`, `env`) | config with `"cwd": "/tmp"`, `"env": {"DX_PLUGIN": "/nonexistent"}` | `dx-demo` still finds the plugin (falls through to the next candidate) and exits 0; to see env apply, `"env": {"DX_PLUGIN": "<abs path of libdx_plugin.dylib>"}` makes the `dlopen` line print that path | | |
| N33 | Guide Status line | epic C4 | the editor's guide page | Status line updated to this run (W2/W3 PR) or a finding filed | | |
| N34 | Leftover processes | AGENTS.md "Leaked processes" | after the editor session | `pgrep -fl dx-demo` prints nothing (exit 1); `just kill-fixtures` reports nothing | | |

## 9. ferros-sdk embedder (C5)

Build an out-of-tree program (a fresh `cargo new` outside the repository, depending on `ferros-sdk` by `path` or `git`) from [crates/ferros-sdk/README.md](../../crates/ferros-sdk/README.md) and rustdoc (`cargo doc -p ferros-sdk --open`) only.

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| S1 | Add the dependency | crates/ferros-sdk/README.md (does it say how? if not, a finding) | `ferros-sdk = { path = "<repo>/crates/ferros-sdk" }` or `git = ...` | Builds outside the ferros workspace with the pinned toolchain or stable | | |
| S2 | The example compiles as written | crates/ferros-sdk/README.md "Example" | README code with `/path/to/binary` = `$BIN`, `callee` = `dx_demo::describe` | Compiles with no edits beyond the two strings | | |
| S3 | Signing the embedder | not in the SDK README: signing.md / `just sign-debugger` | the built embedder binary | Without the entitlement it fails with a clear `permission_denied`-style error; after `just sign-debugger <bin>` it runs (or the doc gap is filed) | | |
| S4 | Launch, stop at a breakpoint, read a local | epic C5; README example | run it against `$BIN` | Prints `inventory = ...` and the other `describe` locals after `step_over_and_wait` | | |
| S5 | Repo example runs | crates/ferros-sdk/README.md (`examples/inspect_locals.rs`) | `cargo run -p ferros-sdk --example inspect_locals -- $BIN dx_demo::describe` | Prints `describe`'s locals | | |
| S6 | `native_capturing` output events | rustdoc `ferros_sdk::native_capturing`, `ControllerEvent::Output` | capture `$BIN`'s stdout | `[dx-demo]` lines arrive as `ControllerEvent::Output` | | |
| S7 | Typed errors | rustdoc `ferros_controller::Error` | `set_breakpoint(BreakpointLocation::Function("nope".into()))`; `start` with a missing path | Errors are typed and their `Display` is actionable | | |
| S8 | Controller drop cleans up | crates/ferros-controller/AGENTS.md (`Controller` drop kills a launch) | drop the controller mid-session | `pgrep -fl dx-demo` prints nothing afterwards | | |
| S9 | Leftover processes | AGENTS.md | after S1-S8 | `pgrep -fl dx-demo` prints nothing | | |

## 10. Terminal UI (epic #803 C4, C12; epic #845 C1-C7, C9; epic #864 C1-C6)

Follow only [tui.mdx](../../docs/guide/tui.mdx) (`docs/guide/tui.mdx`) and the CLI reference it links; a key or behaviour that page does not describe is a finding. Run every U check first in one terminal (Ghostty or Terminal.app), then the matrix in the rest. Epic [#803](https://github.com/JamalLyons/ferros/issues/803) criteria: C4 workflows U1-U8 end to end, C12 this walkthrough on the terminal matrix plus owner sign-off, which unblocks the Homebrew tap (#756). The workflows are U1-U8 of [docs/design/tui.md](../../docs/design/tui.md) section 1.

`T` below is `ferros launch --tui $BIN`. Everything after `$BIN` goes to dx-demo, so type a Ferros option written after `T` before `$BIN`: `T --ascii -- --echo` is `ferros launch --tui --ascii $BIN -- --echo`. On launch, program output never draws over the screen: it lands in Output (6). An attached process keeps writing where it already did, so start the `--loop` target for U2 in another tab.

### Workflows

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| U1 | Launch, break, step, inspect, continue | tui.mdx "Start it", "The screen", "Keys" ("Run", "Pane keys"), "Commands" (`:expand`) | `T`; `:break main.rs:<L:VALUES>`, `c`; in Variables (`2`) open `inventory` and `numbers` with `l`/`Enter`; `:expand numbers[3]`; `n` to `BP-STEP-CALL`, `s`, `f`, `n`; `c` to the end | Entry stop with status bar `■ STOPPED` `at entry`; `breakpoint 1` stop with `▶` on `BP-VALUES`; `inventory` shows 4 fields, `numbers` 16 children paged in as they scroll on screen, `numbers[3]` = `4` selected and Variables focused; `s` stops at `BP-STEP-IN` in `describe`, `f` returns to `main`, `n` moves one line and opened values stay open; `□ EXITED code 0`, hints offer `r relaunch` and `q quit` | | |
| U2 | Attach to a running process | tui.mdx "Start it" (`ferros attach --tui`), "Keys" "Other" (`q` on attach), "Errors, exits and suspend" | in another tab `$BIN --loop 120`; here `ferros attach --tui <pid>`; `c`; `:break main.rs:<L:TICK>` while running; inspect `tick`, `history`; `q` | Status bar `attached`, stop reason `attached`; `▶ RUNNING 0:NN` while running; breakpoint edit accepted while running, stop at `BP-TICK`; `q` asks `detach and leave it running?`; after yes the shell shows `detached from process <pid>` and dx-demo keeps ticking. Kill it by pid | | |
| U3 | Find out why it panics | tui.mdx "Keys" "Breakpoints" (`P`), "Navigate" (`u`/`d`), "The screen" (stop reason `panic`) | `T -- --panic`; `P`, `c`; `u`, `d` | Breakpoints shows `catch panic: on`, status bar says `catch panic: on`; stop reason `panic` with the message `dx-demo panic: --panic`; the stop already selects `dx_demo::explode` at `BP-PANIC` (panic machinery frames above it in Stack) with `reason` = `"--panic"` in Variables; `u` selects `dx_demo::main`, `d` returns to `explode` | | |
| U4 | Watch a loop without stopping | tui.mdx "Keys" "Breakpoints" (REPL `:break ... if` / `log`), "Panes" (Output `◆`), "Breakpoint marks" | `T`; `:break main.rs:<L:LOG> log "step={step} running={*running}"`; `:break dx_demo::accumulate if step == 7`; `c` | Breakpoints lists both with `◆` and `◐` (Source shows them once it shows `main.rs`); 7 `◆` lines (`step=0`..`step=6`) stream into Output before one stop with `step` = 7; `c` adds the last three and runs to exit 0 | | |
| U5 | Debug threaded code | tui.mdx "Panes" (Threads, Stack), "Pane keys" (Threads `Enter`), "Keys" "Run" (`n`) | `T`; `:break main.rs:<L:WORKER>`, `c`; Threads (`4`), `j`, `Enter`; `:delete 1`; `:break main.rs:<L:SCOPE-CALL>`, `r` (answer `y` to `relaunch?`), `c`, `n` | Stop on a worker; Threads lists main and the scope workers with their top frames; `Enter` switches Stack, Source and Variables to that thread; `n` at `BP-SCOPE-CALL` stops at `BP-AFTER-SCOPE` without hanging | | |
| U6 | Break in a library that loads later | tui.mdx "Breakpoint marks" (`◌` pending, `●`), "Panes" (Breakpoints `pending:`) | `T`; `:break plugin.rs:<L:PLUGIN>`; `c` | Breakpoints row shows `◌` and `pending:` with a reason; after `c` the row turns `●` and the stop is in `dx_plugin_transform` with `value` = 14 | | |
| U7 | Stay in the session across runs | tui.mdx "Keys" "Run" (`r`), "Errors, exits and suspend" | after U1's exit, `r`, `c`; then at the stop `r` again | `r` relaunches at once after the exit (no question) and the U1 breakpoint is listed and hit again; `r` on a live program asks `relaunch?` first | | |
| U8 | Drop to commands | tui.mdx "Commands" (`:` line, editing keys, history) | at `BP-VALUES`: `:registers`, `:memory <sp>` (an address from `:registers`), `:memory` alone, `:globals dx_demo`, `:images`, `:print numbers[3]`, `:help print`, `:nope`; `Up` on an empty `:` line; `Tab` after `:bre` | Each prints the REPL's text in Console (7), `:memory` alone its usage line; `:print numbers[3]` = `4`; `:nope` shows `error: ...` on the message line and the full text in Console; `Up` recalls the last line (shared `~/.ferros_history`); `Tab` completes `break` | | |
| U9 | Start-up refusals | tui.mdx "Start it" | `ferros launch --tui $BIN < /dev/null`; `ferros launch --tui --terminal $BIN`; `ferros launch --tui --json $BIN` | First exits with `--tui needs a terminal: stdin and stdout must both be a terminal`; the others are refused by argument parsing; no dx-demo left | | |
| U10 | Leftover processes | AGENTS.md "Leaked processes" | after U1-U9 | `pgrep -fl dx-demo` prints nothing | | |

#### Second release (epic [#845](https://github.com/JamalLyons/ferros/issues/845))

U11-U20 cover the second release's features (epic #845 C1-C7). `C` is a config file written for the check under a throwaway `XDG_CONFIG_HOME` (e.g. `/tmp/dxw/xdg/ferros/config.toml`), so the run never touches `~/.config/ferros`.

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| U11 | Watch expressions (#845 C1) | tui.mdx "Commands" (`:watch`, `:unwatch`), "Pane keys" (Variables `w`) | `T`, `:break main.rs:<L:VALUES>`, `c`; `:watch inventory.slots`, `w` on `inventory`, `:watch nope.x`; `n`; `:watch`; `:unwatch 3`; `r`, `y`, `c` | A Watch section above Locals: `inventory.slots 12`, `inventory` opens like a local, `nope.x` shows its error dimmed; kept across `n` and the relaunch; `:watch` numbers them in Console | | |
| U12 | Statics (#845 C2) | tui.mdx "Panes" (Variables `Statics`) | at `BP-VALUES`, `G`, `l` on `Statics` | `Statics  1 static` opens to `dx_demo::BANNER  "dx-demo"`, type line `&str` | | |
| U13 | Registers pane (#845 C2) | tui.mdx "Panes" (8 Registers), "Pane keys" (Registers `x`) | at `BP-VALUES`: `8`; `n`; `x`; `u` | `pc`, `sp`, `fp`, `lr`, `cpsr`, `x0`.. in hex; after `n` the changed ones carry `•`; `x` switches to decimal (`dec` on the border); `u` shows the caller's recovered registers with `frame 1` on the border | | |
| U14 | Memory pane (#845 C2) | tui.mdx "Panes" (9 Memory), "Pane keys" (Memory, Variables `m`), "Commands" (`:memory`) | at `BP-VALUES`: `m` on `numbers`, on `inventory.owner`, on `Statics` → `BANNER`; `:memory <sp>`; `j`, `Home`, `g`; `:memory 0x8`; `z` | `m` shows what a pointer, reference, slice or `&str` points at and says why not otherwise; `:memory` focuses Memory at the address with that byte selected, 16 (8 when narrow) bytes a row; `Home` goes back, `g` opens `:memory `; unmapped rows `??`; the title names the address | | |
| U15 | Images pane (#845 C2) | tui.mdx "Panes" (0 Images), "Pane keys" (Images `U`) | `T`, `0`; `:break plugin.rs:<L:PLUGIN>`, `c`, `0`, `G`; `U` | Load address, `dbg` on dx-demo and `libdx_shared.dylib`, footer `N images · 2 dbg`; after the plugin stop `libdx_plugin.dylib` is marked `•` with `dbg`, footer `3 dbg`; `U` shows each UUID and `uuid` on the footer | | |
| U16 | Stop history (#845 C3) | tui.mdx "Keys" "Other" (`H`) | after a few stops and a relaunch: `H`, `k`, `Enter`, `Esc` | Every stop, oldest first, with number, time, reason, thread, function and `file:line`; `Enter` shows that stop's line in Source | | |
| U17 | Thread names and stop marks (#845 C4) | tui.mdx "Panes" (4 Threads) | `T -c 'break main.rs:<L:WORKER>' -c continue`; `4` | `main` and `dx-worker-0`.. by name; every worker stopped at the breakpoint carries `● bp 1` | | |
| U18 | Config file (#845 C5) | tui.mdx "Config file", "Commands" (`:config`) | `C` with `[tui] layout = "compact"`, `mouse = false`, `[tui.keys] step_over = ["N", "F10"]`, `continue = "Ctrl-G"`, `[tui.theme] error = "light_red"`, `current_line = "blue"`; `XDG_CONFIG_HOME=… T`; `Ctrl-G`, `N`, `n`; `:config path`; a conflicting `C` (`step_over = "j"`) then `:config reload`; a fixed `C` and `:config reload`; a broken `C` (`[tui] bogus = 1`) at start; a relative `XDG_CONFIG_HOME` | Compact layout, mouse off, `Ctrl-G` continues, `N` steps, `n` does nothing; hints show the rebound keys; current line blue, errors light red; `:config path` names the file; the conflict is an error naming both and changes nothing; the fixed file applies; a broken file at start leaves the defaults, keeps the first error on the message line and prints every error to stderr after quitting; a relative `XDG_CONFIG_HOME` is ignored (`~/.config/ferros/tui.toml`) | | |
| U19 | Open file / go to function (#845 C6) | tui.mdx "Keys" "Breakpoints" (`o`) | `T`; at the entry stop `o`, type `describe`, `Enter`, `b`, `c` | `dx_demo::describe  src/main.rs:79` first; `Enter` shows it in Source with the cursor on it; `b` adds `breakpoint 1 at line 79`; `c` stops in `describe` | | |
| U20 | Program output colors (#845 C7) | tui.mdx "Program output and stdin", "Commands" (`:output colors`) | `T -- --ansi`, `c`, `6`, `z`; `:output colors off`; `NO_COLOR=1 T -- --ansi` | `red green blue bright-magenta` in their colors, `bold dim italic underline` styled; RGB, 256-color, background and blink dropped; clear, title, link and bell stripped (no screen change); `10%\r50%\r100%` shows `100%`; stderr marked `!`; `off` shows it plain; `NO_COLOR` keeps the styles only | | |

#### Third release (epic [#864](https://github.com/JamalLyons/ferros/issues/864))

U21-U25 cover the third release (epic #864 C1-C5). Run them with the throwaway `XDG_CONFIG_HOME` of U18, so `ferros tui`'s `recent.json` lands there too.

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| U21 | Disassembly (#864 C1) | tui.mdx "Disassembly", "Pane keys" (Source `D`); cli.md `disassemble` | `T`: at the entry stop `i`, `j` to a later instruction, `b`, `c`; `:break dx_demo::main`, `c`, `D`, `i`, `D`; `:dis pc 4` | The entry stop (`_dyld_start`) shows its instructions in Source with `(disassembly)` in the title and `▶` on the pc; `i` moves `▶` one instruction (`step`); `b` says `breakpoint N at 0x…`, `●` in the gutter, `c` stops there; `D` in `main` lists it from `+0` with `main.rs:<L:MAIN>` on the bottom border, `D` again shows the source | | |
| U22 | Interactive stdin (#864 C2) | tui.mdx "Program output and stdin" (`--stdin tty`), "Pane keys" (Output `Enter`) | `T --stdin tty -- --echo`, `c`, `6`, `Enter`, type a line, `Enter`; `Esc`, `:break main.rs:<L:ECHO>`, `6`, `Enter`, type `abx` `Backspace` `c` `Enter`; `Esc`, `c`; `Ctrl-D` on an empty line; `ferros launch --no-tui --stdin tty $BIN` | `echo stdin tty=true`; border `INPUT (Esc leaves)`; the typed line echoed and `echo 1: <line>`; the program reads `abc` and stops at `BP-ECHO`; `Ctrl-D` ends it (`echo done`, exit 0); without the TUI: `--stdin tty needs --tui`, exit 1 | | |
| U23 | `ferros tui` (#864 C3) | tui.mdx "Pick a target: `ferros tui`" | `ferros tui`: `Program` `tools/dx-walk` `Tab`, `demo/target/debug/dx-d` `Tab`, `Enter`, `Env` `DXW=1`, `Enter`, `q`; `ferros tui` again from another directory, `Down` to Recent, `Enter`; `ferros tui`, `F2`, filter `dx-demo` (a `--loop 120` running), `Enter`, `c`, `:break main.rs:<L:TICK>`, `q`, `y`; `F2`, filter a system process, `Enter`; `ferros tui -c 'break dx_demo::describe' -c continue`, launch | `Tab` completes (a completion list for several matches); the launch opens the debugging screen; Recent lists it and relaunches it from any directory; Attach lists dx-demo first, attaches (`attached`), stops at `BP-TICK`, detaches leaving it running; a protected process says why (`system protected`) and the dialog stays; `-c` lines run after the dialog's launch (`breakpoint 1` in `describe`) | | |
| U24 | Watchpoints (#864 C4) | tui.mdx "Pane keys" (Variables `W`, Breakpoints `x`), "Breakpoint marks" (`◉`); breakpoints.mdx "Watchpoints" | `T -c 'break main.rs:<L:COUNTER>-1' -c continue`; `2`, `W` on `counter`, `c`; `5`, `x` on the watchpoint; again: `W` on `numbers`, `mode`, then on four scalars and a fifth | `watchpoint 1: counter (8 bytes, write)`; the stop's status bar `watchpoint 1: counter 0 -> 2`; Breakpoints row `◉ 1 counter write u64 1`; `x`: `watchpoint 1 deleted`; a value over 8 bytes refused with its size; the fifth: `all 4 hardware watchpoint slots are in use` | | |
| U25 | Step into a closure through std (#864 C5) | stepping.mdx "The step filter"; tui.mdx "Known limits" | `T -c 'break main.rs:<L:CLOSURE-CALL>+2' -c continue`; `s`; `n`, `n` | `s` stops at `BP-CLOSURE-BODY` in `dx_demo::main::{closure#1}` with `v` = `1`; stepping on returns to the next call of the closure or to `main` | | |

### Terminal matrix

Run the M checks in each column: Terminal.app, iTerm2, Ghostty, kitty, WezTerm, Alacritty, the VS Code integrated terminal, and tmux 3.x inside two of them (record which, e.g. Ghostty and Terminal.app; `tmux -V` for the version). Fill the grid below with `pass`, `fail`, `confusing` or `n/a` per cell and file one issue per distinct failure; note the terminal version (`$TERM_PROGRAM $TERM_PROGRAM_VERSION`) in the run file. Default terminal settings, except as a check says; macOS Terminal and iTerm2 bind some F-keys to the system (Mission Control, Show Desktop): record that as the result, then retry with the system shortcut off.

| # | Check | Follows | Target | Expected |
|---|---|---|---|---|
| M1 | F-keys | tui.mdx "Keys" "Run" (`F5`, `F10`, `F11`, `F6`), "Breakpoints" (`F9`) | `T` with `-c 'break dx_demo::describe'`: `F5`, `F10`, `F11`, `F9` on a Source line; `T -- --loop 30`: `F5`, `F6` | Each acts as its letter key; `F6` interrupts with stop reason `interrupted` |
| M2 | `Shift-F11` | tui.mdx "Keys" "Run" (`F23` note) | stopped in `describe`: `Shift-F11` | Finishes to `main` (some terminals send `F23`; both must work) |
| M3 | Mouse | tui.mdx "Mouse" | click a tab, a pane row, the Source gutter, `▸` in Variables; wheel over an unfocused pane; `Shift`-drag | Tab click focuses; gutter click toggles a breakpoint; `▸` expands; wheel scrolls without moving focus; `Shift`-drag selects text (or record the terminal's own modifier) |
| M4 | `--no-mouse` and `:mouse` | tui.mdx "Start it" flags, "Commands" (`:mouse`) | `T --no-mouse`, drag to select; `:mouse on`, `:mouse` | Plain drag selects text; after `:mouse on` clicks work again; `:mouse` names the state |
| M5 | Unicode glyph widths | tui.mdx "Breakpoint marks", "The screen" | breakpoints of every kind (`●◐◆◌○`), Stack with `┄`, Variables with `▸▾` | Every border is straight and every column lines up: no glyph drawn double-width, no shifted right border |
| M6 | `--ascii` | tui.mdx "Colors and ASCII" | `T --ascii`, then `FERROS_ASCII=1 ferros launch --tui $BIN` | Marks `* ? @ o - > v > :` and `+-\|` borders; no Unicode symbol left on screen |
| M7 | Light and dark themes | tui.mdx "Colors and ASCII" | the terminal's default light and dark profiles | Every text readable in both: no invisible dim text, selection visible in reverse video, focus still shown by the heavy border and bracketed number |
| M8 | Monochrome | tui.mdx "Colors and ASCII" (`NO_COLOR`, `--color`) | `NO_COLOR=1 ferros launch --tui $BIN`; `--color always` with it; `--color never` | No color with `NO_COLOR` and `never`, color with `always`; usable: `▶`, marks, `!`, `error:` still there |
| M9 | Resize | tui.mdx "Layout by terminal size" | drag the window through 160×40, 120×34, 80×24, 60×16, 50×12 and back (`stty size` or the title bar for the size); `z`, `:layout compact` | Wide, medium, compact, narrow and `terminal too small (60×16 needed)` in turn, no artifacts left behind; `q` still works when too small; `Ctrl-L` redraws |
| M10 | `Ctrl-Z` / `fg` | tui.mdx "Keys" "Other" (`Ctrl-Z`), "Errors, exits and suspend" | stopped: `Ctrl-Z`, `jobs`, `fg`; running (`T -- --loop 30`, `c`): `Ctrl-Z`, `fg` | Shell prompt on a normal screen (no raw mode, no mouse codes when clicking); `fg` redraws the full screen; when running, the program is interrupted first (`interrupted`) |
| M11 | `Ctrl-C` and quit restore | tui.mdx "Keys" "Run" (`Ctrl-C`), "Errors, exits and suspend" | stopped: `Ctrl-C`, `Ctrl-C`; then `q`, yes; also `kill -TERM <ferros pid>` from another tab | `press q to quit`, then `quit ferros?`; after quit the shell prints `killed process <pid>` and echoes typed text; after `SIGTERM` the terminal is restored too; `pgrep -fl dx-demo` prints nothing |
| M12 | Second-release panes (#845 C2, C3, C6) | tui.mdx "Panes" (8, 9, 0), "Keys" "Other" (`H`), "Breakpoints" (`o`) | at 160×40: `T -c 'break plugin.rs:<L:PLUGIN>'`, `c`, `:watch value`, `:memory 0x8`, `8`, `0`, `n`; `H`; `o` | Registers, Memory and Images join their tab groups; `•`, `›`, `◌` and borders single width, every border straight; Memory rows all filled; history and picker overlays drawn inside the screen |
| M13 | Program colors and themes (#845 C7) | tui.mdx "Program output and stdin", "Colors and ASCII" | `T -- --ansi`, `c`, `6`, `z` in the terminal's default dark and light profiles; the M12 screen in light | Program colors and styles shown as the terminal's own palette; every TUI role, the dimmed watch error and the changed-register mark readable in both |
| M14 | Rebound keys and mouse on new panes (#845 C5) | tui.mdx "Config file", "Mouse" | `C` with `[keys] continue = ["c", "F5", "Ctrl-G"]`; `Ctrl-G` at entry; click the `8 Registers` tab | `Ctrl-G` reaches ferros (not the terminal or editor) and continues; the tab click focuses Registers |

| Terminal | M1 | M2 | M3 | M4 | M5 | M6 | M7 | M8 | M9 | M10 | M11 | M12 | M13 | M14 | Issue |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| Terminal.app | | | | | | | | | | | | | | | |
| iTerm2 | | | | | | | | | | | | | | | |
| Ghostty | | | | | | | | | | | | | | | |
| kitty | | | | | | | | | | | | | | | |
| WezTerm | | | | | | | | | | | | | | | |
| Alacritty | | | | | | | | | | | | | | | |
| VS Code terminal | | | | | | | | | | | | | | | |
| tmux 3.x in ______ | | | | | | | | | | | | | | | |
| tmux 3.x in ______ | | | | | | | | | | | | | | | |

### Sign-off

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| T1 | Owner sign-off | epic #803 C12 | the filled run file `results/<date>-tui.md` posted on #803 | Owner signs off on the epic; every failure has an issue; unblocks #756 | | |
| T2 | Owner sign-off of the second release | epic #845 C9 | the filled run file posted on #845 | Owner signs off on #863; every failure has an issue blocking it | | |
| T3 | Owner sign-off of the third release | epic #864 C6 | the filled run file posted on #877 | Owner signs off on #877; every failure has an issue blocking it | | |

## 11. Async debugging — Tokio 1.x (epic #1074 C1–C9)

Build `async-demo` first: `cargo build --manifest-path tools/dx-walkthrough/async-demo/Cargo.toml`. Set `ABIN=tools/dx-walkthrough/async-demo/target/debug/dx-async-demo`. Find line numbers with `rg -n 'BP-ASYNC-' tools/dx-walkthrough/async-demo`. Every check follows [`docs/guide/async.mdx`](../../docs/guide/async.mdx).

| # | Check | Follows | Target | Expected | Result | Issue |
|---|---|---|---|---|---|---|
| A1 | REPL `tasks` and `bt --async` | async.mdx "REPL commands" | `ferros launch --no-tui $ABIN`, `break main.rs:<L:ASYNC-RUNNING>`, `continue`, `tasks`, `bt --async` | `tasks` lists 3 live Tokio tasks: 2 `idle` in `parked_leaf` at `BP-ASYNC-LEAF` and 1 `running` (with `(thread <tid>)`) in `running_task`; `bt --async` prints the running task's async frame | | |
| A2 | REPL `task <id>`, `bt`, `locals`, `up`, `thread` | async.mdx "REPL commands" | continuing A1: `task <parked_id>`, `bt`, `locals`, `up`, `locals`, `thread 1`, `bt` | `task <id>` selects the parked task (`*` in `tasks`); `bt` shows `#0` `parked_leaf` at `BP-ASYNC-LEAF` and `#1` `parked_outer` at `BP-ASYNC-OUTER`; `locals` in `#0` shows `index` and `scaled` (`0` or `10`); `up` moves to `#1`; `thread 1` returns `bt` to the OS call stack | | |
| A3 | Await-aware `next` across pending `.await` | async.mdx "Await-aware stepping" | `ferros launch --no-tui $ABIN`, `break main.rs:<L:ASYNC-STEP-BEFORE>`, `continue`, `next` to `BP-ASYNC-STEP-AWAIT`, `next` again | Stops on `BP-ASYNC-STEP-AFTER` inside `step_across_await` after the oneshot wakes; `locals` shows `seed = 10` and `received = 42` | | |
| A4 | Await-aware `finish` out of awaited `async fn` | async.mdx "Await-aware stepping" | `ferros launch --no-tui $ABIN`, `break main.rs:<L:ASYNC-FINISH-IN>`, `continue`, `finish`, `next` | `finish` stops back in `outer_caller` at `BP-ASYNC-FINISH-CALL`; the following `next` stops on `BP-ASYNC-FINISH-AFTER` with `result = 11` | | |
| A5 | `--json` and `ferros rpc` async payloads (`tokio_unstable` optional) | async.mdx "Scripts and agents", "Requirements and Tokio support" | `ferros rpc` (or `--json`) stopped at `BP-ASYNC-RUNNING`: `tasks`, then `async_backtrace` with `{"task_id": <parked_id>}`; optionally rebuild with `RUSTFLAGS="--cfg tokio_unstable"` and re-run `tasks` | `tasks` returns `async_tasks_list` with `runtime: "tokio"` and 3 tasks; `async_backtrace` returns the 2-frame chain; under `--cfg tokio_unstable`, each task includes a non-null `spawn_location` | | |
| A6 | TUI Async Tasks view | async.mdx "Terminal UI", tui.mdx "Panes" (4) | `ferros launch --tui -c 'break main.rs:<L:ASYNC-RUNNING>' -c continue $ABIN`: press `4`, `a`, move to an `idle` task, `Enter`, check Source/Variables/Stack (`3`), press `u`, then `4`, `a`, `Enter` | `[4 Threads] async tasks 3` lists the tasks; `Enter` shows `[3 Stack] task <id>`, Source at `BP-ASYNC-LEAF`, Variables with `scaled`; `u` moves to `parked_outer` at `BP-ASYNC-OUTER`; `4`, `a`, `Enter` returns to the OS thread | | |
| A7 | Editor DAP (`ferros dap`) | async.mdx "Editors (`ferros dap`)" | Open `tools/dx-walkthrough/async-demo` in Zed, VS Code, or nvim-dap with a breakpoint at `BP-ASYNC-RUNNING`, launch, inspect Call Stack / Threads | Parked tasks appear beside OS threads as `task #<id>: dx_async_demo::parked_outer [idle]`; clicking one shows its 2-frame await stack and `Locals` (`index`, `scaled`); stepping a parked task returns a clear error | | |
| A8 | Non-Tokio diagnostic | async.mdx "Requirements and Tokio support" | `ferros launch --no-tui $BIN` (`dx-demo`), `break main.rs:<L:MAIN>`, `continue`, `tasks` | Succeeds with no error and prints the no-supported-runtime diagnostic | | |
| A9 | No leftover async-demo processes | README "Recording results" | `pgrep -fl dx-async-demo` | Prints nothing (exit 1) | | |
| T4 | Owner sign-off of Phase 4 async debugging | epic #1074 C9 | the filled run file `results/<date>-async.md` posted on #1074 | Owner signs off on #1074; every failure has an issue | | |

## Coverage map

Every epic criterion and Phase 3.5 feature, and the checks that cover it.

| Item | Checks |
|---|---|
| C1 install and CLI docs | I1-I12, R1-R34 |
| C2 break on panic | R11-R13, J5, P6; Z18-Z19, V18-V19, N18-N19 |
| C2 hit-count conditions | R14-R15, P3; Z20-Z21, V20-V21, N20-N21 |
| C2 value conditions | R16-R17, P3; Z22-Z23, V22-V23, N22-N23 |
| C2 logpoints | R18, J6, P3; Z24, V24, N24 |
| C2 breakpoint in a linked shared library | R19; Z25, V25, N25 |
| C2 breakpoint in a dlopen'ed library (pending, then resolved) | R20-R21; Z26, V26, N26 |
| C2 next/finish over scoped-thread code | R22-R24; Z27-Z29, V27-V29, N27-N29 |
| C2 inlined-frame stop banner vs locals | R25; Z30, V30, N30 |
| REPL aliases (`p`, `fin`, `f`, ...) | R9 |
| `launch --cwd` / `--env` | R26-R27, P9; Z32, V32, N32 |
| Attach by pid | R28-R29, J8, P10; Z16, V16, N16 |
| `expand_value` over JSON and RPC | R6, J3, L3, P5 |
| Typed errors | R32, J7, L8, P8, S7 |
| C3 `--json` batch/command | J1-J9 |
| C3 interactive JSON-lines | L1-L10 |
| C3 `ferros rpc` | P1-P12 |
| C4 Zed / VS Code / nvim-dap smoke (17 editor smoke checks each) | Z1-Z17, V1-V17, N1-N17; Status lines Z33, V33, N33 |
| C5 ferros-sdk | S1-S9 |
| Leftover processes after each session | I12, R34, J9, L10, P12, Z34, V34, N34, S9, U10, M11 |
| #803 C4 TUI workflows U1-U8 | U1-U8 (U9 start-up refusals) |
| #803 C12 TUI terminal matrix and sign-off | M1-M11 per terminal, T1 |
| #845 C1 watch expressions | U11 |
| #845 C2 registers, memory, statics and images | U12-U15, M12 |
| #845 C3 stop history | U16, M12 |
| #845 C4 thread names and per-thread stop reasons | U17 |
| #845 C5 config file | U18, M14 |
| #845 C6 open file / go to function | U19, M12 |
| #845 C7 program output colors | U20, M13 |
| #845 C9 walkthrough of the second release | U1-U20, M1-M14 per terminal, T2 |
| #864 C1 disassembly | U21 |
| #864 C2 interactive stdin | U22 |
| #864 C3 `ferros tui` launcher and process picker | U23 |
| #864 C4 watchpoints | U24 |
| #864 C5 step through std into user closures | U25 |
| #864 C6 walkthrough of the third release | U1-U25, T3 |
| #1074 C1-C9 Phase 4 async debugging (Tokio 1.x, await-aware stepping, REPL/JSON/RPC, DAP, TUI) | A1-A9, T4 |
