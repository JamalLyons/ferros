---
name: ferros-debug
description: Debug a Rust program on an Apple Silicon Mac with the ferros debugger, reading breakpoints, locals, backtraces and panics from the live process as JSON. Use when a Rust bug on macOS needs runtime state (a wrong value, a panic, a hang) that reading code, prints and tests have not explained.
license: Apache-2.0
compatibility: macOS on Apple Silicon (arm64) only. Needs the ferros CLI on PATH (brew install jamallyons/tap/ferros) and a Rust binary with debug info, such as a cargo dev-profile build.
metadata:
  homepage: https://ferros.jamallyons.com/docs/agents/
---

# Debug Rust with ferros

Ferros is a Rust debugger for macOS on Apple Silicon. Every command below runs non-interactively and prints one JSON object per line, so you can run it from a shell tool and read the result. If the `ferros-mcp` tools are available to you, they take the same commands and arguments; their resume tools return the stopped line's values and the locals without being asked.

## Before the first session

1. `uname -sm` must print `Darwin arm64`. On Linux, Windows or an Intel Mac, ferros does not run: stop and debug another way.
2. `ferros --version` must print a version. If it is missing, install it with `brew install jamallyons/tap/ferros` (ask the user before installing).
3. Build the program with debug info: `cargo build` (the dev profile has it). A release build needs `[profile.release] debug = true`.

## Read a stop in one call: `--show` and `--view agent`

Every resume (`continue`, `next`, `step`, `finish`) takes `--show operands,locals,bt:<n>` and `--view agent`. The response is then one compact record that already holds what you would ask for next, so do not follow a stop with separate `locals` and `bt` calls:

```sh
ferros launch --json -c 'break my_crate::parse' -c 'continue --show operands,locals,bt:8 --view agent' -c quit ./target/debug/my_app -- arg1 arg2
```

```json
{"reason":"breakpoint","breakpoint_id":1,"function":"scenarios::run_vec_invariant","at":"src/main.rs:95","source_line":"black_box((idx, running_sum, window_max, violations));","stop":11,"operands":{"idx":"4","running_sum":"125","window_max":"45","violations":"0"},"locals":[{"name":"running_sum","value":"125","type":"i64"},{"name":"items","value":"[5, 15, 25, 35, 45, 55, 65, 75, 85, 95, 105, 115, 125, 135, 145, 155] (len: 16, capacity: 16)","type":"Vec<i64>","h":"11.1"}],"hidden":["iter"]}
```

- `operands`: the variables and paths on the stopped line, with their values. Often this is the whole answer.
- `locals`: `{"name", "value", "type", "h"}` rows, the ones named on the stopped line first. `h` is a handle for a value with children: `expand_value <h> <start> <count>` pages them while the program stays at that stop (`stale_handle` after it moves). `hidden` names compiler-made locals that were left out.
- `bt:<n>`: `frames` lists at most `n` of the program's own frames (`{"index", "function", "at"}`, at their full-stack index so `frame <index>` selects one), and `bt_hidden` counts the standard-library and unknown frames left out.
- `function` drops your crate's prefix, `at` is `file:line`. `--full` keeps addresses, `pc` and `thread_id`.
- `-c` runs one command; repeat it. The session ends after the last one, and `quit` kills the program. Arguments for the program go after `--`.
- `break` takes a function path (`my_crate::module::func`), `file:line` (`src/parse.rs:42`), or either with `if <path> <op> <literal>` and `hits <op> <n>`. A breakpoint response whose `data.sites` is empty and whose `data.pending` is a string did not resolve: fix the function path or file name before continuing, or the program runs to the end.
- At a stop, `print <path>` (`print config.items[0]`, `print *node`), `bt --user`, `frame <n>`, `next`, `step` and `finish` work as usual.

Output: a `launched` event, then one `response` or `error` line per command, with the program's stdout and stderr as `output` events in between. `data.reason` is `breakpoint`, `watchpoint`, `panic`, `single_step`, `signal`, `fault`, `interrupted`, `exited`, `killed` or `other`. After an `exited` or `killed` stop, remaining commands that need a live process are skipped together with one `not_attached` error (`error.detail.skipped`). The exit status is 0 when every command succeeded and 1 otherwise.

## Recipe: find where a panic happens

```sh
ferros launch --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit ./target/debug/my_app
```

The stop has `"reason":"panic"` and the panic message in `detail`. `function` and `at` name the first frame in your code, which is selected, so `locals` are the values that caused it, and `frames` is the call chain that led there.

## Recipe: step through a function (`--delta` and `pin`)

When stepping line by line, pass `--delta --view agent` on every resume, starting with the one that reaches the function. Each stop then lists only what changed since the previous stop in that frame:

```sh
ferros launch --json -c 'break src/main.rs:262' -c 'continue --delta --view agent' -c 'pin threshold' -c 'next --delta --view agent' -c 'next --delta --view agent' -c quit ./target/debug/my_app
```

```json
{"reason":"single_step","line":264,"source_line":"checksum = checksum.wrapping_add(1);","stop":20,"base":12,"changed":{"step_count":"0->1"},"same":["acc","delta","threshold","checksum","phase"],"pins":[{"path":"threshold","value":"250"}]}
```

- `changed` maps each path to `"<old>-><new>"`, or to `{"old", "new", "h"}` for a value with children (a struct field shows as `var.field`); `new` and `gone` list variables that entered or left scope; `same` names the ones that did not change, so a value that should have changed and did not is visible. `line` replaces `at` while the file is the same.
- The first stop in a frame has no base: it returns full `locals` with `"delta_fallback":"first_stop"`. Other fallbacks (`thread_switched`, `restarted`, `base_mismatch`, `missing_cfa`, `explicit_full`) also return full `locals` and name the reason. `--full` forces full output once.
- `pin <path>` reports that path on every stop, in `pins`, even when unchanged; `unpin <id | path>` removes it and `pins` lists them. A pin out of scope reads `<unavailable: not in scope>`.

## Recipe: async code and Tokio tasks

```sh
ferros launch --json -c 'break my_crate::handler' -c continue -c tasks -c 'bt --async' -c 'task 3' -c locals -c quit ./target/debug/my_app
```

- `tasks` lists live Tokio 1.x tasks: `id`, `state` (`running`, `scheduled`, `idle`, `complete`), the `thread_id` polling a running task, and the `future` it is in. `runtime` is null with a `diagnostic` when no Tokio runtime is found; that is not an error.
- `task <id>` selects a task, parked or running; `bt`, `frame`, `up`, `down`, `locals` and `print` then read its `.await` chain and the locals saved at its suspension point.
- `bt --async [id]` prints a task's logical call chain, innermost `.await` first, without changing the selection.
- `next`, `step` and `finish` are await-aware: `next` over an `.await` stops on the next line of the same `async fn` when that task runs again, even on another worker thread. Only a task running on an OS thread can be stepped; for a parked task, set a breakpoint inside it.
- Task names are always null (Tokio does not keep them); `spawn_location` is filled only when the program is built with `--cfg tokio_unstable`.

## Recipe: debug a failing test

```sh
ferros test --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit test_name
```

`ferros test` runs `cargo test --no-run`, launches the test binary with `test_name --nocapture`, and with several test binaries prints the `--lib` / `--bin` / `--test` flag that picks each. `catch panic` stops at a failing `assert!` with the assertion message in `detail`; use `break` instead to stop earlier. Without `ferros test`, find the binary yourself:

```sh
cargo test --no-run --message-format=json | jq -r 'select(.executable != null) | .target.name + " " + .executable'
ferros launch --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit <test-binary> -- test_name
```

## Recipe: a live session across separate shell calls

`ferros rpc launch` keeps one session open and takes one JSON-RPC 2.0 request per line. To drive it from separate shell calls, feed it from a file:

```sh
: > target/ferros.in
nohup sh -c 'tail -f target/ferros.in | ferros rpc launch ./target/debug/my_app > target/ferros.out 2>&1' >/dev/null 2>&1 &
echo '{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"src/main.rs:42"}}' >> target/ferros.in
echo '{"jsonrpc":"2.0","id":2,"method":"continue","params":{"show":["operands","locals","bt:8"],"view":"agent"}}' >> target/ferros.in
tail -n 5 target/ferros.out
```

- `continue`, `next`, `step` and `finish` answer at once with `"state":"running"`; the stop arrives later as an `event/stopped` (or `event/exited`) line, carrying the `show` parts in the agent view.
- Resume params: `"show": ["operands", "locals", "bt:8"]`, `"view": "agent"`, `"delta": true`, `"base": <n>`, `"full": true`.
- For a hang, `continue`, wait, then send `{"jsonrpc":"2.0","id":3,"method":"interrupt"}`: its response is the stop. Then `tasks`, `threads` and `bt --user`.
- `params` takes `args`, the text you would type after the command, or structured fields (`{"file":"src/main.rs","line":42}`, `{"path":"config.items"}`).
- End it with `{"jsonrpc":"2.0","id":99,"method":"quit"}` and then `echo >> target/ferros.in`, which lets `tail` exit.

To inspect a process that is already running, use `ferros attach --json -c 'bt --user' -c quit <pid>`; `quit` detaches and leaves it running.

## Errors

An error line has `error.code` (stable), `error.message` (says what went wrong) and, for common codes, `error.detail.remedy` (the next step in plain words). In `ferros rpc` the same code and detail are in `error.data.code` and `error.data.detail`. Every code is listed at https://ferros.jamallyons.com/docs/error-codes/.

| `code` | Meaning and what to do |
| --- | --- |
| `permission_denied` | macOS refused debugger access. Run `ferros report` and apply its `fix:` lines. A Homebrew install is already signed; a binary built from source needs `just sign-debugger <path>` in the ferros repo. Never use `sudo`. |
| `not_found` | The program or pid does not exist. Check the path (relative to the current directory) and that `cargo build` ran. |
| `source_lookup` | The file or line has no code. Use a line inside a function body, or break on the function name. |
| `invalid_argument` | A bad command argument, or `print` named a variable not in the selected frame. Run `locals` to see the names, or `frame <n>` first. |
| `no_debug_info` | The binary has no debug info. Rebuild with the dev profile or `debug = true`. |
| `not_stopped` | The command needs a stopped program. Send `interrupt` or wait for `event/stopped`. |
| `not_attached` | The program already exited (look for an `exited` stop). Launch it again. |
| `stale_handle` | A value handle (`h`, `children_handle`) or frame from an earlier stop. Use the handles from the latest stop, or run `locals` again. |
| `backend_unsupported` | Not supported on this platform. Debug another way. |
| `internal_error` | A ferros bug. Tell the user and include `ferros report` output. |

`ferros report --json` prints the signing, entitlement and Developer Mode checks as JSON. If macOS shows a **Developer Tools Access** prompt on the first session, ask the user to approve it.

## Limits

No expression evaluation (`print` and conditions read values; they cannot call functions or do arithmetic), task discovery for Tokio 1.x only (not `async-std` or `smol`), no Linux, Windows or Intel Macs. Command reference: https://ferros.jamallyons.com/docs/cli/
