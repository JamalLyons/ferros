---
title: Command reference
description: Every ferros subcommand, flag, machine interface (--json, rpc, dap), and session command with aliases.
---

This page is the canonical reference for the `ferros` binary. The subcommand, option, and session command tables below are generated directly from [`crates/ferros/src/main.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/main.rs) and [`crates/ferros/src/repl/commands/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/repl/commands) (`just gen-docs`). Inside a session, `help` lists the commands and `help <command>` prints one command's usage.

## Subcommands

```text
ferros [--log-level <FILTER>] [--log-format <FORMAT>] [--log-file <PATH>] <COMMAND>
```

<!-- BEGIN GENERATED: cli-subcommands -->
| Subcommand | What it does |
| --- | --- |
| `ferros launch [options] <PROGRAM> [-- <ARGS>...]` | Launch a program, stopped at its entry, and debug it |
| `ferros attach [options] <PID>` | Attach to a running process by PID and debug it |
| `ferros dap [options]` | Serve the Debug Adapter Protocol for an editor or IDE |
| `ferros rpc launch [options] <PROGRAM> [-- <ARGS>...]` | Launch a program, stopped at its entry; its stdout and stderr become `event/output` notifications |
| `ferros rpc attach <PID>` | Attach to a running process by PID |
| `ferros find-logs` | Print the directory that holds the Ferros log files |
<!-- END GENERATED: cli-subcommands -->

`ferros --version` prints the version and `ferros --help` prints usage.

### Global options

<!-- BEGIN GENERATED: cli-global-options -->
| Flag | Meaning |
| --- | --- |
| `--log-level <FILTER>` | Set the log level (error, warn, info, debug, trace) or `RUST_LOG`-style directives (`info,ferros_core=trace`); overrides `RUST_LOG`. Logs go to a file under ~/.ferros (see `ferros find-logs`), never to the terminal |
| `--log-file <PATH>` | Write the log to this file instead of ~/.ferros; overrides `FERROS_LOG_FILE` |
| `--log-format <FORMAT>` | Set the log format of the log file (pretty, json); overrides `FERROS_LOG_FORMAT` |
<!-- END GENERATED: cli-global-options -->

Logs go to `~/.ferros/YYYY-MM-DD-ferros-<pid>.log` by default (or the temporary directory when `HOME` is unset), never to the terminal.

### Subcommand options

<!-- BEGIN GENERATED: cli-subcommand-options -->
| Flag | Subcommands | Meaning |
| --- | --- | --- |
| `--batch <FILE>` | `launch`, `attach` | Run the commands in FILE (one per line; `#` starts a comment), then end the session |
| `--command <CMD>`, `-c <CMD>` | `launch`, `attach` | Run CMD (repeatable; runs after --batch), then end the session |
| `--json` | `launch`, `attach` | Emit contract v1 JSON lines on stdout instead of plain text. Without --batch or --command, read one JSON request per line on stdin, served while the program runs. On launch it also turns on output capture |
| `--stdin <FILE>` | `launch`, `rpc launch` | Feed FILE to the program's stdin. Terminal reads otherwise stop the background program with SIGTTIN; piped commands and `--json` mode give it /dev/null unless `--stdin FILE` is passed; plain batch stdin is inherited |
| `--terminal` | `launch` | Give the program the terminal while it runs, so it can read typed input and change terminal settings. Ctrl-C and Ctrl-Z then stop the program with SIGINT and SIGTSTP. Ferros takes the terminal back at each stop |
| `--capture-output` | `launch` | Capture the program's stdout and stderr instead of sharing ferros's: ferros reads both and prints them on its own stderr, in order with its output, so its stdout carries only ferros's lines. Not with --terminal: a program that owns the terminal writes to it directly |
| `--cwd <DIR>` | `launch`, `rpc launch` | Run the program with DIR as its working directory |
| `--env <KEY=VALUE>` | `launch`, `rpc launch` | Set or override an environment variable (KEY=VALUE, repeatable) |
| `--port <PORT>` | `dap` | Serve one client over TCP on 127.0.0.1:PORT instead of stdio (for debugging the adapter; 0 picks a free port, printed on stderr) |
<!-- END GENERATED: cli-subcommand-options -->

[Processes and sessions](/docs/processes/) explains input modes, stdin, Ctrl-C/Ctrl-Z, and terminal handling in detail.

### Environment variables

| Variable | Effect |
| --- | --- |
| `FERROS_HISTORY` | Interactive history file. Default `~/.ferros_history`. |
| `RUST_LOG` | Log level/filter, when `--log-level` is not given. |
| `FERROS_LOG_FORMAT` | Log format (`pretty` or `json`), when `--log-format` is not given. |
| `FERROS_LOG_FILE` | Log file path, when `--log-file` is not given. |
| `FERROS_RECORD_TRACE` | When set to a file path, records the backend trace as JSONL (`RecordingBackend`) for offline replay. |

## Machine interfaces (`--json`, `ferros rpc`, `ferros dap`)

All machine modes share the `Controller` in `ferros-controller` and capture launched program stdout/stderr as structured events so protocol output on stdout is never corrupted. See [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md) for the full schema and error codes.

### Batch `--json`

```sh
ferros launch --json -c 'break main' -c continue -c locals -c quit ./target/debug/my_app
ferros attach --json --batch script.ferros <pid>
```

Emits an initial `"launched"` (or `"attached"`) event, interleaved `"output"` (and logpoint `"log"`) events, and one `"response"` or `"error"` JSON line per command. Resuming commands (`run`, `continue`, `next`, `step`, `finish`, `stepi`) and `kill` wait for the stop and return `"type": "stop"`. Exits `0` if every command succeeded, `1` otherwise.

### Interactive JSON-lines (`--json` without `--batch`/`--command`)

```sh
ferros launch --json ./target/debug/my_app
ferros attach --json <pid>
```

Reads one JSON request line per `\n` on stdin and writes one envelope line (`"kind": "response" | "event" | "error"`) per `\n` on stdout:

```json
{"version":1,"id":1,"command":"break","args":"src/main.rs:10"}
{"version":1,"id":2,"command":"continue"}
```

```json
{"version":1,"kind":"response","id":1,"command":"break","type":"breakpoint","data":{...}}
{"version":1,"kind":"event","event":"stopped","data":{...}}
```

### JSON-RPC 2.0 (`ferros rpc`)

```sh
ferros rpc launch ./target/debug/my_app -- --flag value
ferros rpc launch --stdin input.txt ./target/debug/my_app
ferros rpc attach <pid>
```

- **Request:** `{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"src/main.rs:10"}}`, or with structured arguments `{"jsonrpc":"2.0","id":1,"method":"break","params":{"file":"src/main.rs","line":10}}` (also `memory` `{"address","length"}`, `backtrace` `{"limit"}`, `delete`/`enable`/`disable` `{"id"}`, `print` `{"path"}`, `expand_value` `{"handle","start","count"}`; see the interface layer doc for every field).
- **Response:** `{"jsonrpc":"2.0","id":1,"result":{"version":1,"type":"breakpoint","data":{...}}}`
- **Notification (no `id`):** `{"jsonrpc":"2.0","method":"interrupt"}` — executes with no reply; any stop it causes arrives as an `event/stopped` notification.
- **Event notification:** `{"jsonrpc":"2.0","method":"event/stopped","params":{"version":1,"reason":"breakpoint",...}}` (and `event/launched`, `event/attached`, `event/continued`, `event/exited`, `event/output`, `event/output_dropped`, and `event/log` for a logpoint hit).
- **Error response:** `{"jsonrpc":"2.0","id":9,"error":{"code":-32008,"message":"No breakpoint with id 99","data":{"version":1,"code":"breakpoint_not_found","detail":{"breakpoint_id":99}}}}`

In both interactive JSON-lines and `ferros rpc`, resuming commands (`continue`, `run` from entry, `next`, `step`, `finish`, `stepi`) return a `status` payload (`"state": "running"`) immediately, and the eventual stop arrives asynchronously as a `stopped` or `exited` event. While running, `status` and breakpoint edits (`break`, `delete`, `enable`, `disable`) are served live; `interrupt` with an `id` waits for and answers with the `stop` it caused. A malformed line returns a `parse_error` (`-32700`) and the session continues.

### Debug Adapter Protocol (`ferros dap`)

`ferros dap` reads `Content-Length` framed DAP messages on stdin and writes them on stdout (or listens on `127.0.0.1:<PORT>` with `--port <PORT>`). The program comes from the client's `launch` (`program`, `args`, `cwd`, `env`, `stopOnEntry`) or `attach` (`pid`) request. See [Editor integrations](/docs/editors/) for supported DAP requests and VS Code, Zed, and Neovim configurations.

## Session commands

Every command registered in [`crates/ferros/src/repl/commands/mod.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/repl/commands/mod.rs), in the order `help` prints them. For deeper guides, see [Breakpoints](/docs/breakpoints/), [Stepping](/docs/stepping/), and [Inspecting values](/docs/values/).

<!-- BEGIN GENERATED: repl-commands -->
| Command | Aliases | What it does |
| --- | --- | --- |
| `run` | `r` | start the program from its entry stop; after it exited, relaunch it stopped at entry |
| `continue` | `c` | resume the program and wait for it to stop (Ctrl-C interrupts it) |
| `interrupt` |  | stop the program (Ctrl-C does this while it runs) |
| `kill` |  | terminate the program ('run' launches it again) |
| `status` |  | show whether the program is stopped or exited, and why |
| `detach` |  | release the process (launched or attached) and end the session ('--suspended' leaves it stopped) |
| `quit` | `q`, `exit` | end the session: kill a launched program, detach from an attached one |
| `next` | `n` | advance one source line, over calls |
| `step` | `s` | advance one source line, into calls |
| `finish` | `fin` | run to the caller of the current frame |
| `stepi` | `si` | execute one instruction of the selected thread |
| `break` | `b` | add a breakpoint: break &lt;file:line \| function \| *address&gt; [hits &lt;op&gt; &lt;n&gt;] [if &lt;cond&gt;] [log &lt;msg&gt;] |
| `condition` | `cond` | set or clear a breakpoint's conditions: condition &lt;id&gt; &lt;hit &lt;op&gt; &lt;n&gt; \| if &lt;cond&gt; \| log &lt;msg&gt; \| clear&gt; |
| `delete` | `d` | remove a breakpoint: delete &lt;id&gt; |
| `enable` |  | re-arm a disabled breakpoint: enable &lt;id&gt; |
| `disable` |  | keep a breakpoint without stopping at it: disable &lt;id&gt; |
| `breakpoints` | `info-breakpoints` | list the breakpoints with their locations and hit counts |
| `catch` |  | stop on Rust panics: catch [panic [on\|off]] |
| `registers` | `regs` | show the selected thread's registers |
| `memory` | `x` | hexdump memory: memory &lt;address&gt; [len] |
| `threads` |  | list the threads; '*' marks the selected one |
| `thread` |  | select a thread: thread &lt;index \| --id &lt;tid&gt;&gt; (as listed by 'threads') |
| `backtrace` | `bt` | show the selected thread's stack: backtrace [n] |
| `frame` | `f` | show or select a stack frame: frame [n] |
| `up` |  | select an older frame: up [n] |
| `down` |  | select a newer frame: down [n] |
| `images` |  | list the loaded executable and libraries with their load addresses |
| `help` | `h`, `?` | list the commands, or show one: help &lt;command&gt; |
| `locals` |  | show the selected frame's arguments and locals |
| `print` | `p` | show a local or static, or a field, element or pointee inside one |
| `expand_value` |  | expand a value's children by handle |
| `globals` |  | list the main executable's statics and their values |
<!-- END GENERATED: repl-commands -->

## Not available

These are common in other debuggers and do not exist in Ferros yet: `expr`, `watch`, hardware breakpoints, a startup file such as `.ferrosrc`, user-defined command aliases, and `ferros run` or `ferros test` Cargo wrappers.
