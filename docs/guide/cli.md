---
title: Command reference
description: Every ferros subcommand, flag, machine interface (--json, rpc, dap), and session command with aliases.
---

This page is the canonical reference for the `ferros` binary, taken from its argument parser ([`crates/ferros/src/main.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/main.rs)) and command registry ([`crates/ferros/src/repl/commands/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/repl/commands)). Inside a session, `help` lists the commands and `help <command>` prints one command's usage.

## Subcommands

```text
ferros [--log-level <FILTER>] [--log-format <FORMAT>] [--log-file <PATH>] <COMMAND>
```

| Subcommand | What it does |
| --- | --- |
| `ferros launch [options] <program> [-- args...]` | Launch a program, stopped at its entry, and debug it. Program arguments go after `--`. |
| `ferros attach [options] <pid>` | Attach to a running process by pid and debug it. |
| `ferros rpc launch [--stdin <FILE>] <program> [-- args...]` | Launch a program and serve the session commands as JSON-RPC 2.0 on stdio. |
| `ferros rpc attach <pid>` | Attach to a running process and serve the session commands as JSON-RPC 2.0 on stdio. |
| `ferros dap [--port <PORT>]` | Serve the Debug Adapter Protocol on stdio, or listen for one TCP client on `127.0.0.1:<PORT>` for adapter debugging. |
| `ferros find-logs` | Print the directory that holds the log files. |

`ferros --version` prints the version and `ferros --help` prints usage.

### Global options

| Flag | Meaning |
| --- | --- |
| `--log-level <FILTER>` | Log level (`error`, `warn`, `info`, `debug`, `trace`) or `RUST_LOG`-style directives (for example `info,ferros_core::session=trace`). Overrides `RUST_LOG`. |
| `--log-format <FORMAT>` | `pretty` or `json`. Overrides `FERROS_LOG_FORMAT`. |
| `--log-file <PATH>` | Write logs to `PATH` instead of the default file, leaving `~/.ferros` untouched. Overrides `FERROS_LOG_FILE`. |

Logs go to `~/.ferros/YYYY-MM-DD-ferros-<pid>.log` by default (or the temporary directory when `HOME` is unset), never to the terminal.

### `launch` and `attach` options

| Flag | Subcommands | Meaning |
| --- | --- | --- |
| `--batch <FILE>` | `launch`, `attach` | Run the commands in FILE, one per line (`#` starts a comment), then end the session. |
| `--command <CMD>`, `-c <CMD>` | `launch`, `attach` | Run CMD, then end the session. Repeatable. Runs after `--batch`. |
| `--json` | `launch`, `attach` | Emit contract v1 JSON lines on stdout instead of plain text. Without `--batch` or `--command`, read one JSON request per line on stdin, served while the program runs. On `launch`, captures output as events and sets stdin to `/dev/null` unless `--stdin` is passed. |
| `--stdin <FILE>` | `launch`, `rpc launch` | Feed FILE to the program's stdin. The file must exist; `run` reopens it from the start on each relaunch. |
| `--terminal` | `launch` | Give the program the terminal while it runs. Ferros takes it back at each stop. |
| `--capture-output` | `launch` | Capture the program's stdout and stderr and print them on Ferros's stderr. Cannot be combined with `--terminal`. |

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

Emits an initial `"launched"` (or `"attached"`) event, interleaved `"output"` events, and one `"response"` or `"error"` JSON line per command. Resuming commands (`run`, `continue`, `next`, `step`, `finish`, `stepi`) wait for the stop and return `"type": "stop"`. Exits `0` if every command succeeded, `1` otherwise.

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

- **Request:** `{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"src/main.rs:10"}}`
- **Response:** `{"jsonrpc":"2.0","id":1,"result":{"version":1,"type":"breakpoint","data":{...}}}`
- **Notification (no `id`):** `{"jsonrpc":"2.0","method":"interrupt"}` — executes with no reply; any stop it causes arrives as an `event/stopped` notification.
- **Event notification:** `{"jsonrpc":"2.0","method":"event/stopped","params":{"version":1,"reason":"breakpoint",...}}` (and `event/launched`, `event/attached`, `event/continued`, `event/exited`, `event/output`, `event/output_dropped`).
- **Error response:** `{"jsonrpc":"2.0","id":9,"error":{"code":-32008,"message":"No breakpoint with id 99","data":{"version":1,"code":"breakpoint_not_found","detail":{"breakpoint_id":99}}}}`

In both interactive JSON-lines and `ferros rpc`, resuming commands (`continue`, `run` from entry, `next`, `step`, `finish`, `stepi`) return a `status` payload (`"state": "running"`) immediately, and the eventual stop arrives asynchronously as a `stopped` or `exited` event. While running, `status` and breakpoint edits (`break`, `delete`, `enable`, `disable`) are served live; `interrupt` with an `id` waits for and answers with the `stop` it caused. A malformed line returns a `parse_error` (`-32700`) and the session continues.

### Debug Adapter Protocol (`ferros dap`)

`ferros dap` reads `Content-Length` framed DAP messages on stdin and writes them on stdout (or listens on `127.0.0.1:<PORT>` with `--port <PORT>`). The program comes from the client's `launch` (`program`, `args`, `cwd`, `env`, `stopOnEntry`) or `attach` (`pid`) request. See [Editor integrations](/docs/editors/) for supported DAP requests and VS Code, Zed, and Neovim configurations.

## Session commands

### Process control

| Command | Aliases | What it does |
| --- | --- | --- |
| `run` | `r` | Resume a just-launched program from its entry stop. After it exited or was killed, relaunch it stopped at entry with every `file:line` and function breakpoint resolved again (address breakpoints are deleted). An attached process cannot be restarted. |
| `continue` | `c` | Resume every thread and wait for the next stop. A held signal is passed on, except `SIGINT` and `SIGTSTP`. |
| `interrupt` | | Ask the program to stop. Does nothing at the prompt; Ctrl-C interrupts a running program. |
| `kill` | | Terminate the program with `SIGKILL`. |
| `status` | | Show whether the program is stopped (`status: stopped (pid <pid>, thread <tid>)`), exited, or has no process. |
| `detach [--suspended]` | | Restore breakpoint bytes, release an attached process, and end the session. Keeps running by default, or with `--suspended` stays job-control stopped until `SIGCONT`. Cannot detach a launched program. |
| `quit` | `q`, `exit` | End the session: kill a launched program, detach from an attached one. |

### Stepping

| Command | Aliases | What it does |
| --- | --- | --- |
| `next` | `n` | Advance one source line, over calls. |
| `step` | `s` | Advance one source line, into calls with line information. |
| `finish` | | Run to the caller of the current frame, including under recursion. |
| `stepi` | `si` | Execute one instruction of the selected thread. |

See [Stepping](/docs/stepping/).

### Breakpoints

| Command | Aliases | What it does |
| --- | --- | --- |
| `break <file:line \| function \| *address>` | `b` | Add a software breakpoint at a source line, function name, or runtime address (`0x` hex or decimal). |
| `delete <id>` | `d` | Remove a breakpoint and restore the original instructions. |
| `enable <id>` | | Re-arm all sites of a disabled breakpoint. |
| `disable <id>` | | Keep a breakpoint without stopping at it. |
| `condition <id> <hit <op> <n> \| if <cond> \| log <msg> \| clear>` | `cond` | Set or clear a breakpoint's hit-count condition, value condition, or logpoint message (`help condition`). |
| `breakpoints` | `info-breakpoints` | List breakpoints with their locations and hit counts. |
| `catch [panic [on\|off]]` | | Show, or turn on or off, stopping when a Rust panic begins (caught or not); persists across relaunches. |

See [Breakpoints](/docs/breakpoints/).

### Stack and threads

| Command | Aliases | What it does |
| --- | --- | --- |
| `backtrace [n]` | `bt` | Show the selected thread's stack, at most `n` frames (default 256), innermost first. |
| `frame [n]` | | Print the selected frame, or select frame `n` (0 is innermost; inlined frames count). |
| `up [n]` | | Select the frame `n` callers out (default 1) and print it. |
| `down [n]` | | Select the frame `n` calls in (default 1) and print it. |
| `threads` | | List the threads; `*` marks the selected one. |
| `thread [index]` | | Select a thread by its index in `threads`, or print the selected thread. |

### Values and memory

| Command | Aliases | What it does |
| --- | --- | --- |
| `locals` | | Show the selected frame's arguments and locals as `<name>: <type> = <value>`. |
| `print <path>` | | Show a local or static, or a field, element, map value, or pointee inside one (`help print`). |
| `globals [filter]` | | List the main executable's statics whose qualified name contains `filter`, with their runtime addresses. |
| `registers` | `regs` | Show `pc`, `sp`, `fp`, `lr`, `cpsr`, and `x0`..`x28` of the selected thread. |
| `memory <address> [len]` | `x` | Hexdump `len` bytes (default 64), 16 per row with ASCII text. |
| `images` | | List the loaded executable and libraries with their load addresses (including the ASLR slide). |

See [Inspecting values](/docs/values/).

### Help

| Command | Aliases | What it does |
| --- | --- | --- |
| `help [command]` | `h`, `?` | List the commands, or show one command's usage. |

## Not available

These are common in other debuggers and do not exist in Ferros yet: `expr`, `watch`, hardware breakpoints, a startup file such as `.ferrosrc`, user-defined command aliases, and `ferros run` or `ferros test` Cargo wrappers.
