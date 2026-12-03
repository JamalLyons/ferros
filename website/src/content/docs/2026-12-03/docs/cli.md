---
title: Command line
description: ferros launch, ferros attach, and the commands a session accepts.
sidebar:
  order: 4
slug: 2026-12-03/docs/cli
---

`ferros` is the command-line debugger. The full reference, including terminal mode and where the program's standard input goes, is [`crates/ferros/README.md`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/README.md). This page is the map of what that file and the command help describe. It does not add commands the binary does not have.

There is no `expr` command, no function calls or operators in `print`, no `watch` command, and no hardware-breakpoint command. Those are roadmap items. `ferros` does not speak the JSON contract yet. The types live in `ferros-protocol`; the CLI, RPC, and Debug Adapter Protocol front ends are later work in epic [#362](https://github.com/JamalLyons/ferros/issues/362).

## Launch, attach, logs

```bash
ferros launch <program> [-- args...]
ferros attach <pid>
ferros find-logs
```

`launch` starts the program stopped at its entry. Arguments for the program go after `--`. `attach` attaches to a running process by pid. `find-logs` prints the directory that holds the log files (`~/.ferros` when `HOME` is set).

`launch` and `attach` share:

* `--batch <FILE>` runs the commands in the file, one per line. `#` starts a comment.
* `--command <CMD>` (`-c`, repeatable) runs that command after the batch file. The session then ends.

`launch` also takes `--stdin <FILE>`, `--terminal`, and `--capture-output`. `--terminal` gives the program the terminal while it runs. `--capture-output` is not combined with `--terminal`. The global flags `--log-level` and `--log-format` (`pretty` or `json`) configure the log file. Logs never go to the terminal.

## How commands are read

* **Interactive.** The terminal is stdin and neither `--batch` nor `--command` is set. History is `$FERROS_HISTORY` or `~/.ferros_history`.
* **Piped.** Stdin is not a terminal. Ferros prints `(ferros) ` before each line.
* **Batch.** The `--batch` lines, then each `--command`, run in order. Stdin is not read for commands.

Empty lines and lines starting with `#` are skipped. A failing command prints `error: <message>` and the next command still runs. Ferros exits 1 if any command failed. `quit` or the end of input kills a launched program and detaches an attached one, which keeps running.

## Commands

`help` lists these. Aliases are in parentheses.

| Command | What it does |
| --- | --- |
| `run` (`r`) | Resume from the entry stop. After the program has exited, relaunch it stopped at entry. Breakpoints are cleared with the old process. |
| `continue` (`c`) | Resume and wait for the next stop. A signal the program stopped for is passed on, except `SIGINT` and `SIGTSTP`. |
| `interrupt` | Stop the program. Ctrl-C does this while it runs. |
| `kill` | Terminate the program with `SIGKILL`. |
| `status` | Stopped, exited, or no process. |
| `quit` (`q`, `exit`) | End the session. |
| `next` (`n`) | Advance one source line, stepping over calls. Other threads stay suspended. |
| `step` (`s`) | Enter a call that has line information, after its prologue. |
| `finish` | Run until the caller of the current frame, including under recursion. |
| `stepi` (`si`) | Execute one instruction of the selected thread. |
| `break` (`b`) | `break <file:line \| function \| *address>`. A source line may be `main.rs:9`. A function may be `crate::main`. An address is `*0x…` or decimal. One breakpoint can have several locations. |
| `delete` (`d`) | `delete <id>`. Remove a breakpoint and restore the original instructions. |
| `enable` | Re-arm a disabled breakpoint. |
| `disable` | Keep a breakpoint without stopping at it. |
| `breakpoints` | List breakpoints, locations, and hit counts. |
| `registers` (`regs`) | `pc`, `sp`, `fp`, `lr`, `cpsr`, and `x0`..`x28` of the selected thread. |
| `memory` (`x`) | `memory <address> [len]`. Hexdump, 16 bytes per row, 64 bytes when length is omitted. |
| `threads` | List threads. `*` marks the selected one. |
| `thread <index>` | Select a thread by its index in `threads`. |
| `backtrace` (`bt`) | Symbolicated call stack, including inlined frames when the unwind has them. |
| `frame [n]` | Print the selected frame, or select frame `n`. Frame 0 is the innermost. Every stop, resume, and `thread` selects frame 0 again. |
| `up [n]` / `down [n]` | Move `n` frames (default 1) toward callers or callees. |
| `images` | Load address and path of each loaded image. The address includes the ASLR slide. |
| `locals` | Arguments and locals of the selected frame, as `<name>: <type> = <value>`. |
| `print <path>` | One local or static, or a field (`.x`, `.0`), element (`[n]`), map value (`["key"]`), or pointee (`*`). `help print` lists the syntax. Function calls and operators are not supported. |
| `globals [filter]` | Statics of the main executable whose qualified name contains the filter. |
| `help [command]` (`h`, `?`) | List the commands, or show one command's usage. |

A breakpoint or step stop with source information prints the function, `file:line`, and the source line under the `stopped:` line:

```text
stopped: breakpoint 1 at 0x100000f2c (thread 8963)
stopped: step at 0x100000f30 (thread 8963)
stopped: signal 11 (thread 8963)
stopped: interrupted
process exited with status 0
```

Addresses and thread ids vary by run. Ctrl-C never ends `ferros`. The details of signals, Ctrl-Z, and `--terminal` are in the crate README linked above.
