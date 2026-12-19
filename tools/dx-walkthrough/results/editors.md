# W3 results: `ferros dap` in Zed, VS Code and nvim-dap (#762)

- **Date:** 2026-12-09
- **ferros:** trunk `a9e2e76`, `~/.cargo/bin/ferros` from `just install` (`ferros 0.1.0-alpha.0`, `codesign -d --entitlements -` lists `com.apple.security.cs.debugger`)
- **Machine:** macOS 27.2.1 (26B131), arm64
- **Editors:** Zed 1.31.0 (an update was staged during the run; not applied). VS Code 1.150.0 (`c1c08d4`). Neovim 0.12.7 with nvim-dap `cfa2d58f4537aca6ca83e2de1a0d9f1491121264` (2026-09-11).
- **Targets:** `tools/dx-walkthrough/demo` (`dx-demo`, dev profile), and `~/Developer/Personal/convex-typegen` on `examples/basic` (opt-level 1, rayon, `panic = "abort"`).
- **Run by:** Opus 5.5 as the W3 sub-agent. The GUI was driven with `dx-drive` (plus a local copy with `move`/`rclick` for hover, kept in `/tmp`). Neovim ran headless.

## Setup actually used

- **DAP logs:** each editor's adapter command points at a git-ignored wrapper, `results/ferros-<editor>.sh`. It exports `FERROS_BIN=$HOME/.cargo/bin/ferros` and `FERROS_DAP_LOG_DIR=results/dap-logs/<editor>`, then execs the `ferros-logged` shim (then `tools/zed-e2e/ferros-logged`, now [`tools/dx-walkthrough/ferros-logged`](../ferros-logged)). Logs: `results/dap-logs/{zed,vscode,nvim}/<stamp>-<pid>.{in,out,err}` (git-ignored).
- **Zed:** followed zed.md, except that the `dap.CodeLLDB` override went in the git-ignored project-local `demo/.zed/settings.json`, not `~/.config/zed/settings.json`. `demo/.zed/debug.json` has the guide's two configs plus launch variants for `--loop 60`, `--panic`, `--caught-panic`, and `cwd`/`env` (untracked; not proposed for commit). Zed asked once to trust the project's settings. convex-typegen got a temporary `.zed/` that was removed afterwards; its working tree is clean.
- **VS Code:** the guide's extension went in as `~/.vscode/extensions/ferros-dap/package.json`, with `program` set to the wrapper. The guide's `.vscode/launch.json` is in `demo/.vscode/` (git-ignored), with the same extra launch variants. VS Code showed a sign-in prompt and a workspace-trust prompt; Restricted Mode blocks debugging. No user settings were changed.
- **nvim-dap:** `NVIM_APPNAME=nvim-ferros`. `~/.config/nvim-ferros/init.lua` is the guide's config verbatim, with `command` set to the wrapper. nvim-dap is cloned into `~/.local/share/nvim-ferros/site/pack/dap/start/nvim-dap`. Every N check ran with `nvim --headless -c 'luafile …'`. The scripts use the guide's configs and the public `dap` API: `toggle_breakpoint`, `set_breakpoint`, `continue`, `step_*`, `pause`, `terminate`, `disconnect`, `set_exception_breakpoints`, `dap.ui.widgets.hover`, `dap.repl.execute`. State came from `dap.listeners` and the DAP logs. Configs with args use `dap.run` with the same adapter. `vim.fn.input` and `vim.ui.select` were stubbed to answer the guide's prompts. Nothing was checked visually in a terminal UI, so N2's highlight and N5's popup are verified by state, not by eye.

## Zed 1.31.0

| # | Result | Notes | Finding |
|---|---|---|---|
| Z1 | pass | `initialize` (`clientID: zed`, `adapterID: CodeLLDB`), `launch`, `setBreakpoints`, `setExceptionBreakpoints []`, `configurationDone`. | |
| Z2 | pass | Stops at BP-VALUES (206) with the line highlighted; the breakpoint is verified. On continue, a second stop at 206 (#766). Zed then showed the session as running and stayed stuck (see Z-UP1). | #766, Z-UP1 |
| Z3 | pass | Locals list `mode`, `inventory`, `numbers`, `stock`, `maybe` with values. | |
| Z4 | pass | `numbers` has 16 children `[0]=1`..`[15]=16`; `stock` has 3; `inventory` has 4 fields. | |
| Z5 | pass | Hover over `inventory` sends `evaluate` `context: hover`; the tree shows `slots: 12`. Zed sends the identifier under the cursor, not `inventory.slots`. | |
| Z6 | pass | `ctrl+f11` from BP-STEP-CALL goes to `describe` at main.rs:79. | |
| Z7 | pass | `shift+f11` goes back to main.rs:212, mid-statement. | |
| Z8 | pass | Fresh run: `f10` from 212 stops at 213. | |
| Z9 | pass | Continue runs to BP-END, then exits 0. | |
| Z10 | pass | `--loop 60`: a breakpoint toggled at BP-TICK while running stops within ~1 s. | |
| Z11 | pass | `tick = 16`, `history` len 16. | |
| Z12 | n/a | Zed 1.31 has no UI to add a function breakpoint; the command palette has nothing for it. | |
| Z13 | pass | stdout and stderr `[dx-demo] tick N` lines appear in the Console. | |
| Z14 | pass | `f6` gives `stopped reason: pause`, with the stack in `run_loop`/sleep. | |
| Z15 | pass | `shift+f5` sends `terminate`; `pgrep -fl dx-demo` is empty. | |
| Z16 | pass | Attached to a dx-demo started from the demo dir (`./target/debug/dx-demo`); this works only because Zed starts the adapter with cwd = the worktree root, the same directory (see F1). BP-TICK hit; Detach sent `disconnect terminateDebuggee:false`; ticks continued; killed by pid. Zed also sent `terminate` after the disconnect and got no response, because the adapter had exited (harmless). | |
| Z17 | pass | Console `stock["bolts"]` gives `40`; `inventory.owner` gives `"ferros"`. | |
| Z18 | pass | Rust panic enabled in the Breakpoints tab. `stopped reason: exception`, `text: panic: dx-demo panic: --panic`, `explode` frame selected at 166; continuing exits 101. Zed sends no `exceptionInfo` and shows no panic message (editor UI). | |
| Z19 | pass | `--caught-panic` stops at 166; continuing gives `caught panic ok=true` and exit 0. | |
| Z20 | pass | Hit condition `== 4` from the Breakpoints tab: one stop, `step = 3`. | |
| Z21 | pass | `% 3`: steps 2, 5, 8. `>= 9`: steps 8, 9. Each on a fresh breakpoint. | |
| Z22 | pass | `step == 7`: one stop, `step = 7`, `*running = 42`. | |
| Z23 | pass (ferros); editor shows it wrong | ferros answers `verified: false` with the parser message. Zed 1.31 still draws the breakpoint as active and shows no message (editor UI). | |
| Z24 | pass | 10 `console` lines, no stop; the last is `step=9 running=90`. | |
| Z25 | pass | Unverified at launch, with "no source file matching … shared.rs has line information"; a `breakpoint changed verified:true` follows. Stops in `dx_shared_checksum` with `index`, `total`. The second stop on the same line hit Z-UP1 again. | #766, Z-UP1 |
| Z26 | pass | Unverified at launch, then `breakpoint changed verified:true` after `dlopen`; stops in `dx_plugin_transform` with `value = 14`. | |
| Z27 | pass | `f10` at BP-SCOPE-CALL goes to 225 (BP-AFTER-SCOPE) with `total = 136`. | |
| Z28 | pass | `shift+f11` from BP-SCOPE-ENTER goes back to main:224; no hang. | |
| Z29 | pass | Stops on 4 non-main threads; `threads` lists 5. | |
| Z30 | pass | Top frame `dx_demo::scale [inlined]` (selected), then `dx_demo::main` at 215; locals `value = 12`, `factor = 3`. | |
| Z31 | pass | Statics `dx_demo::BANNER = "dx-demo"`; Registers `pc`, `sp`, `x0`… | |
| Z32 | pass | `cwd: /tmp`, `DX_PLUGIN=/nonexistent`: falls through to the baked path, exit 0. `DX_PLUGIN=/tmp/dxplug/libdx_plugin.dylib` (a copy) prints that path. | |
| Z33 | pass | zed.md Status line updated. | |
| Z34 | pass | `pgrep -fl dx-demo` is empty; `just kill-fixtures` reports nothing. | |

## VS Code 1.150.0

| # | Result | Notes | Finding |
|---|---|---|---|
| V1 | pass | `initialize` (`clientID: vscode`, `adapterID: ferros`), `launch`, `setBreakpoints`, `setFunctionBreakpoints []`, `setExceptionBreakpoints`, `configurationDone`. | |
| V2 | pass | Stops at 206, verified. The second stop at 206 (#766) is handled correctly. | #766 |
| V3 | pass | Locals listed. | |
| V4 | pass | `numbers` 16, `stock` 3, `inventory` 4. | |
| V5 | pass | Hover over `inventory` shows the tree with `slots: 12` (`evaluate` `context: hover`). | |
| V6 | pass | **Debug: Step Into** goes to `describe:79`. F11 never reached VS Code (macOS Show Desktop); see the vscode.md note. | |
| V7 | pass | Shift+F11 goes back to main:212. | |
| V8 | pass | Fresh run: F10 from 212 stops at 213. | |
| V9 | pass | Continue exits 0. | |
| V10 | pass | `--loop 60`: a breakpoint added while running stops. | |
| V11 | pass | `tick = 9`, `history` len 9. | |
| V12 | pass | **Debug: Add Function Breakpoint** `dx_demo::describe`: verified at line 79, stops there. | |
| V13 | pass | stdout and stderr lines in the Debug Console, stderr in red. | |
| V14 | pass | F6 gives `pause`; stack `__semwait_signal < nanosleep < sleep < run_loop < main`. | |
| V15 | pass | Shift+F5 sends `terminate` + `disconnect`; no process left. | |
| V16 | partial | **Fails** on a dx-demo started as `./target/debug/dx-demo` from the demo dir: `attach` succeeds, but `setBreakpoints` returns "Cannot load symbols for ./target/debug/dx-demo: … unable to canonicalize ./target/debug/dx-demo: No such file or directory". ferros resolves the relative argv[0] path against its own cwd. Passes on a dx-demo started by absolute path: BP-TICK hit, `tick = 25`, **Debug: Disconnect** detaches, ticks continue. | F1 #784 |
| V17 | pass | Debug Console: `stock["bolts"]` gives `40`, `inventory.owner` gives `"ferros"`, `inventory.slots` gives `12`. | |
| V18 | pass | The **Rust panic** checkbox (mouse clicks missed it; keyboard focus + space worked). Exception widget "Exception has occurred: rust-panic / panic: dx-demo panic: --panic" from `exceptionInfo`; `explode` selected; exit 101. | |
| V19 | pass | `--caught-panic` stops at 166, then exit 0. | |
| V20 | pass | **Debug: Add Conditional Breakpoint** with Hit Count `== 4`: `step = 3`. | |
| V21 | pass | `% 3`: steps 2, 5, 8. `>= 9`: 8, 9. | |
| V22 | pass | Expression `step == 7`: `step = 7`, `*running = 42`. | |
| V23 | pass | Hollow (unverified) breakpoint; the tooltip shows the parser message; the session continues. | |
| V24 | pass | Log Message: 10 console lines, no stop. | |
| V25 | pass | Pending, then `changed verified`; stops with `index`, `total`. Every loop iteration stops twice (#766). | #766 |
| V26 | pass | Pending, then verified after `dlopen`; `value = 14`. | |
| V27 | pass | F10 at 224 goes to 225. | |
| V28 | pass | Shift+F11 from 88 goes back to main:224. | |
| V29 | pass | Four stops on four worker threads; Call Stack lists `thread 6403` (main, PAUSED) and the worker. Threads are named `thread <id>`, not by their Rust names. | |
| V30 | pass | `dx_demo::scale [inlined]` selected, then `dx_demo::main 215:19`; locals `value = 12`, `factor = 3`. | |
| V31 | pass | Statics and Registers expand. | |
| V32 | pass | `cwd: /tmp`, `env DX_PLUGIN=/tmp/dxplug/...` prints `dlopen /tmp/dxplug/libdx_plugin.dylib`; exit 0. | |
| V33 | pass | vscode.md Status line updated. | |
| V34 | pass | Nothing left over. | |

## nvim-dap (Neovim 0.12.7, nvim-dap cfa2d58), headless

| # | Result | Notes | Finding |
|---|---|---|---|
| N1 | pass | Guide config `Ferros: Launch` (program from the `input` prompt). `initialize` (`clientID: neovim`), `launch`, `setExceptionBreakpoints`, `configurationDone`. | |
| N2 | pass | Stops at 206; breakpoint state `verified: true`. The highlight was not checked by eye (headless). A second stop at 206 on continue (#766). | #766 |
| N3 | pass | `inventory`, `numbers`, `stock`, `maybe` with values. | |
| N4 | pass | 16 children; `stock` has 3; `inventory` has 4. | |
| N5 | pass | `require("dap.ui.widgets").hover("inventory.slots")` buffer shows `12`. | |
| N6 | pass | `step_into` goes to `describe:79`. | |
| N7 | pass | `step_out` goes to main:212. | |
| N8 | pass | Fresh run: `step_over` from 212 stops at 213. | |
| N9 | pass | Continue, then exit 0. | |
| N10 | pass | `toggle_breakpoint` at BP-TICK while running stops after 1.3 s. | |
| N11 | pass | `tick = 4`, `history` len 4. | |
| N12 | n/a | nvim-dap has no function-breakpoint command or API (no `setFunctionBreakpoints` anywhere in its Lua). A raw `session:request("setFunctionBreakpoints")` sent before `configurationDone` is the protocol-correct place, but nvim-dap's listener sends it after, by which time the demo has exited ("the program is not running", which is correct). Sent while a `--loop` program runs, it verifies (`run_loop` at 172). | |
| N13 | pass | `output` events in stdout/stderr categories reach the `dap-repl` buffer. | |
| N14 | pass | `pause` gives `reason: pause`; stack `__semwait_signal < nanosleep < sleep < run_loop < main`. | |
| N15 | pass | `terminate` ends the session; `pgrep` is empty. | |
| N16 | pass | Guide config `Ferros: Attach` (pid from the prompt), started by absolute path: BP-TICK hit, `tick = 2`; `disconnect({terminateDebuggee=false})` detaches and ticks continue; killed by pid. | |
| N17 | pass | `evaluate` repl gives `40` and `"ferros"`; `dap.repl.execute('stock["nuts"]')` gives `7`. | |
| N18 | pass | As the guide wrote it, `set_exception_breakpoints({"rust-panic"})` before a session prints "Cannot set exception breakpoints: No active session!" and does nothing (doc fixed). It works via `dap.defaults.ferros.exception_breakpoints = {"rust-panic"}` before launch, or `set_exception_breakpoints` during a session: `exception`, `panic: dx-demo panic: --panic`, `explode:166`; `exceptionInfo` gives the message; exit 101. | doc fix |
| N19 | pass | `--caught-panic` stops, then exit 0 (both ways). | |
| N20 | pass | `set_breakpoint(nil, "== 4")`: `step = 3`. | |
| N21 | pass | `% 3`: 2, 5, 8. `>= 9`: 8, 9. | |
| N22 | pass | `set_breakpoint("step == 7")`: `step = 7`, `*running = 42`. | |
| N23 | pass | `set_breakpoint("step +")`: state `verified: false` with the parser message; the session runs on to BP-END (which stops twice, #766). | #766 |
| N24 | pass | `set_breakpoint(nil, nil, "step={step} running={*running}")`: 10 console lines, no stop. | |
| N25 | pass | Shared breakpoint verified at launch (dyld had already run when nvim-dap's `setBreakpoints` arrived); stop with `index = 0`, `total = 0`. | |
| N26 | pass | Plugin breakpoint unverified with "no source file matching … plugin.rs", then verified; `value = 14`. | |
| N27 | pass | `step_over` at 224 goes to 225 on the same thread. | |
| N28 | pass | `step_out` from 88 goes to main:224. | |
| N29 | pass | Four stops on four distinct non-main threads; `threads` lists 5 (4 at the last). | |
| N30 | pass | Frames `dx_demo::scale [inlined]` and `dx_demo::main`; the inlined frame is selected; locals `value = 12`, `factor = 3`. | |
| N31 | pass | Statics `dx_demo::BANNER`; Registers `pc` etc. | |
| N32 | pass | `/nonexistent` falls through, exit 0; `/tmp/dxplug/...` is used. | |
| N33 | pass | nvim-dap.md Status line updated; Notes corrected. | |
| N34 | pass | Nothing left over. | |

## convex-typegen subset (Zed)

| Check | Result | Notes |
|---|---|---|
| Launch (`cwd` `examples/basic`, args as in #40) | pass | Writes `/tmp/dxw/ct-out.rs`; exit 0. |
| Line breakpoint `convex-typegen.rs:43` | pass | Verified, stops. |
| Locals | pass | Shown; values in this opt-level-1 build are mostly optimized out, as expected. |
| Step in (into `generate`) | pass | `src/lib.rs:127`. |
| Step over | pass | 127 to 129. |
| Step out | pass | Back to `convex-typegen.rs:43`. |
| Breakpoint `src/lib.rs:70` from the editor | pass | Zed sends the absolute path, so #772's ambiguity does not arise. |
| Next over rayon (`create_function_asts`) | pass | The first `next` stops at the second site of 70 (#766); the next goes to 72. No #771 error in this run (1 attempt). |
| Continue / exit | pass | Exit 0. |
| Stop | pass | No `convex-typegen` left. |

Side finding (F2, #785): a stray breakpoint (my own mis-keyed go-to-line) in std `raw_vec/mod.rs` at line 70, a doc-comment line, was moved 99 lines to `alloc::raw_vec::min_non_zero_cap` at line 169. ferros reported it verified at 169 and it stopped there. Reproduced in the CLI.

## Leftover processes

After every session: `pgrep -fl dx-demo; pgrep -fl convex-typegen; pgrep -fl "ferros dap"; pgrep -fl ferros-fixture-`.

| After | Result |
|---|---|
| Zed (demo) | empty |
| Zed (convex-typegen) | empty |
| VS Code | empty (attach targets killed by pid) |
| nvim-dap (each headless script) | empty (attach target killed by pid) |
| End of run | empty; `just kill-fixtures` reports nothing |

## Findings

### ferros

Filed as sub-issues of #758 with the `backlog` label: #784, #785.

- **F1 #784 (bug): `attach` to a process started with a relative path cannot load symbols.** The `images` main-image path is argv[0] as written (`./target/debug/dx-demo`). ferros canonicalizes it against its own cwd (`ferros-core/src/symbols/cache.rs` `canonical`), so every breakpoint fails with "Cannot load symbols for ./target/debug/dx-demo: Invalid argument: unable to canonicalize …". It reproduces in the CLI (`cd /tmp && ferros attach <pid>`, then `break dx_demo::run_loop`; trace `results/w3-attach-relative.jsonl`) and in any editor whose adapter cwd differs from the debuggee's (Z16 passed because Zed's adapter cwd was the demo directory). W2's R28 passed only because ferros ran from the same directory.
- **F2 #785 (bug): a line breakpoint on a line with no code slides into another function.** `break …/raw_vec/mod.rs:70` (a doc comment above `struct RawVec`) resolves to `alloc::raw_vec::min_non_zero_cap` at line 169, six sites, 99 lines down in a different item. breakpoints.mdx says "uses the next line that has code and says which line it chose". DAP reports `line: 169, verified: true`, which Zed and VS Code show as a moved breakpoint. The doc's rule as written allows it, but a slide should probably stop at the enclosing function's end.
- **Not a finding:** a breakpoint request sent after `configurationDone` to the default-mode demo is answered "the program is not running". That is correct: `dx-demo` exits about 0.11 s after `configurationDone` (raw-DAP probe `/tmp/nvt/rawdap_flow.py`: `exited` at 0.110 s, the response at 0.306 s). With `--loop`, the same late request verifies and stops.

### Upstream (editor)

- **Z-UP1, Zed 1.31.0:** a `stopped` event that arrives within ms of the `continue` response (the #766 second site of the same line) is not acted on. Zed sends only `threads`, no `stackTrace`; the UI stays "running"; pause and continue do nothing; only Stop recovers. VS Code and nvim-dap handle the same sequence. Seen at BP-VALUES and BP-SHARED. The ferros message order is correct: `continue` response, `continued`, `stopped`. Fixing #766 removes the trigger.
- **Zed 1.31.0:** an unverified breakpoint (`verified: false` with a `message`) is drawn as active and the message is not shown. The panic `exceptionInfo` is never requested.
- **Zed 1.31.0 / VS Code:** hover evaluates only the identifier under the cursor, not the full `a.b` path (VS Code needs a selection). Editor behaviour, not a ferros issue.
- **nvim-dap:** no function-breakpoint API; `set_exception_breakpoints` needs an active session (documented in nvim-dap).

### Doc fixes made here

- nvim-dap.md: the panic filter before a session needs `dap.defaults.ferros.exception_breakpoints`; listed the `set_breakpoint` forms; function breakpoints are not reachable from nvim-dap.
- zed.md: conditions are set from the Breakpoints tab; there is no function-breakpoint UI; a note on the Z-UP1 stall.
- vscode.md: workspace trust; F11 on macOS.
- Status lines in index.md, zed.md, vscode.md and nvim-dap.md.
