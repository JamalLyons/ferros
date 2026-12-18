---
title: Configuration
description: The ferros config file, config.toml - where it is, which settings win, and every key with its type, default and override.
---

Ferros reads one config file, `config.toml`. Each feature keeps its settings in its own table (`[tui]`, `[log]`, `[repl]`, ...); the settings that choose between front ends, such as `default_ui`, sit at the top. Every key is optional, and a key you leave out keeps its built-in default.

## Location

- `$XDG_CONFIG_HOME/ferros/config.toml` when `XDG_CONFIG_HOME` is an absolute path.
- Otherwise `$HOME/.config/ferros/config.toml`.

With no file, or with neither variable set, ferros uses its built-in defaults. A missing file is not an error. `ferros config path` prints the file's path, `ferros config init` writes a commented file with every key at its default (`--force` replaces an existing one), and `ferros config check` prints each problem by its key path, as in [Errors](#errors), and exits non-zero on any. In the TUI, `:config path` shows the file and `:config reload` reads its `[tui]` tables again.

## Precedence

From strongest to weakest:

1. **Command-line flag.** A flag applies to one run and always wins.
2. **Environment variable**, where one exists.
3. **`config.toml`.**
4. **Built-in default.**

So `--no-tui` beats `default_ui = "tui"`, `--tui` beats `default_ui = "repl"`, `--color never` and `NO_COLOR` beat `tui.color`, `--no-mouse` beats `tui.mouse = true`, and `--log-level` and `RUST_LOG` beat `log.level`. A session command such as `step-filter` or `catch panic` still changes its setting for that session; the file only sets where it starts.

## Errors

Ferros checks the file at start and prints each problem on stderr before any UI opens; the TUI, whose screen would hide stderr, lists them in its Console pane instead and names one on the message line. Each problem names the full key path:

```text
error: config /Users/me/.config/ferros/config.toml: a section with an error uses its defaults:
  tui.keys.step_over: expected a key or a list of keys, found integer
  colours: unknown key; the top-level keys are default_ui, tui, log, repl, launch, session, values
```

An unknown table, an unknown key and a bad value are all errors. An error affects only its own table: that table uses its defaults, and the other tables still apply. A file that is not valid TOML is not used at all. In the TUI, the first `[tui]` error also stays on the message line.

## Example

This file sets every key. Each value shown here is the default, except where a comment says otherwise.

```toml
default_ui = "tui"

[tui]
layout = "auto"
mouse = true
output_colors = true
color = "auto"
ascii = false

[tui.keys]
step_over = ["n", "F10"]   # not a default: the defaults are n and F10, listed explicitly

[tui.theme]
error = "red"              # not a default: error is red and bold by default

[log]
level = "info"
format = "pretty"
file = "~/.ferros/ferros.log"   # not a default: the default is a new file per run under ~/.ferros

[repl]
history = "~/.ferros_history"

[launch]
capture_output = false
terminal = false

[session]
step_filter = "std"
catch_panic = false

[values]
max_depth = 8
max_elements = 16
```

A path is absolute or starts with `~/`, which is read under `HOME`.

## Keys

### Top level

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `default_ui` | `"tui"` or `"repl"` | `"tui"` | `--tui`, `--no-tui` | Which interface `ferros launch` and `ferros attach` open when stdin and stdout are both a terminal. `--batch`, `--command`, `--json`, `--terminal` and a pipe keep their own modes either way. |

### `[tui]`

The [terminal UI](/docs/tui/). `:config reload` reads these tables again; `color` and `ascii` are read at start only.

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `tui.layout` | `"auto"`, `"wide"`, `"medium"`, `"compact"` or `"narrow"` | `"auto"` | `:layout` | The starting layout. `auto` picks by terminal size. |
| `tui.mouse` | boolean | `true` | `--no-mouse`, `:mouse` | Mouse capture. |
| `tui.output_colors` | boolean | `true` | `:output colors` | The program's own ANSI colors in the Output pane. |
| `tui.color` | `"auto"`, `"always"` or `"never"` | `"auto"` | `--color`, `NO_COLOR` | When to use color. `NO_COLOR` set and non-empty turns color off unless `--color` says otherwise. |
| `tui.ascii` | boolean | `false` | `--ascii`, `FERROS_ASCII` | ASCII glyphs and `+-\|` borders. `FERROS_ASCII=0` or empty turns it off. |
| `tui.keys` | table: action = key or list of keys | the default keymap | none | Rebinds actions. The list replaces all of the action's default keys. Actions, key names and conflicts: [Config file](/docs/tui/#config-file). |
| `tui.theme` | table: role = color name | the default theme | `--color never`, `NO_COLOR` turn every color off | Recolors a role. Roles and colors: [Config file](/docs/tui/#config-file). |

### `[log]`

The log file. Logs never go to the terminal; `ferros find-logs` prints their directory.

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `log.level` | string: a level (`error`, `warn`, `info`, `debug`, `trace`) or `RUST_LOG`-style directives | `"info"` | `--log-level`, `RUST_LOG` | What is logged, for example `"info,ferros_core=trace"`. |
| `log.format` | `"pretty"` or `"json"` | `"pretty"` | `--log-format`, `FERROS_LOG_FORMAT` | The log file's format. |
| `log.file` | path | a new `YYYY-MM-DD-ferros-<pid>.log` under `~/.ferros` | `--log-file`, `FERROS_LOG_FILE` | One file to append every run's log to. |

### `[repl]`

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `repl.history` | path | `~/.ferros_history` | `FERROS_HISTORY` | The command history file, shared by the line REPL and the TUI's `:` line. |

### `[launch]`

Only `ferros launch` reads these; `attach`, `rpc` and `dap` do not.

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `launch.capture_output` | boolean | `false` | `--capture-output`, `--no-capture-output`, `--terminal` | Capture the program's stdout and stderr and print them on ferros's stderr, as `--capture-output` does. `--json` and the TUI always capture. |
| `launch.terminal` | boolean | `false` | `--terminal`, `--no-terminal`, `--capture-output` | Give the program the terminal while it runs, as `--terminal` does. Applies only when the session uses the line REPL with a terminal on stdin; the TUI, `--json` and a pipe ignore it, so it never conflicts with the TUI default. It cannot be `true` together with `launch.capture_output`. |

### `[session]`

The starting values of settings that session commands change.

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `session.step_filter` | `"off"`, `"std"` or `"deps"` | `"std"` | `step-filter` | Which calls `step` runs over instead of entering. |
| `session.catch_panic` | boolean | `false` | `catch panic on\|off` | Stop when the program panics. |

### `[values]`

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `values.max_depth` | whole number, 1 or more | `8` | none | How many levels of a value `print`, `locals`, `globals` and the value views show, the root included. |
| `values.max_elements` | whole number, 1 or more | `16` | none | How many children of an aggregate those show. |

`[session]` and `[values]` apply to `launch`, `attach` and `rpc`. `ferros dap` takes its settings from the editor's launch configuration and does not read them.

## Not in the file

These apply to one run only, so they have flags but no config key:

- The program, its arguments, `--stdin`, `--cwd` and `--env`: what to debug and how to start it this time.
- `--batch`, `--command` and `--json`: a script or an automated client for one run.
- `ferros dap --port`: serves one client on a chosen port, for debugging the adapter.
- `FERROS_RECORD_TRACE`: records one session's backend traffic to a trace file for a bug report. A setting in the file would overwrite that trace on every run.
