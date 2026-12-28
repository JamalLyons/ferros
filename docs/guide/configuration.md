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

For example, these settings lose to these flags and variables:

| In the file | Loses to |
| --- | --- |
| `default_ui = "tui"` | `--no-tui` |
| `default_ui = "repl"` | `--tui` |
| `tui.color` | `--color never`, `NO_COLOR` |
| `tui.mouse = true` | `--no-mouse` |
| `log.level` | `--log-level`, `RUST_LOG` |

A session command such as `step-filter`, `catch panic` or `handle` still changes its setting for that session; the file only sets where it starts.

## Errors

Ferros checks the file at start and prints each problem on stderr before any UI opens; the TUI, whose screen would hide stderr, lists them in its Console pane instead and names one on the message line. Each problem names the full key path:

```text
error: config /Users/me/.config/ferros/config.toml: a section with an error uses its defaults:
  tui.keys.step_over: expected a key or a list of keys, found integer
  colours: unknown key; the top-level keys are default_ui, tui, log, repl, launch, session, values, source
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

[session.signals]
SIGCHLD = "pass"
SIGURG = "pass"
SIGWINCH = "pass"

[values]
max_depth = 8
max_elements = 16

[source.map]
"/build/app" = "~/work/app"   # not a default: the map is empty
```

A path is absolute or starts with `~/`, which is read under `HOME`.

## Keys

### Top level

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `default_ui` | `"tui"` or `"repl"` | `"tui"` | `--tui`, `--no-tui` | Which interface `ferros launch` and `ferros attach` open when stdin and stdout are both a terminal. `--batch`, `--command`, `--json`, `--terminal` and a pipe keep their own modes either way. |

### `[tui]`

The [terminal UI](/docs/tui/). This section is the one reference for the `[tui]`, `[tui.keys]` and `[tui.theme]` tables. `:config reload` reads them again; `color` and `ascii` are read at start only.

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `tui.layout` | `"auto"`, `"wide"`, `"medium"`, `"compact"` or `"narrow"` | `"auto"` | `:layout` | The starting layout. `auto` picks by terminal size. |
| `tui.mouse` | boolean | `true` | `--no-mouse`, `:mouse` | Mouse capture. |
| `tui.output_colors` | boolean | `true` | `:output colors` | The program's own ANSI colors in the Output pane. |
| `tui.color` | `"auto"`, `"always"` or `"never"` | `"auto"` | `--color`, `NO_COLOR` | When to use color. `NO_COLOR` set and non-empty turns color off unless `--color` says otherwise. |
| `tui.ascii` | boolean | `false` | `--ascii`, `FERROS_ASCII` | ASCII glyphs and `+-\|` borders. See [ASCII precedence](#ascii-precedence). |
| `tui.keys` | table: action = key or list of keys | the default keymap | none | Rebinds actions. See [Key bindings](#key-bindings-tuikeys). |
| `tui.theme` | table: role = color name | the default theme | `--color never`, `NO_COLOR` turn every color off | Recolors a role. See [Theme](#theme-tuitheme). |

#### ASCII precedence

From strongest to weakest:

1. `--ascii` turns ASCII on. There is no flag to turn it off.
2. `FERROS_ASCII`, when set: `0` or the empty string is off, any other value is on. So `FERROS_ASCII=0` turns ASCII off even when the file says `tui.ascii = true`.
3. `tui.ascii`.
4. Off.

#### Key bindings: `[tui.keys]`

Each entry is `action = "key"` or `action = ["key", "key"]`. The keys replace all of the action's default keys, so to add a key, list the defaults too.

```toml
[tui.keys]
step_over = ["N", "F10"]   # n no longer steps over
continue = "Ctrl-G"        # c and F5 no longer continue
```

These are all 21 actions the file can rebind, with their default keys:

| Action | Default keys | What it does |
| --- | --- | --- |
| `continue` | `c`, `F5` | Continue; from the entry stop, run. |
| `step_over` | `n`, `F10` | Step over one source line. |
| `step_into` | `s`, `F11` | Step into one source line. |
| `step_out` | `f`, `S-F11`, `F19`, `F23` | Step out to the caller. |
| `step_instruction` | `i` | Execute one machine instruction. |
| `relaunch` | `r` | Relaunch the program. |
| `focus_next` | `Tab` | Focus the next pane. |
| `focus_previous` | `S-Tab` | Focus the previous pane. |
| `zoom` | `z` | Zoom the focused pane, or restore the layout. |
| `caller` | `u` | Select the caller frame. |
| `callee` | `d` | Select the callee frame. |
| `toggle_breakpoint` | `b`, `F9` | Toggle a breakpoint on the Source cursor line. |
| `catch_panic` | `P` | Toggle stopping on a panic. |
| `command_line` | `:` | Open the command line. |
| `help` | `?` | Open or close the help overlay. |
| `history` | `H` | Open or close the stop history. |
| `open_file` | `o` | Open the file and function picker. |
| `quit` | `q` | Quit. |
| `search` | `/` | Open the search line for the focused pane. |
| `next_match` | `]` | Next search match. |
| `previous_match` | `[` | Previous search match. |

Two groups of keys are not in `[tui.keys]`:

| Group | Keys |
| --- | --- |
| Always work, cannot be rebound | `Esc`, `Ctrl-C`, `F6`, `Ctrl-L`, `Ctrl-Z` and the pane numbers (`1`-`7`, `8`, `9`, `0`) |
| Pane keys, used inside a pane | `j`, `k`, `g`, `Enter`, the arrows, `PgUp`/`PgDn`, `Home`/`End`, `Delete`, ... |

**Key syntax.** A key is one of:

| Kind | Written as |
| --- | --- |
| One character | `j`, `N`, `?`, `:` |
| Function key | `F1` through `F24` |
| Named key, in any case | `Tab`, `Enter`, `Esc`, `Space`, `Backspace`, `Delete`, `Insert`, `Home`, `End`, `PgUp`, `PgDn`, `Up`, `Down`, `Left`, `Right` |

Any of these may follow one or more modifiers, each ending in `-`:

| Modifier | Spellings |
| --- | --- |
| Control | `Ctrl-`, `C-` |
| Alt (Option) | `Alt-`, `A-`, `M-`, `Meta-` |
| Shift | `S-`, `Shift-` |

Modifier names are case-insensitive, so `Shift-F11`, `shift-F11` and `S-F11` are the same key. The help overlay and error messages write Shift as `S-`.

Shift with a character is the uppercase character: `S-j` is `J`. `S-Tab` is `Shift-Tab`.

**Shift-F11.** Some terminals send it as `F23` (xterm, kitty, VS Code) or `F19` (Terminal.app). The default `step_out` keys include both, so a rebind that should still work there lists them too: `step_out = ["f", "S-F11", "F19", "F23"]`.

**Conflicts.** A key may do one thing. Binding an action to a key that is already another global key, or that a pane uses, is an error naming both:

```text
tui.keys: j is bound to both step_over and 'move' in Source, Variables, ...
```

If the key belongs to another action, rebind that action too to free it.

#### Theme: `[tui.theme]`

Each entry is `role = "color"`.

```toml
[tui.theme]
error = "light_red"
current_line = "blue"
```

| | Names |
| --- | --- |
| **Roles** | `normal`, `current_line`, `breakpoint`, `pending`, `disabled`, `error`, `warning`, `stderr`, `logpoint`, `focus`, `dim`, `selection`, `match`, `comment`, `string`, `keyword`, `number`, `lifetime` |
| **Colors** | `black`, `red`, `green`, `yellow`, `blue`, `magenta`, `cyan`, `gray`, `dark_gray`, `light_red`, `light_green`, `light_yellow`, `light_blue`, `light_magenta`, `light_cyan`, `white`, or `default` (the terminal's own color) |

A role keeps its bold, dim, reverse or underline. `NO_COLOR` and `--color never` still turn every color off.

#### Errors in `[tui]`

A `[tui]` table with any error (an unknown key, a bad value, a conflict) is not used at all: the TUI starts with its defaults, keeps the first error on the message line, and lists every error in its Console pane. An error in another table leaves `[tui]` in use.

### `[log]`

The log file. Logs never go to the terminal; `ferros find-logs` prints their directory. Default dated logs stay within 64 files and 128 MiB total (pruning the oldest unused files when a session starts), and each running session's log stays at or under 16 MiB.

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `log.level` | string: a level (`error`, `warn`, `info`, `debug`, `trace`) or `RUST_LOG`-style directives | `"info"` | `--log-level`, `RUST_LOG` | What is logged, for example `"info,ferros_core=trace"`. |
| `log.format` | `"pretty"` or `"json"` | `"pretty"` | `--log-format`, `FERROS_LOG_FORMAT` | The log file's format. |
| `log.file` | path | a new `YYYY-MM-DD-ferros-<pid>.log` under `~/.ferros` | `--log-file`, `FERROS_LOG_FILE` | One file to append every run's log to (also capped at 16 MiB per session when it is a regular file). |

### `[repl]`

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `repl.history` | path | `~/.ferros_history` | `FERROS_HISTORY` | The command history file, shared by the line REPL and the TUI's `:` line. |

### `[launch]`

Read by `ferros launch`, and by `ferros run` and `ferros test`, which launch what Cargo built. `attach`, `rpc` and `dap` do not read these.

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
| `session.signals` | table: signal = `"stop"` or `"pass"` | `SIGCHLD`, `SIGURG` and `SIGWINCH` pass, every other signal stops | `handle` | What a signal the program gets does: `stop` stops the program, `pass` delivers the signal without a stop. A signal is a name, with or without `SIG`, or a number; one you leave out keeps its default. See [Signals](/docs/processes/#signals). |

### `[values]`

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `values.max_depth` | whole number, 1 or more | `8` | none | How many levels of a value `print`, `locals`, `globals` and the value views show, the root included. |
| `values.max_elements` | whole number, 1 or more | `16` | none | How many children of an aggregate those show. |

`[session]` and `[values]` apply to every session except an editor's: `ferros dap` takes its settings from the editor's launch configuration.

### `[source]`

Read by every command that debugs a program, `ferros dap` included.

| Key | Type | Default | Overridden by | What it does |
| --- | --- | --- | --- | --- |
| `source.map` | table: start of a path = directory | empty | `--source-map`, the map Cargo writes beside the program | Where the source files are of a program built with replaced paths, such as Cargo's `trim-paths`. `"."` is the start of every relative path. |

The table is for every program you debug, so the map that Cargo writes beside a program goes over it: that one is about the program itself. An entry applies only to a source file that exists in its directory. See [Source files of a `trim-paths` build](/docs/object-files/#source-files-of-a-trim-paths-build).

## Not in the file

These apply to one run only, so they have flags but no config key:

- The program, its arguments, `--stdin`, `--cwd` and `--env`: what to debug and how to start it this time.
- `--batch`, `--command` and `--json`: a script or an automated client for one run.
- `ferros dap --port`: serves one client on a chosen port, for debugging the adapter.
- `FERROS_RECORD_TRACE`: records one session's backend traffic to a trace file for a bug report. A setting in the file would overwrite that trace on every run.
