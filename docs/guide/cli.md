---
title: Command reference
description: Every ferros subcommand, flag, machine interface (--json, rpc, dap), and session command with aliases.
---

This page lists every `ferros` subcommand, flag and session command. Inside a session, `help` lists the commands and `help <command>` explains one in detail.

The tables are generated from the source code ([`crates/ferros/src/main.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/main.rs) and [`crates/ferros/src/repl/commands/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros/src/repl/commands)) by `just gen-docs`, so they always match the binary.

## Subcommands

```text
ferros [--log-level <FILTER>] [--log-format <FORMAT>] [--log-file <PATH>] <COMMAND>
```

<!-- BEGIN GENERATED: cli-subcommands -->
| Subcommand | What it does |
| --- | --- |
| `ferros launch [options] <PROGRAM> [<ARGS>...]` | Launch a program, stopped at its entry, and debug it |
| `ferros run [options] [-- <ARGS>...]` | Build the Cargo project's binary and debug it, stopped at its entry |
| `ferros test [options] [<FILTER>] [-- <ARGS>...]` | Build a Cargo test binary and debug it, stopped at its entry |
| `ferros attach [options] <PID>` | Attach to a running process by PID and debug it |
| `ferros tui [options]` | Open the terminal UI launcher to pick a binary to launch or a running process to attach to |
| `ferros dap [options]` | Serve the Debug Adapter Protocol for an editor or IDE |
| `ferros rpc launch [options] <PROGRAM> [<ARGS>...]` | Launch a program, stopped at its entry; its stdout and stderr become `event/output` notifications |
| `ferros rpc attach <PID>` | Attach to a running process by PID |
| `ferros find-logs` | Print the directory that holds the Ferros log files |
| `ferros clean [options]` | Remove Ferros logs, caches, and saved session state |
| `ferros config path` | Print the config file's path, from `XDG_CONFIG_HOME` or `HOME`, whether or not it exists |
| `ferros config init [options]` | Write a commented `config.toml` with every key at its default, if there is none |
| `ferros config check` | Validate the config file: print each error with its key path and exit non-zero on any |
| `ferros report [options] [<CODE>]` | Print system and permission diagnostics for bug reports |
| `ferros setup` | Sign this ferros binary with the debugger entitlement it needs (macOS) |
<!-- END GENERATED: cli-subcommands -->

`ferros tui` takes no program or pid: it opens a dialog to type a program to launch (with arguments, working directory, environment and a list of recent launches) or to pick a running process to attach to, then the terminal UI. See [Pick a target](/docs/tui/launch/#pick-a-target-ferros-tui).

`ferros run` and `ferros test` build your Cargo project and debug what Cargo built, so you never look up a `target/debug/...` path:

- `ferros run` builds and launches your project's binary.
- `ferros test [<FILTER>]` launches one test binary with `<FILTER> --nocapture`, so only the matching tests run and their output shows. Doctests are not debugged.

Cargo's progress and errors print on stderr first. Every `launch` flag works with both commands, and program arguments go after `--`. (`ferros launch` needs no `--`: everything after the program is its own.)

When a project has several binaries or test binaries, the command stops with an error that lists the flag picking each one. There are two exceptions. If all the binaries come from one package that sets Cargo's `default-run`, `ferros run` launches that binary, as `cargo run` does. And a filter picks the test binary, as [Which test binary has the test](#which-test-binary-has-the-test) explains.

```text
$ ferros test
error: ferros test: the build produced 3 test binaries; pick one:
  ferros test --lib
  ferros test --bin app
  ferros test --test integration
```

The program starts the way Cargo starts it. Ferros asks Cargo through its [`runner`](https://doc.rust-lang.org/cargo/reference/config.html#targettriplerunner) setting, so the program gets the same working directory (for a test, its package's directory), the same environment (`CARGO_MANIFEST_DIR`, `CARGO_PKG_NAME` and the rest) and the same library path. `--cwd` and `--env` change them for the program only.

Cargo's own flags, such as `--features`, `--profile` and `--target`, are passed to Cargo as they are; the [table below](#subcommand-options) lists them. For any other Cargo flag, use `--cargo-arg`: `--cargo-arg=--ignore-rust-version`.

**Piped input goes to the program.** Give the commands with `-c` or `--batch`: `printf 'a b' | ferros run -c 'break main' -c continue`. With no commands, Ferros refuses piped input instead of reading it as commands. With `--json` and no commands, stdin carries requests.

**A project with its own runner is refused.** Cargo runs a program through one runner at a time, so Ferros would have to replace the one your project sets. It stops instead, names the setting, and prints the `cargo` command that replaces it once. [As a Cargo runner or nextest debugger](#as-a-cargo-runner-or-nextest-debugger) shows that form.

### Which test binary has the test

With a filter and no named target, `ferros test` asks each test binary which tests match, and debugs the only one that has any. It says which on stderr:

```text
$ ferros test parses_empty_input
note: ferros test: debugging `ferros test --lib`, the only one of 3 test binaries with a test that matches `parses_empty_input`: tests::parses_empty_input
```

If none has a match, or several have, the error lists them with a command for each. Arguments after `--`, such as `--exact`, `--skip` and `--ignored`, count as they do in the run. An ignored test is found too, and a second line gives the command that runs it.

The command keeps your flags for Cargo and the packages you selected. Only when two packages have a target of that kind and name does it name the package with `--package`. When your own `--package` or `--exclude` is a pattern or a package ID, every package it could mean counts. Cargo then builds that package without the others, which can change its features, so the command can fail or have other tests. The error says so.

To ask, Ferros starts the test binary with `--list`, as Cargo would start it but without the debugger. That does not run a test, but it does run code that comes before `main`, such as a constructor.

- A target with `harness = false` runs its own `main` whatever it is asked, so Ferros never starts it to ask. The line on stderr says that it was left out. Name it, as in `--test NAME`, to debug it.
- A test binary that does not answer might have the test: it crashed, took more than 10 seconds, printed something that does not fit a list of tests, is stripped, or has a `main` or a harness of its own. Ferros then does not choose. The error names that binary and the reason.

Naming a target (`--lib`, `--bin`, `--test`, `--bench` or `--example`) skips all this.

### As a Cargo runner or nextest debugger

`ferros launch` passes everything after PROGRAM to the program, even a word that is also a Ferros flag. That is how Cargo calls a [`runner`](https://doc.rust-lang.org/cargo/reference/config.html#targettriplerunner) and nextest calls a [`--debugger`](https://nexte.st/docs/integrations/debuggers-tracers/), so either can start your program or test under Ferros.

With nextest, name one test:

```sh
cargo nextest run --debugger "ferros launch" parses_empty_input
```

With Cargo, set the runner for one command:

```sh
cargo test --config 'target.aarch64-apple-darwin.runner=["ferros","launch"]' --lib parses_empty_input
cargo run --config 'target.aarch64-apple-darwin.runner=["ferros","launch"]' -- --flag value
```

- Ferros's options go before PROGRAM, so add them to the runner or debugger: `--debugger "ferros launch --no-tui -c 'break my_crate::parse' -c continue"`.
- `cargo test` calls the runner once for each test binary, and for doctests. Pick one with `--lib`, `--bin` or `--test`.
- Cargo and nextest set the working directory and the environment, and the program gets the same ones.
- A `--` right after PROGRAM is dropped. To pass a first argument that is itself `--`, write it twice.

`ferros --version` prints the version and `ferros --help` prints usage.

### Global options

<!-- BEGIN GENERATED: cli-global-options -->
| Flag | Meaning |
| --- | --- |
| `--log-level <FILTER>` | Set the log level (error, warn, info, debug, trace) or `RUST_LOG`-style directives (`info,ferros_core=trace`); overrides `RUST_LOG` and config `log.level`. Logs go to a file under ~/.ferros (see `ferros find-logs`), never to the terminal |
| `--log-file <PATH>` | Write the log to this file instead of ~/.ferros; overrides `FERROS_LOG_FILE` and config `log.file` |
| `--log-format <FORMAT>` | Set the log format of the log file (pretty, json); overrides `FERROS_LOG_FORMAT` and config `log.format` |
| `--source-map <FROM=DIR>` | Look for source files whose recorded path starts with FROM in DIR (repeatable), for a program built with replaced paths, such as Cargo's `trim-paths`; `.` is the start of every relative path. Goes over the map Cargo writes beside the program (`<program>.trim-paths.json`), which goes over config `[source.map]` |
<!-- END GENERATED: cli-global-options -->

Logs go to `~/.ferros/YYYY-MM-DD-ferros-<pid>.log` by default (or the temporary directory when `HOME` is unset), never to the terminal. When a process id is reused on the same UTC day, Ferros appends `-1`, `-2`, ... instead of appending to the earlier session's log. Each running session's log stays at or under 16 MiB (compacting in place to keep the newest half when full), and starting a new session prunes the oldest unused dated logs past 64 files or 128 MiB total. Logs of sessions that are still running are never removed.

Most of these flags have a persistent setting in the config file, `~/.config/ferros/config.toml`; a flag always wins over it. [Configuration](/docs/configuration/) lists every key and what overrides it.

### Subcommand options

<!-- BEGIN GENERATED: cli-subcommand-options -->
| Flag | Subcommands | Meaning |
| --- | --- | --- |
| `--batch <FILE>` | `launch`, `run`, `test`, `attach` | Run the commands in FILE (one per line; `#` starts a comment), then end the session |
| `--command <CMD>`, `-c <CMD>` | `launch`, `run`, `test`, `attach`, `tui` | Run CMD (repeatable; runs after --batch), then end the session. With --tui, run each CMD before the first stop is shown and keep the session open; without it, the TUI does not open |
| `--json` | `launch`, `run`, `test`, `attach`, `report` | Emit contract v1 JSON lines on stdout instead of plain text. Without --batch or --command, read one JSON request per line on stdin, served while the program runs. On launch it also turns on output capture |
| `--tui` | `launch`, `run`, `test`, `attach` | Open the terminal UI, the default when stdin and stdout are both a terminal and no --batch, --command, --json, --terminal or --no-tui is given (config `default_ui = "repl"` turns that default off). Needs a terminal on stdin and stdout. On launch it also turns on output capture, and the program's stdin is /dev/null unless --stdin FILE (or `--stdin tty`) is passed. --command lines run first |
| `--no-tui` | `launch`, `run`, `test`, `attach` | Use the line REPL instead of the terminal UI on an interactive terminal |
| `--color <WHEN>` | `launch`, `run`, `test`, `attach`, `tui` | In the TUI: when to use color [default: auto]. `auto` uses color unless `NO_COLOR` is set and non-empty; bold, reverse and glyphs carry the meaning without it. Overrides `NO_COLOR` and config `tui.color` |
| `--ascii` | `launch`, `run`, `test`, `attach`, `tui` | In the TUI: draw ASCII glyphs and `+-\|` borders instead of Unicode symbols and box drawing (also `FERROS_ASCII=1` and config `tui.ascii`) |
| `--no-mouse` | `launch`, `run`, `test`, `attach`, `tui` | In the TUI: start with mouse capture off, so the terminal selects text as usual (the mouse is on by default; every mouse action also has a key; `:mouse on` turns it on). Overrides config `tui.mouse` |
| `--stdin <FILE>` | `launch`, `run`, `test`, `rpc launch` | Feed FILE to the program's stdin. Terminal reads otherwise stop the background program with SIGTTIN; piped commands and `--json` mode give it /dev/null unless `--stdin FILE` is passed; plain batch stdin is inherited, and so is input piped to `run` or `test` with --json and commands. With --tui, `--stdin tty` runs the program on a terminal of its own that the Output pane types into (`Enter` there; `Esc` leaves) |
| `--terminal` | `launch`, `run`, `test` | Give the program the terminal while it runs, so it can read typed input and change terminal settings. Ctrl-C and Ctrl-Z then stop the program with SIGINT and SIGTSTP. Ferros takes the terminal back at each stop. Not with --tui; keeps the line REPL (config `launch.terminal` does this whenever the line REPL runs on a terminal) |
| `--no-terminal` | `launch`, `run`, `test` | Keep the terminal from the program even when config `launch.terminal` is true |
| `--capture-output` | `launch`, `run`, `test` | Capture the program's stdout and stderr instead of sharing ferros's: ferros reads both and prints them on its own stderr, in order with its output, so its stdout carries only ferros's lines. Not with --terminal: a program that owns the terminal writes to it directly (also config `launch.capture_output`) |
| `--no-capture-output` | `launch`, `run`, `test` | Share ferros's stdout and stderr with the program even when config `launch.capture_output` is true (--json and the TUI still capture) |
| `--cwd <DIR>` | `launch`, `run`, `test`, `rpc launch` | Run the program with DIR as its working directory |
| `--env <KEY=VALUE>` | `launch`, `run`, `test`, `rpc launch` | Set or override an environment variable (KEY=VALUE, repeatable) |
| `--resign` | `launch`, `run`, `test`, `rpc launch` | Debug a re-signed copy of the program instead of the program itself, for one macOS will not let a debugger control (Hardened Runtime without get-task-allow, or an Apple platform binary such as /bin/zsh). The copy is ad-hoc signed with only get-task-allow and kept under $TMPDIR/ferros-resign (`FERROS_RESIGN_DIR` overrides); the program itself is not changed. An app bundle is copied whole |
| `--stop-at-main` | `launch`, `run`, `test`, `rpc launch` | Stop at the first line of `main` instead of the entry point, as the `start` command does: the program runs there once and that breakpoint is deleted at the stop. A program without a `main` stays at its entry point and a warning says so |
| `--bin <NAME>` | `run`, `test` | Build and launch the binary target NAME (Cargo's `--bin`) |
| `--example <NAME>` | `run`, `test` | Build and launch the example NAME (Cargo's `--example`) |
| `--package <SPEC>`, `-p <SPEC>` | `run`, `test` | Build the target in this workspace package (Cargo's `--package`) |
| `--release`, `-r` | `run`, `test` | Build with the release profile (Cargo's `--release`) |
| `--profile <NAME>` | `run`, `test` | Build with the profile NAME (Cargo's `--profile`) |
| `--features <FEATURES>`, `-F <FEATURES>` | `run`, `test` | Activate these features, separated by spaces or commas (Cargo's `--features`, repeatable) |
| `--all-features` | `run`, `test` | Activate all features (Cargo's `--all-features`) |
| `--no-default-features` | `run`, `test` | Do not activate the `default` feature (Cargo's `--no-default-features`) |
| `--target <TRIPLE>` | `run`, `test` | Build for the target TRIPLE (Cargo's `--target`) |
| `--target-dir <DIR>` | `run`, `test` | Directory for everything Cargo builds (Cargo's `--target-dir`) |
| `--manifest-path <PATH>` | `run`, `test` | Path to the Cargo.toml of the project to build (Cargo's `--manifest-path`) |
| `--config <KEY=VALUE>` | `run`, `test` | Override a Cargo configuration value, or read the configuration file at this path (Cargo's `--config`, repeatable) |
| `--jobs <N>`, `-j <N>` | `run`, `test` | Number of parallel build jobs (Cargo's `--jobs`) |
| `--locked` | `run`, `test` | Require `Cargo.lock` to stay unchanged (Cargo's `--locked`) |
| `--offline` | `run`, `test` | Build without the network (Cargo's `--offline`) |
| `--frozen` | `run`, `test` | `--locked` and `--offline` together (Cargo's `--frozen`) |
| `-Z <FLAG>` | `run`, `test` | Use an unstable Cargo feature (Cargo's `-Z`, nightly only, repeatable) |
| `--cargo-arg <ARG>` | `run`, `test` | Pass ARG to Cargo as it is, for a Cargo flag Ferros does not list (repeatable; write `--cargo-arg=--ignore-rust-version`) |
| `--test <NAME>` | `test` | Build and launch the integration test target NAME (Cargo's `--test`) |
| `--lib` | `test` | Build and launch the library's unit-test binary (Cargo's `--lib`) |
| `--bench <NAME>` | `test` | Build and launch the benchmark target NAME (Cargo's `--bench`) |
| `--bins` | `test` | Look for the test binary among all binaries (Cargo's `--bins`) |
| `--examples` | `test` | Look for the test binary among all examples (Cargo's `--examples`) |
| `--tests` | `test` | Look for the test binary among all targets with `test = true` (Cargo's `--tests`) |
| `--benches` | `test` | Look for the test binary among all targets with `bench = true` (Cargo's `--benches`) |
| `--all-targets` | `test` | Look for the test binary among all targets (Cargo's `--all-targets`) |
| `--workspace` | `test` | Look for the test binary in every workspace package (Cargo's `--workspace`) |
| `--exclude <SPEC>` | `test` | Leave out this package, with `--workspace` (Cargo's `--exclude`, repeatable) |
| `--port <PORT>` | `dap` | Serve one client over TCP on 127.0.0.1:PORT instead of stdio (for debugging the adapter; 0 picks a free port, printed on stderr) |
| `--dry-run`, `-n` | `clean` | Print what would be removed without deleting anything |
| `--include-config` | `clean` | Also remove `config.toml` (kept by default) |
| `--force` | `config init` | Replace an existing config file |
| `--issue-url` | `report` | End the text output with a GitHub issue URL prefilled with the report |
| `--target <BINARY>` | `report` | Also inspect the target executable you were trying to debug |
<!-- END GENERATED: cli-subcommand-options -->

[Processes and sessions](/docs/processes/) explains input modes, stdin, Ctrl-C/Ctrl-Z, and terminal handling in detail.

### Environment variables

| Variable | Effect |
| --- | --- |
| `FERROS_HISTORY` | Interactive history file. Default `~/.ferros_history`. |
| `RUST_LOG` | Log level/filter, when `--log-level` is not given. |
| `FERROS_LOG_FORMAT` | Log format (`pretty` or `json`), when `--log-format` is not given. |
| `FERROS_LOG_FILE` | Log file path, when `--log-file` is not given. |
| `NO_COLOR` | Set and non-empty: `--tui` draws without color (bold, reverse and glyphs remain), unless `--color always` is given. See [no-color.org](https://no-color.org/). |
| `FERROS_ASCII` | Set to anything but empty or `0`: `--tui` draws ASCII glyphs and `+-\|` borders, like `--ascii`. |
| `FERROS_RESIGN_DIR` | Directory `launch --resign` keeps its re-signed copies in. Default `ferros-resign` under the per-user temporary directory (`$TMPDIR`). See [Hardened and system programs](/docs/signing/#hardened-and-system-programs). |
| `FERROS_RECORD_TRACE` | When set to a file path, records every low-level debugger operation to that file (JSON lines) so a session can be replayed later. Useful for bug reports. Read only by `ferros`; a `ferros-sdk` embedder records with `RecordingBackend` instead ([`crates/ferros-sdk/README.md`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-sdk/README.md#recording-a-trace)). |

## Machine interfaces (`--json`, `ferros rpc`, `ferros dap`)

Ferros has three ways for other programs to drive it:

| Interface | Use it for |
| --- | --- |
| `--json` with `--command` or `--batch` | Running a fixed list of commands from a script and reading the results as JSON. |
| `--json` on its own | A long-lived session where your program sends one JSON request per line and reads responses and events. |
| `ferros rpc` | The same, using standard JSON-RPC 2.0 messages. |
| `ferros dap` | Editors and IDEs, through the Debug Adapter Protocol. |

When Ferros launches the program, its stdout and stderr are captured and delivered as `output` events, so they never get mixed into the protocol stream. An attached program keeps writing to wherever its output already goes. Every error code, with what it means and what to do next, is on [Error codes](/docs/error-codes/); the full message schema is in [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md).

Every `--json` output line is one envelope with `"version": 1` and a `kind`; a request may omit `version`, which defaults to `1`:

| `kind` | Fields |
| --- | --- |
| request (stdin) | `id` (number or string, echoed back), `command` (a name or alias), `args` (prompt text or structured fields, optional). No `kind`. |
| `response` | `id`, `command` (the canonical name, `break` even if you sent `b`), `type` (the payload's type, such as `breakpoint` or `stop`), `data`. |
| `event` | `event` (`launched`, `attached`, `stopped`, `continued`, `exited`, `output`, `output_dropped`, `breakpoint`, `log`, `log_report`), `data`. |
| `error` | `id` and `command` when known, and `error` with `code`, `message` and `detail` ([Error codes](/docs/error-codes/)). |

`ferros rpc` carries the same payloads in JSON-RPC 2.0 messages:

| With `--json` | With `ferros rpc` |
| --- | --- |
| A request's `command` | `method` |
| A request's `args` | `params` |
| A `response` | A `result` that holds `version`, `type` and `data` |
| An `event` | A notification whose method is `event/<name>` |
| An error's string `code` | `error.data.code` |

### What may change in version 1

Messages keep `"version": 1` while responses and events gain fields and values. Write your client so that a newer Ferros does not break it:

- Ignore fields you do not know.
- Accept a `reason`, event name, error `code`, `fault_kind` or other listed value you do not know. An unknown `reason` is a stop with the program still alive; only `exited` and `killed` end it. Skip an unknown event. Treat an unknown error code as a failure and show its `message`.
- Do not expect the same of requests: Ferros may refuse one with a field or argument it does not know.

A session debugs one process. A child your program starts with `fork` sends no events, but what it writes to a captured stdout or stderr still arrives as `output`. When your program replaces itself with `exec`, you get one stop with `"reason": "exec"`, and `detail` names the new program ([Processes](/docs/processes/#programs-that-call-exec)). The [interface layer document](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md#how-v1-grows) has the full rules.

### Batch `--json`

```sh
ferros launch --json -c 'break main' -c continue -c locals -c quit ./target/debug/my_app
ferros attach --json --batch script.ferros <pid>
```

The output starts with a `launched` (or `attached`) event. Each command then adds one `response` or `error` line. The program's output arrives in between as `output` events, and logpoint messages as `log` events.

Some commands wait for the program, and some work without one:

| Commands | In batch mode |
| --- | --- |
| `run`, `start`, `continue`, `next`, `step`, `finish`, `stepi` | Resume the program and wait until it stops. The response has `"type": "stop"`. |
| `kill` | Ends the program and waits for that stop. The response has `"type": "stop"` too. |
| `run`, `start`, `status`, `catch`, `help`, `quit` | Still run after the program has ended, so `catch err chains` can show what was recorded. |

A terminal stop (`exited` or `killed`) ends the program. From then on, commands that need a live process are skipped and reported together in one `not_attached` error line: `error.detail.skipped` lists them and `error.detail.reason` gives the stop reason. Relaunching with `run` or `start` makes later commands run normally again.

The exit status is `0` if every command succeeded and `1` otherwise. `SIGTERM` and `SIGHUP` release the program first and give 143 and 129; see [Ending the session](/docs/processes/#ending-the-session).

### Interactive JSON-lines (`--json` without `--batch`/`--command`)

```sh
ferros launch --json ./target/debug/my_app
ferros attach --json <pid>
```

Send one JSON request per line on stdin:

```json
{"version":1,"id":1,"command":"break","args":"src/main.rs:10"}
{"version":1,"id":2,"command":"continue"}
```

Each line on stdout is one message, and its `kind` is `response`, `event` or `error`:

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

A request names the command as `method`. Arguments can be the same text you would type at the prompt, in `args`:

```json
{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"src/main.rs:10"}}
```

or structured fields:

```json
{"jsonrpc":"2.0","id":1,"method":"break","params":{"file":"src/main.rs","line":10}}
```

These commands also take structured fields:

| Method | Fields |
| --- | --- |
| `memory` | `address`, `length` |
| `disassemble` | `address` or `function`, `count` |
| `backtrace` | `limit`, `origin` |
| `delete`, `enable`, `disable` | `id` |
| `print` | `path` |
| `expand_value` | `handle`, `start`, `count` |

They are not the only ones: the [interface layer document](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md) lists every field.

A successful response wraps the same payload `--json` prints:

```json
{"jsonrpc":"2.0","id":1,"result":{"version":1,"type":"breakpoint","data":{...}}}
```

A failure is a JSON-RPC error, with Ferros's own error code and details in `data`:

```json
{"jsonrpc":"2.0","id":9,"error":{"code":-32008,"message":"No breakpoint with id 99","data":{"version":1,"code":"breakpoint_not_found","detail":{"breakpoint_id":99}}}}
```

A request without an `id` is a notification: it runs, but gets no reply. This is useful for `interrupt`, since the stop it causes arrives as an event anyway:

```json
{"jsonrpc":"2.0","method":"interrupt"}
```

Events arrive as notifications whose method starts with `event/`:

```json
{"jsonrpc":"2.0","method":"event/stopped","params":{"version":1,"reason":"breakpoint",...}}
```

The events are:

| Method | Sent when |
| --- | --- |
| `event/launched`, `event/attached` | The session has its process. |
| `event/continued` | The program resumed. |
| `event/stopped` | The program stopped. |
| `event/exited` | The program ended. |
| `event/output` | The program wrote to a captured stdout or stderr. |
| `event/output_dropped` | Some of that output was discarded because too much was waiting to be read. |
| `event/log` | A logpoint was hit. |
| `event/log_report` | The program stopped or ended, or a breakpoint was edited while it ran, after a logpoint with `collect` was hit. Sums up the hits since the last report. |
| `event/breakpoint` | A breakpoint changed outside a request's own response. |

### How interactive sessions handle a running program

In interactive `--json` mode and in `ferros rpc`, a command that resumes the program answers right away, with a `status` payload saying `"state": "running"`. When the program stops later, a `stopped` or `exited` event follows. The resuming commands are the ones in the first row of the [batch table](#batch---json); `run` counts only from the entry stop.

While the program runs, you can still:

- ask for its state with `status`;
- edit breakpoints with `break`, `delete`, `enable` and `disable`;
- stop it with `interrupt`. Sent with an `id`, it waits for the program to stop and answers with that stop.

A line that is not valid JSON gets a `parse_error` (`-32700`), and the session carries on.

### Debug Adapter Protocol (`ferros dap`)

`ferros dap` speaks the Debug Adapter Protocol on stdin and stdout. With `--port <PORT>` it uses `127.0.0.1:<PORT>` instead.

It takes no program argument, because the editor's first request names the target:

| Request | Fields |
| --- | --- |
| `launch` | `program`, `args`, `cwd`, `env`, `stopOnEntry` and `signals` |
| `attach` | `pid` and `signals` |

[Editor integrations](/docs/editors/) has setups for VS Code, Zed and Neovim and lists the supported requests.

## Session commands

These are the commands you type at the `(ferros)` prompt or put in a batch file, in the order `help` prints them. [Breakpoints](/docs/breakpoints/), [Stepping](/docs/stepping/) and [Inspecting values](/docs/values/) explain them in more depth.

At an interactive prompt, Tab completes a command name or alias, and Enter on a blank line runs the last `next`, `step`, `finish`, `stepi`, `continue`, `up` or `down` again, with the same arguments. No other command repeats. Batch files and piped stdin skip blank lines.

<!-- BEGIN GENERATED: repl-commands -->
| Command | Aliases | What it does |
| --- | --- | --- |
| `run` | `r` | start the program from its entry stop; after it exited, relaunch it stopped at entry |
| `start` |  | run the program to the first line of main; after it exited, relaunch it first |
| `continue` | `c` | resume the program and wait for it to stop (Ctrl-C interrupts it) |
| `interrupt` |  | stop the program (Ctrl-C does this while it runs) |
| `kill` |  | terminate the program ('run' launches it again) |
| `status` |  | show whether the program is stopped or exited, and why |
| `detach` |  | release the process (launched or attached) and end the session ('--suspended' leaves it stopped) |
| `quit` | `q`, `exit` | end the session: kill a launched program, detach from an attached one |
| `next` | `n` | advance one source line, over calls |
| `step` | `s` | advance one source line, into calls |
| `finish` | `fin` | run to the caller of the selected frame |
| `stepi` | `si` | execute one instruction of the selected thread |
| `step-filter` |  | choose which calls step runs over: step-filter [off \| std \| deps] |
| `break` | `b` | add a breakpoint: break [--hw] &lt;file:line \| function \| *address&gt; [hits &lt;op&gt; &lt;n&gt;] [if &lt;cond&gt;] [log &lt;msg&gt; [collect [where &lt;cond&gt;]]] |
| `condition` | `cond` | set or clear a breakpoint's conditions: condition &lt;id&gt; &lt;hit &lt;op&gt; &lt;n&gt; \| if &lt;cond&gt; \| log &lt;msg&gt; \| clear&gt; |
| `delete` | `d` | remove a breakpoint: delete &lt;id&gt; |
| `enable` |  | re-arm a disabled breakpoint: enable &lt;id&gt; |
| `disable` |  | keep a breakpoint without stopping at it: disable &lt;id&gt; |
| `breakpoints` | `info-breakpoints` | list the breakpoints with their locations and hit counts |
| `watch` |  | stop when a value is accessed: watch &lt;path&gt; [read \| write \| access] |
| `unwatch` |  | delete a watchpoint: unwatch &lt;id&gt; |
| `watchpoints` |  | list the watchpoints with their hit counts |
| `pin` |  | report an expression on every stop: pin &lt;path&gt; |
| `unpin` |  | remove a pinned expression: unpin &lt;id \| path&gt; |
| `pins` |  | list the pinned expressions |
| `catch` |  | stop on panics, or on errors passed up with ?: catch [panic [on\|off]], catch err [on\|off\|record] |
| `handle` |  | choose which signals stop the program: handle [&lt;signal&gt; [stop \| pass]] |
| `registers` | `regs` | show the selected thread's registers |
| `memory` | `x` | hexdump memory: memory &lt;address&gt; [len] |
| `disassemble` | `dis` | list instructions: disassemble [address \| function] [count] |
| `threads` |  | list the threads; '*' marks the selected one |
| `thread` |  | select a thread: thread &lt;index \| --id &lt;tid&gt;&gt; (as listed by 'threads') |
| `tasks` |  | list live async tasks: tasks [--chains]; '*' marks the selected one |
| `task` |  | select an async task: task &lt;id&gt; (as listed by 'tasks') |
| `backtrace` | `bt` | show the stack (or async call chain): backtrace [n] [--user] \| --async [task_id] |
| `frame` | `f` | show or select a stack frame: frame [n] |
| `up` |  | select an older frame: up [n] |
| `down` |  | select a newer frame: down [n] |
| `images` |  | list the loaded executable and libraries with their load addresses |
| `help` | `h`, `?` | list the commands, or show one: help &lt;command&gt; |
| `locals` |  | show the selected frame's arguments and locals |
| `print` | `p` | show a local or static, or a field, element or pointee inside one |
| `expand_value` |  | expand a value's children by handle |
| `query` |  | filter, project and count a collection, read-only and within budgets |
| `globals` |  | list the main executable's statics and their values |
<!-- END GENERATED: repl-commands -->

### Disassembly

`disassemble` (`dis`) decodes instructions. Its argument says where to start:

| Command | Starts at |
| --- | --- |
| `dis` | The selected frame's pc. |
| `dis 0x100000bf4` | That address. |
| `dis my_app::level_b` | The function's entry. Takes any name or path `break` takes. |
| `dis pc 32` | The selected frame's pc, for 32 instructions. |

A count after the argument sets how many instructions to list (default 16, at most 4096).

Each instruction prints as `<address> <symbol+offset>: <mnemonic> <operands>`. `=>` marks the selected frame's pc, and a `file:line` line comes before each run of instructions from one source line. A breakpoint's trap is hidden: the original instruction is shown.

```ferros
(ferros) dis pc 4
src/main.rs:12
=> 0x100000bf4 <my_app::level_b+8>: mov x0, x19
   0x100000bf8 <my_app::level_b+12>: bl 0x100000c40
src/main.rs:13
   0x100000bfc <my_app::level_b+16>: add x0, x0, #1
   0x100000c00 <my_app::level_b+20>: ldp x29, x30, [sp, #16]
```

Alternate `stepi` and `dis` to follow code one instruction at a time; the [terminal UI](/docs/tui/keys/#disassembly) shows the same listing in its Source pane, where `i` steps it. With `--json` and `ferros rpc` the reply is a `disassembly` object, and the request can take structured fields (see [JSON-RPC 2.0](#json-rpc-20-ferros-rpc)).

## Not available

These are common in other debuggers and do not exist in Ferros yet: `expr`, a startup file such as `.ferrosrc`, and user-defined command aliases. Hardware breakpoints are `break --hw` (see [Hardware breakpoints](/docs/breakpoints/#hardware-breakpoints)).
