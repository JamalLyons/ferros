# ferros

The command-line interface for the Ferros debugger.

## Overview

`ferros` is the user-facing CLI binary for the Ferros debugging platform. It parses commands, initializes structured logging via `ferros-utils`, instantiates the platform backend (on macOS, `ferros-macos`), and controls target execution through `ferros-core::Session`.

## Building

Ferros is not published to crates.io yet. Build from source:

```bash
cargo build -p ferros
```

On macOS, running or debugging external processes requires the binary to be ad-hoc signed with the debugger entitlement (`crates/ferros-macos/ferros.entitlements`). `just install` builds a release binary, signs it, and installs it to `~/.cargo/bin/ferros` (`just install /other/path` or `FERROS_INSTALL_PATH` overrides that). A rebuild drops the entitlement from `target/debug/ferros`; sign that file again to run it directly:

```bash
just sign-debugger target/debug/ferros
# or: codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - target/debug/ferros
```

## Usage

```bash
# Launch a program, stopped at its entry, and open a session on it.
# Program arguments go after `--`.
ferros launch <program> [-- args...]

# Attach to a running process by PID.
ferros attach <pid>

# Run commands non-interactively (batch mode), then end the session.
ferros launch --command continue <program>
ferros launch --batch script.ferros --command registers <program> -- arg1 arg2

# Feed a file to the program's stdin.
ferros launch --stdin input.txt <program>

# Give the program the terminal while it runs, to type its input.
ferros launch --terminal <program>

# Contract v1 JSON lines: one request per stdin line, served while the program runs.
ferros launch --json <program>
# The same commands as JSON-RPC 2.0 (method = command, params = {"args": "..."}).
ferros rpc launch <program> -- arg1
ferros rpc attach <pid>

# Serve the Debug Adapter Protocol for an editor (stdio; --port PORT serves one TCP
# client on 127.0.0.1 instead, for debugging the adapter).
ferros dap

# Print the directory that holds the log files.
ferros find-logs
```

`ferros launch --json` (without `--batch` or `--command`) and `ferros rpc` read one JSON request per
line on stdin and write one response, error or event per line on stdout; the code is in
[`src/rpc/`](src/rpc/). A request names a REPL command (`{"id":1,"command":"break","args":"main.rs:10"}`, or
`{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"main.rs:10"}}`). Commands that let the
program run (`continue`, `next`, `step`, `finish`, `stepi`, `run` from entry) answer with a `running`
status at once; the stop arrives later as a `stopped` or `exited` event (`event/stopped` in JSON-RPC).
`interrupt` while the program runs is answered with the stop it caused. Breakpoint edits and `status`
work while it runs. A malformed line gets a `parse_error` (`-32700`) and the session goes on.

`ferros dap` reads `Content-Length` framed DAP messages on stdin and writes them on stdout (or listens
on `127.0.0.1:PORT` with `--port <PORT>`). The program comes from the client's `launch`
(`program`, `args`, `cwd`, `env`, `stopOnEntry`) or `attach` (`pid`) request. A launched program's
stdout and stderr reach the client as `output` events and its stdin is `/dev/null`. The server
supports:

- **Lifecycle & threads:** `initialize`, `launch`, `attach`, `configurationDone`, `threads`,
  `disconnect`, `terminate` (`SIGKILL`). `linesStartAt1` and `columnsStartAt1` must both be `true`.
- **Breakpoints & execution control:** `setBreakpoints`, `setFunctionBreakpoints`,
  `setExceptionBreakpoints` (`filters: []` only), `continue`, `next`, `stepIn`, `stepOut`, `pause`.
  Function breakpoints are supported (`supportsFunctionBreakpoints: true`); conditional
  breakpoints, hit counts, and logpoints are not (`false`).
- **Inspection:** `stackTrace`, `scopes` (`Locals`, `Statics`, `Registers`), paged `variables`,
  and `evaluate` (including `"hover"` with `supportsEvaluateForHovers: true`, `"watch"`, and
  `"repl"` contexts using `values::path`).

Any other request gets `success: false` and a message. The code is in [`src/dap/`](src/dap/). See
[`docs/editors/README.md`](../../docs/editors/README.md) for VS Code, Zed, and `nvim-dap`
configurations (requiring the signed `ferros` binary).

`launch` and `attach` take the same options:

- **`--batch <FILE>`**: run the commands in the file, one per line.
- **`--command <CMD>`** (`-c`, repeatable): run this command, after the `--batch` file.

`launch` also takes **`--stdin <FILE>`**: the program reads FILE as its stdin (see
[The program's stdin](#the-programs-stdin)). The file must exist; `run` reopens it from the start
for each relaunch.

`launch` also takes **`--terminal`**: the program gets the terminal while it runs (see
[Terminal mode](#terminal-mode)). ferros must be the foreground job of a terminal on stdin.

The global options `--log-level <FILTER>`, `--log-format <pretty|json>`, and `--log-file <PATH>`
configure the log file (`~/.ferros/YYYY-MM-DD-ferros-<pid>.log` by default). `--log-level` takes a
level or `RUST_LOG`-style directives (`info,ferros_core::session=trace`). `--log-file`, else
`FERROS_LOG_FILE`, replaces the default file and leaves `~/.ferros` untouched. Logs never go to the terminal, so the session output is plain
text without colour or timestamps.

## Agent Usage (`--json` and `ferros rpc`)

Both machine modes share the contract v1 types in `ferros-protocol` (`"version": 1`) and capture
launched program stdout/stderr as structured `output` events so protocol output on stdout is never
corrupted. See [`docs/design/interface-layer.md`](../../docs/design/interface-layer.md) for the full
schema and error codes.

### 1. Batch `--json` (`--batch` / `--command`)

```bash
ferros launch --json -c 'break main' -c continue -c locals -c quit ./target/debug/my_app
ferros attach --json --batch script.ferros <pid>
```

Emits an initial `"launched"` (or `"attached"`) event, interleaved `"output"` events, and one
`"response"` or `"error"` JSON line per command. Resuming commands (`run`, `continue`, `next`,
`step`, `finish`, `stepi`) wait for the stop and return `"type": "stop"`. Exits `0` if every command
succeeded, `1` otherwise.

### 2. Interactive JSON-Lines (`--json` without `--batch`/`--command`)

```bash
ferros launch --json ./target/debug/my_app
ferros attach --json <pid>
```

Reads one JSON request line per `\n` on stdin and writes one envelope line (`"kind": "response" | "event" | "error"`) per `\n` on stdout:

```json
{"version":1,"id":1,"command":"break","args":"src/main.rs:10"}
{"version":1,"id":2,"command":"continue"}
```

Output lines carry `"kind"`:

```json
{"version":1,"kind":"response","id":1,"command":"break","type":"breakpoint","data":{...}}
{"version":1,"kind":"event","event":"stopped","data":{...}}
```

### 3. JSON-RPC 2.0 (`ferros rpc`)

```bash
ferros rpc launch ./target/debug/my_app -- --flag value
ferros rpc launch --stdin input.txt ./target/debug/my_app
ferros rpc attach <pid>
```

- **Request:** `{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"src/main.rs:10"}}`
- **Response:** `{"jsonrpc":"2.0","id":1,"result":{"version":1,"type":"breakpoint","data":{...}}}`
- **Notification (no `id`):** `{"jsonrpc":"2.0","method":"interrupt"}` — executes with no reply (and no error reply); any stop it causes arrives as an `event/stopped` notification.
- **Event notification:** `{"jsonrpc":"2.0","method":"event/stopped","params":{"version":1,"reason":"breakpoint",...}}` (and `event/launched`, `event/attached`, `event/continued`, `event/exited`, `event/output`, `event/output_dropped`).
- **Error response:** `{"jsonrpc":"2.0","id":9,"error":{"code":-32008,"message":"No breakpoint with id 99","data":{"version":1,"code":"breakpoint_not_found","detail":{"breakpoint_id":99}}}}`

### Stop-as-Event Behavior in Interactive Modes

In both interactive JSON-lines and `ferros rpc`, resuming commands (`continue`, `run` from entry,
`next`, `step`, `finish`, `stepi`) return a `status` payload (`"state": "running"`) immediately.
The eventual stop arrives asynchronously as a `"stopped"` or `"exited"` event (`event/stopped` /
`event/exited` in `ferros rpc`). While running under `continue`, `status` and breakpoint edits
(`break`, `delete`, `enable`, `disable`) are served live; `interrupt` with an `id` waits for and
answers with the `stop` it caused.

## Input modes

- **Interactive**: stdin is a terminal and neither `--batch` nor `--command` is given. Line
  editing and history come from rustyline. The history file is `$FERROS_HISTORY` when that
  variable is set and not empty, otherwise `~/.ferros_history`.
- **Piped**: stdin is not a terminal. `ferros` prints the prompt `(ferros) ` before reading each
  line and echoes the line, so a driving program can wait for the prompt before sending the next
  command.
- **Batch**: the `--batch` lines, then each `--command`, are run in order; stdin is not read. Each
  command is printed as `(ferros) <command>` before its output.

In every mode, empty lines and lines starting with `#` are skipped. A failing command prints
`error: <message>` on stderr and the next command still runs. `ferros` exits with status 1 if any
command failed, 0 otherwise.

At `quit` or the end of input, a launched program is killed (`killed process <pid>`) and an attached
one is detached (`detached from process <pid>`) and keeps running.

The debuggee's stdout and stderr are those of `ferros`: its output appears in the terminal (or the
same pipe) between the lines `ferros` prints.

### The program's stdin

A launched program's stdin depends on where `ferros` reads its commands:

| Mode | Program's stdin |
|---|---|
| Interactive (terminal) | The terminal, in a background process group (see [Ctrl-C](#ctrl-c)); with `--terminal`, in the foreground while it runs |
| Piped | `/dev/null`: the commands on the pipe are for `ferros` only, so the program reads end of file |
| Batch (`--batch`, `--command`) | `ferros`'s stdin, which `ferros` does not read in this mode |
| Any mode with `--stdin <FILE>` | FILE |

To give a program input in piped mode, use `--stdin`; in interactive mode, use `--stdin` or
`--terminal`. An attached process keeps whatever stdin it already has.

## Commands

| Command | Aliases | What it does |
|---|---|---|
| `run` | `r` | Resume from the entry stop and wait for the next stop; after the program exited, relaunch it stopped at entry with every `file:line` and function breakpoint resolved again (address breakpoints are deleted, since addresses change between runs). An attached process cannot be restarted |
| `continue` | `c` | Resume and wait for the next stop. A signal the program stopped for is passed on, except `SIGINT` and `SIGTSTP` |
| `interrupt` | | Stop the program (Ctrl-C does this while it runs) |
| `kill` | | Terminate the program with `SIGKILL` |
| `status` | | `status: stopped (pid <pid>, thread <tid>)` and the last stop, `status: exited` and how, or `status: no process` |
| `detach [--suspended]` | | Restore breakpoint bytes, release an attached process and end the session; it keeps running, or with `--suspended` stays job-control stopped until `SIGCONT`. A launched program cannot be detached |
| `quit` | `q`, `exit` | End the session: kill a launched program, detach from an attached one |
| `next` | `n` | Advance one source line, stepping over calls; other threads run while a call runs to its return |
| `step` | `s` | Enter a call with line information after its prologue; skip calls without it |
| `finish` | | Run to the caller of the current frame, including under recursion |
| `stepi` | `si` | Execute one instruction of the selected thread |
| `break <file:line \| function \| *address>` | `b` | Add a software breakpoint at a source line, function name, or runtime address (`0x` hex or decimal) |
| `delete <id>` | `d` | Remove a breakpoint |
| `enable <id>` / `disable <id>` | | Re-arm or disarm all sites of a breakpoint |
| `condition <id> <hit <op> <n> \| if <cond> \| log <msg> \| clear>` | `cond` | Set or clear a breakpoint's hit-count condition, value condition, or logpoint message (`help condition`) |
| `breakpoints` | `info-breakpoints` | List breakpoints with hit counts |
| `catch [panic [on\|off]]` | | Show, or turn on or off, stopping when a Rust panic begins (caught or not); persists across relaunches |
| `registers` | `regs` | `pc`, `sp`, `fp`, `lr`, `cpsr` and `x0`..`x28` of the selected thread |
| `memory <address> [len]` | `x` | Hexdump `len` bytes (default 64), 16 per row |
| `threads` | | List the threads; `*` marks the selected one |
| `thread <index>` | | Select a thread by its index in `threads` |
| `backtrace [n]` | `bt` | Print up to `n` (default 256) frames of the selected thread, innermost first |
| `images` | | Load address and path of each loaded image (the address includes the ASLR slide) |
| `frame [n]` | | Print the selected frame, or select frame `n` (0 is innermost; inline frames count, as in `backtrace`). A stop selects the frame of the function its banner names (frame 0, or the frame behind callees inlined at the pc); `continue`, a step, and `thread` select frame 0 again |
| `up [n]` / `down [n]` | | Select the frame `n` (default 1) callers out / calls in, and print it |
| `locals` | | Arguments and locals of the selected frame, as `<name>: <type> = <value>` |
| `print <path>` | | One local or static, or a field (`.x`, `.0`), element (`[n]`), map value (`["key"]`) or pointee (`*`) inside it; `help print` gives the syntax |
| `globals [filter]` | | Statics of the main executable whose qualified name contains `filter`, as `<name>: <type> = <value> @ <runtime address>`; `print <name>` shows one |
| `help [command]` | `h`, `?` | List the commands, or show one command's usage |

Stops print as one stable first line each. A breakpoint or step stop with source information
adds the function and `file:line`, then the source line, on the lines after it:

```text
stopped: breakpoint 1 at 0x100000f2c (thread 8963)
stopped: step at 0x100000f30 (thread 8963)
stopped: signal 11 (thread 8963)
stopped: interrupted
process exited with status 0
process killed by signal 9
```

### Ctrl-C

Ctrl-C never ends `ferros`. While the program runs (`continue`, `run`, `stepi`) it interrupts the
program and returns to the prompt; at an interactive prompt it discards the line. Launched programs
have a separate background process group. Ferros keeps the terminal foreground, so terminal Ctrl-C
reaches only ferros. Its handler calls `Session::interrupt`, reported as `stopped: interrupted`.
A real `SIGINT` sent directly to the program (for example, `kill -INT <pid>`) remains
`stopped: signal 2`. `continue` suppresses that held `SIGINT` rather than delivering it.

The trade-off is terminal input: a background program reading inherited terminal stdin stops with
`SIGTTIN`, reported as `stopped: signal 21`; one that changes terminal settings (`tcsetattr`, as
password prompts and full-screen programs do) stops with `SIGTTOU`, `stopped: signal 22`. `continue`
passes the signal back, so the program stops again at the same point; ferros prints a hint. Use
`ferros launch --stdin FILE <program>` to supply input, or [`--terminal`](#terminal-mode) to type
it. Batch-mode stdin from a pipe or file still works; batch-mode terminal reads have the same
background-group restriction. Attaching leaves the target's process group unchanged.

### Ctrl-Z

Ctrl-Z while the program runs (`continue`, `run`, `next`, `step`, `finish`, `stepi`) interrupts
it, prints the stop (`stopped: interrupted`), then suspends ferros as a shell job. The program
stays stopped while ferros is suspended. After `fg` the prompt returns and nothing is resumed
until you continue; `status` shows the interrupt stop. Ctrl-Z at the interactive prompt
suspends ferros through the line editor, with the program already stopped.

### Terminal mode

`ferros launch --terminal <program>` makes the program's process group the terminal's foreground
group while it runs, so prompts and full-screen programs can read typed input and change terminal
settings. At each stop ferros takes the foreground back, saves the program's terminal settings and
restores its own for the prompt; the next run restores the program's settings again.

The keys follow the terminal foreground. While the program runs, Ctrl-C reaches the program as
`SIGINT` and is reported as `stopped: signal 2`, and Ctrl-Z reaches it as `SIGTSTP`,
`stopped: signal 18`; ferros itself is not suspended. `continue` suppresses both held signals
rather than delivering them, so the program does not stop outside ferros. A program that ignores
or handles `SIGINT` still stops for it under ferros (the signal stop comes before delivery). Use
the default mode, or `--stdin`, when Ctrl-C should be reported as `stopped: interrupted`.

`--terminal` needs ferros to be the terminal's foreground job, with the terminal on stdin; it is
an error otherwise. It has no effect on `attach`.

### Adding a command

Commands live in `src/repl/commands/`, one module per area (`breakpoints.rs`, `frame.rs`,
`globals.rs`, `help.rs`, `images.rs`, `inspect.rs`, `process.rs`, `stack.rs`, `step.rs`,
`threads.rs`, `values.rs`). A command is a unit struct implementing `ReplCommand` (`names`,
`summary`, `help`, `run`). To add one, put it in a new file and add one line to the
`registry!` list in `src/repl/commands/mod.rs`.

## Platform Support

- **macOS (Apple Silicon arm64)**: Currently supported backend (`crates/ferros-macos`).
- **Linux & Windows**: Planned.

## License

Licensed under the Apache License, Version 2.0. See the [repository](https://github.com/jamallyons/ferros) for details.
