---
title: Editor integrations
description: Configure VS Code, Zed, and Neovim (nvim-dap) to debug Rust programs with ferros dap.
---

`ferros dap` is a Debug Adapter Protocol (DAP) server, the protocol editors use to talk to debuggers. Any editor with DAP support can use it. This section has tested setups for three:

| Editor | Setup | Tested version |
| --- | --- | --- |
| [VS Code](/docs/editors/vscode/) | A small local extension and `.vscode/launch.json` | VS Code 1.151.1 |
| [Zed](/docs/editors/zed/) | Borrows Zed's CodeLLDB adapter slot and points it at `ferros` | Zed 1.31.0 |
| [Neovim](/docs/editors/nvim-dap/) | An `nvim-dap` adapter and configuration | Neovim 0.12.7 with nvim-dap |

All three were tested on macOS arm64: Zed and Neovim on 2026-12-09, VS Code again on 2026-12-19 ([results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276)). Each guide notes anything that editor cannot do.

## Before you start

1. **Install a signed `ferros`** as [Installation](/docs/installation/) describes. Editors need its full path because they do not expand `~`; `command -v ferros` prints it. Do not point an editor at `target/debug/ferros`, which loses its signature every time you rebuild ([Signing and permissions](/docs/signing/)).

2. **Build your program with debug information.** Cargo's default `dev` profile already includes it. Adding `split-debuginfo = "packed"` under `[profile.dev]` in your `Cargo.toml` keeps the debug information in a `.dSYM` bundle next to the executable, which Ferros reads.

## What works

| Feature | Supported |
| --- | --- |
| Launch a program, with arguments, working directory, environment and stop-on-entry | Yes |
| Attach to a running process by PID | Yes |
| Line breakpoints and function breakpoints | Yes |
| Conditions (`count == 7`), hit counts (`5`, `>= 5`, `% 3`) and logpoints (`count={count}`) | Yes, on line breakpoints; conditions and hit counts on function breakpoints too |
| Stop when a Rust panic begins | Yes, with the **Rust panic** exception filter |
| Continue, step over, step in, step out, pause | Yes |
| Call stack, including inlined frames | Yes |
| Locals, statics and registers, with large values loaded page by page | Yes |
| Disassembly view, including the instructions before the pc | Yes (arm64) |
| Hover, watch and Debug Console evaluation | Yes, for paths such as `point.x` or `numbers[1]`; no function calls or arithmetic |
| Data breakpoints (watchpoints) | No. `setDataBreakpoints` is not implemented and the Debug Console does not run `watch`; the adapter would report a watchpoint stop with reason `data breakpoint`. Use the [REPL or terminal UI](/docs/breakpoints/#watchpoints) to watch memory. |
| Program output in the Debug Console | Yes. A launched program's stdin is `/dev/null`. |
| Restart request, changing a variable (`setVariable`), program input | No. |
| Starting a Cargo target | No. `program` is the path of a built program. |

Conditions and hit counts use the same syntax as the command line's `if` and `hits` clauses, described in [Breakpoints](/docs/breakpoints/#conditions-logpoints-and-panics). A condition Ferros cannot parse leaves the breakpoint unverified, with the error as its message.

The panic filter catches panics whether or not `catch_unwind` later recovers them. The stop's text is `panic: <message>`, and editors that request exception info show it. The setting persists across launches.

## Details for adapter authors

- **Transport.** `ferros dap` uses stdio by default. `ferros dap --port <PORT>` listens on `127.0.0.1:<PORT>` instead, which helps when debugging the adapter itself.
- **Exception filters.** The only filter is `rust-panic`. `filters: []` turns it off, and any other filter is rejected. A panic stop has `reason: "exception"`.
- **Indexing.** `linesStartAt1` and `columnsStartAt1` must both be `true`, which is the default in all three editors.
- **Unknown launch keys** are ignored.

`ferros dap` supports these requests:

| Request | Details |
| --- | --- |
| `initialize`, `configurationDone` | Session setup |
| `launch` | Takes `program`, `args`, `cwd`, `env`, `stopOnEntry` and `signals` ([what each signal does](/docs/processes/#signals)) |
| `attach` | Takes `pid` and `signals` |
| `setBreakpoints`, `setFunctionBreakpoints` | Line and function breakpoints |
| `setExceptionBreakpoints`, `exceptionInfo` | Panic stops |
| `continue`, `next`, `stepIn`, `stepOut`, `pause` | Running and stepping. `stepOut` finishes the frame the thread stopped in, not a caller selected in the editor |
| `threads`, `scopes` | The threads, and a frame's scopes |
| `stackTrace` | Supports `startFrame` and `levels` |
| `variables` | Supports `start` and `count` |
| `evaluate` | Supports the `hover`, `watch` and `repl` contexts; also runs the command `handle <signal> [stop \| pass]` |
| `disassemble` | A negative `instructionOffset` lists the instructions before the address; unreadable memory is padded with `invalid` rows |
| `disconnect` | Ends the session |
| `terminate` | Sends `SIGKILL` |
