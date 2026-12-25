---
title: Error codes
description: Every stable error code Ferros reports over --json, ferros rpc and the REPL, what it means, and what to do next.
---

Every failure Ferros reports has a stable `code`: a `snake_case` string that keeps its meaning for all of JSON contract v1. Scripts and coding agents should branch on `code`, not on `message`, whose wording can change.

## Where the code appears

- **`--json`**: an `error` line, `{"version":1,"kind":"error","id":...,"command":"...","error":{"code":"...","message":"...","detail":{...}}}`.
- **`ferros rpc`**: a JSON-RPC 2.0 error, `{"jsonrpc":"2.0","id":...,"error":{"code":-32009,"message":"...","data":{"version":1,"code":"permission_denied","detail":{...}}}}`. The numeric `error.code` is the JSON-RPC code in the table below; `error.data.code` is the string code.
- **The REPL**: `error: <message>` on stderr, followed by `hint: <next step>` when the code has one.
- **The [terminal UI](/docs/tui/)**: the same `error: <message>` and `hint: <next step>` lines, in the Console pane for a `:` command and on the launcher's message line for a failed start.
- **`ferros dap`**: a failed DAP response whose `message` is the error text. DAP responses carry no string `code` or `remedy`; read the message, or reproduce the step with `--json` or `ferros rpc` to get the code.

`detail` holds the facts that apply to the error, as named fields. It is `null` when none apply.

| What it says | Field |
|---|---|
| The process, breakpoint or thread concerned | `pid`, `breakpoint_id`, `thread_id` |
| The operating system's own error code | `os_code` |
| The file concerned | `path` |
| What to do next | `remedy` |
| Batch commands that did not run, and why | `skipped`, `reason` |

`remedy` is the next step from the table below, in plain words, for the codes that have one. Its wording may change between releases; the code does not.

In batch `--json` mode, the commands skipped after a terminal stop (`exited` or `killed`) are combined into one `not_attached` error. Its `detail.skipped` lists those commands, and its `detail.reason` names the stop reason.

## Codes

Rows marked "sent" carry that text in `detail.remedy` and in the REPL's `hint:` line. For the other rows, the next step is advice on this page only.

| Code | JSON-RPC | Meaning | Next step |
|---|---|---|---|
| `parse_error` | `-32700` | A line on stdin is not valid JSON. | Sent: Send one complete JSON object per line. |
| `invalid_request` | `-32600` | A required envelope or JSON-RPC field is missing or has the wrong type. | Check the request against the [command reference](/docs/cli/#machine-interfaces---json-ferros-rpc-ferros-dap); the message names the field. |
| `unknown_command` | `-32601` | No command or RPC method has that name. | Sent: Run `help` to list the commands. |
| `invalid_argument` | `-32602` | A command argument is wrong, or `print` named a variable the selected frame does not have. | Read the message; run `help <command>` for its arguments, or `locals` for the names in the frame. |
| `unsupported_version` | `-32602` | The request's `version` is not one this build speaks. | Sent: Send `"version": 1`; this build speaks contract v1. |
| `not_attached` | `-32001` | No program is being debugged. | Sent: No program is being debugged; it may have exited (look for an `exited` stop). Launch or attach again. |
| `not_stopped` | `-32002` | The command needs the program stopped, and it is running (or a step is still running). | Sent: The program is running. Send `interrupt`, or wait for a `stopped` event, then retry the command. |
| `already_attached` | `-32003` | A program is already being debugged in this session. | Sent: A program is already being debugged. Run `kill` or `detach` first. |
| `not_running` | `-32004` | The command needs the program running, and it is stopped. | Sent: The program is already stopped. Run `continue` to resume it. |
| `not_found` | `-32022` | The program, process or thread does not exist. | Sent: Check the program path (relative to the current directory) or the pid, and that `cargo build` ran. |
| `thread_not_found` | `-32006` | No thread has that id or index. | Sent: Run `threads` to list the live thread ids. |
| `no_thread_selected` | `-32007` | The command works on one thread and none is selected. | Sent: Select a thread with `thread <n>`; `threads` lists them. |
| `breakpoint_not_found` | `-32008` | No breakpoint has that id or address. | Sent: Run `breakpoints` to list the breakpoint ids. |
| `permission_denied` | `-32009` | macOS refused debugger access to the process. | Sent: The OS refused debugger access. Another user's process can be debugged only by that user. For your own, run `ferros report --target <program>` and follow its `fix:` lines; see https://ferros.jamallyons.com/docs/signing/. Do not use sudo. |
| `source_lookup` | `-32010` | The file, line or function could not be found, or the line has no code. | Sent: Use a line inside a function body, or break on the function name. |
| `no_debug_info` | `-32011` | The image has no usable debug information. | Sent: Rebuild with debug info: the dev profile (`cargo build`), or `debug = true` in the Cargo profile. |
| `image_mapping` | `-32012` | A loaded image could not be read. | Check that the file at `detail.path` still exists and was not rebuilt while it ran; relaunch. |
| `symbol_load` | `-32013` | Symbols for an image could not be loaded. | Check the file at `detail.path`; rebuild the program and relaunch. |
| `resource_exhausted` | `-32014` | Every hardware watchpoint or breakpoint slot is in use. | Sent: The hardware slots are in use. Remove a watchpoint with `unwatch <id>` (`watchpoints` lists them). |
| `backend_unsupported` | `-32015` | This platform or this program's architecture does not support the operation (for example an x86_64 program). | Sent: This build cannot do that for this program. If the program is not arm64 (check with `file <program>`), rebuild it for aarch64-apple-darwin (`cargo build --target aarch64-apple-darwin`); `ferros report --target <program>` shows its architecture. |
| `stop_pending` | `-32016` | A stop is waiting to be reported, so the program cannot resume yet. | Read the pending `stopped` event, then retry. |
| `cleanup_failed` | `-32017` | Detach or kill could not fully restore or end the program. | Check whether the program still runs (`ps -p <pid>`) and end it yourself if needed. |
| `os_error` | `-32018` | Any other operating-system failure; `detail.os_code` holds the raw code. | Retry once; if it repeats, [report it](https://github.com/JamalLyons/ferros/issues) with `ferros report`. |
| `io_error` | `-32019` | Reading or writing a file or a stream failed. | Check the path in the message, and that stdout and stdin are still open. |
| `invalid_state` | `-32020` | The debugger is in the wrong state for the operation. | Run `status`, then retry; if it repeats, [report it](https://github.com/JamalLyons/ferros/issues). |
| `stale_handle` | `-32021` | A frame or value handle came from an earlier stop. | Sent: The handle is from an earlier stop. Run `locals` or `backtrace` again. |
| `internal_error` | `-32603` | A bug in Ferros. | [Report it](https://github.com/JamalLyons/ferros/issues) with `ferros report` and the log from `ferros find-logs`. |

### Reserved

Nothing reports this code; it keeps its JSON-RPC number so a future release can use it.

| Code | JSON-RPC | Meaning | Next step |
|---|---|---|---|
| `process_not_found` | `-32005` | Reserved. A missing process is `not_found`. | None. |

## See also

- [Signing and permissions](/docs/signing/) for `permission_denied`.
- [Coding agents](/docs/agents/) for driving Ferros from an agent.
- [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md) for every message and payload of contract v1, and which internal error maps to each code.
