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

Output: a `launched` event, then one `response` or `error` line per command, with the program's stdout and stderr as `output` events in between. `data.reason` is `breakpoint`, `watchpoint`, `panic`, `error_propagated` (with `catch err on`), `single_step`, `signal`, `fault`, `interrupted`, `exited`, `killed` or `other`. A `fault` has the address the program could not access in `fault_address` (`pc` is the code that tried), and `stack_overflow: true` when the thread ran out of stack; `signal_name` names a `signal`. A newer ferros may send others: only `exited` and `killed` mean the program ended. After an `exited` or `killed` stop, remaining commands that need a live process (`catch err chains` does not) are skipped together with one `not_attached` error (`error.detail.skipped`). The exit status is 0 when every command succeeded and 1 otherwise.

Then pick the recipe that fits the question, so you do not stop or print once per item:

- Which entries of a big `Vec` or map are wrong? `query <path> | where <op> <literal>`.
- Where does an `Err` come from? `catch err record`, then `catch err chains`.
- When does a value go wrong over many iterations? A logpoint with `collect`, or `break ... if` on the bad value.
- Which step changes a variable it should not? `--delta` on every resume.
- What is a hang waiting for? `tasks --chains` (Tokio), or `threads` and `bt --user`.

## Recipe: find where a panic happens

```sh
ferros launch --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit ./target/debug/my_app
```

The stop has `"reason":"panic"` and the panic message in `detail`. `function` and `at` name the first frame in your code, which is selected, so `locals` are the values that caused it, and `frames` is the call chain that led there.

## Recipe: find where an `Err` comes from

Needs ferros 0.1.1 or newer; an older one answers `usage: catch [panic [on|off]]`.

```sh
ferros launch --json -c 'catch err record' -c continue -c 'catch err chains' ./target/debug/my_app
```

Works for `ferros test` too. Nothing stops; the last command answers after the program has exited. Each entry of `data.chains` is one error on its way up through `?`, the newest chain last:

- `error_chain[0].frames[0]` is the first `?` known to have passed it on, with that function's variables in `locals`; the frames after it are its callers. Where a `?` converted the error, a new entry starts.
- The error can have begun further in: after a `match`, or in optimized code, it goes on as a new chain. Read the chains before it, then set a breakpoint in the first function.
- `catch err chains 20` shows more than the last 5; `total` counts all. A run records 256 passes through `?` at most, one for each function an error goes through. `catch err record` after `off` or `on` discards what was recorded.
- An empty list does not mean that there was no error: read `empty_reason` and `notices`. `return Err(..)`, a `match` that returns the error, `?` on an `Option` and a `?` that the compiler removed are not seen. For those, `break` on the function that returns the error.
- To stop instead, use `catch err on`: each `continue` stops with `"reason":"error_propagated"`, the error in `detail` (agent view) or `error.value`, and the function with the `?` selected. It also stops for errors that are handled later, and several times at one line when a library's own `?` passed the error on.

## Recipe: check an invariant in a loop or hot path

Do not stop on every iteration. Negate the invariant you expect to hold, so ferros stops only on the bad item:

```sh
ferros launch --json -c 'break src/main.rs:95 if running_sum < 0' -c 'continue --show operands,locals --view agent' -c quit ./target/debug/my_app
```

- `<path>` is any `print` path (`idx`, `item.len`, `map["key"]`, `*ptr`); `<op>` is `==`, `!=`, `<`, `<=`, `>` or `>=`; `<literal>` is an integer (decimal, `-42`, `0xff`), `true`, `false`, `'c'` or `"text"` (compares against `String` and `&str`).
- No arithmetic or function calls (`a + b == 10` does not parse): test a variable or field against a constant, or move the break one line down where the result is in a local.
- Combine with `hits >= <n>`, `hits == <n>` or `hits % <n>` when the invariant only applies after warm-up (`break src/main.rs:95 hits >= 100 if running_sum < 0`).
- If `<path>` cannot be evaluated at a hit (for example, optimized out), ferros stops anyway and explains why in `detail`.

## Recipe: see how values evolve without stopping (`collect`)

When you need the history of a value across many hits rather than one bad hit, make the breakpoint a logpoint with `collect`. The program does not stop at it; at the next stop or exit ferros sends one `log_report` event that sums up every hit:

```sh
ferros launch --json -c 'break src/main.rs:95 log sum={running_sum} max={window_max} collect where running_sum > 600' -c continue -c quit ./target/debug/my_app
```

```json
{"version":1,"kind":"event","event":"log_report","data":{"breakpoint_id":1,"hits":16,"series":[{"path":"running_sum","first":"5","last":"1280","distinct":16,"runs":[{"value":"5","count":1},{"value":"20","count":1}]}],"samples":[{"hit":11,"thread_id":6147,"text":"sum=605 max=105"}]}}
```

- `hits` counts the hits since the previous stop. Each `{path}` in the message gets a `series`: `first`, `last`, the `distinct` count (counting stops at 32 and sets `distinct_capped`) and run-length `runs` of its values. A repeated value is one run, so a stuck counter shows as one long run; past 32 runs the list is left empty.
- `where <cond>` (same syntax as `if`) keeps the message of up to 32 matching hits as `samples` (`samples_dropped` counts the rest).
- No per-hit `log` events are sent, so a loop of thousands of hits costs one line.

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

## Recipe: questions about a large collection (`query`)

Do not expand a big `Vec` or map to search it. `query <path> | <stage> | ...` runs the search in the debugger and returns only the answer:

```sh
ferros launch --json -c 'break src/cache.rs:112' -c continue -c 'query map | len' -c 'query map | where < 0' -c 'query results | where is Err' -c quit ./target/debug/my_app
```

| Stage | Result |
| --- | --- |
| `len`, `count` | How many elements |
| `keys` | Map keys, field names, or `[n]` for a sequence |
| `first n`, `slice a..b` | Elements by position |
| `map <rel>` | Each element's value at a relative path, such as `.name` or `[0]` |
| `where <rel> <op> <literal>` | Elements that compare true (`where < 0` tests the element itself, `where .id == 3` a field) |
| `where <rel> is <Variant>` | Elements holding that enum variant (`where is Err`, `where .state is Failed`) |
| `min`, `max` | The least or greatest integer, bool, char or string element |
| `variants` | How many elements hold each enum variant |

- Stages chain: `query items | where > 100 | len`. A query only reads memory: no function calls, no arithmetic.
- The reply is a `query` payload: `answer.kind` (`count`, `nodes`, `extreme`, ...) with the matches, plus `visited` and `total`. A matched node's `children_handle` works with `expand_value`.
- A walk stops at 100,000 elements, 16 MiB read or 250 ms; the reply then says which budget it hit and where to resume (`query <...> --start <n>`).
- For one known key, `print map["key"]` is shorter (keys: `"text"`, integers, `true`, `false`, `'c'`; chain paths after it: `print users["ada"].roles[0]`).
- When you do need a value's children, never run a bare `expand_value <handle>`: pass `start` and `count` (`expand_value 11.1 0 8`, then `expand_value 11.1 8 8`). `count` defaults to 16 and is at most 4096.

## Recipe: a hang, or async code and Tokio tasks

```sh
ferros launch --json -c 'break my_crate::handler' -c continue -c 'tasks --chains' -c 'bt --async 6' -c quit ./target/debug/my_app
```

```json
{"version":1,"kind":"response","id":null,"command":"tasks","type":"async_task_chains","data":{"runtime":"tokio","groups":[{"ids":[1,2,3,4,5],"state":"idle","function":"my_app::worker_inner","at":"src/main.rs:123","root":"my_app::worker_outer"},{"ids":[6],"state":"idle","function":"my_app::await_lost_reply","at":"src/main.rs:139","root":"my_app::stuck_request"}],"stop":3}}
```

- `tasks --chains` groups the live Tokio tasks (1.23 or newer) by identical state and await chain: each group's `ids`, `state`, the innermost `.await` in your code (`function`, `at`) and the `root` future. In a hang, the small group that differs from the rest is usually the stuck one. `runtime` is null with a `diagnostic` when no Tokio runtime is found; that is not an error.
- `bt --async <id>` prints that task's logical call chain, innermost `.await` first, without changing the selection. `task <id>` selects it, after which `bt`, `frame`, `locals` and `print` read its suspended state.
- `tasks` without `--chains` lists every task (`id`, `state`, `thread_id`, `future`). Task names are always null (Tokio does not keep them); `spawn_location` is filled only when the program is built with `--cfg tokio_unstable`.
- `next`, `step` and `finish` are await-aware: `next` over an `.await` stops on the next line of the same `async fn` when that task runs again, even on another worker thread. Only a task running on an OS thread can be stepped; for a parked task, set a breakpoint inside it.
- For a hang without a known breakpoint, use the live session below: `continue`, wait, `interrupt`, then `tasks --chains` or `threads` and `bt --user`.

## Recipe: debug a failing test

```sh
ferros test --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit test_name
```

`ferros test` runs `cargo test --no-run`, picks the test binary that has `test_name` (a `note:` on stderr says which), and launches it with `test_name --nocapture`. When no binary or several have a match, the error lists a command for each, with its `--lib` / `--bin` / `--test` flag; one with `--package` can build other features, as the error then says (in ferros 0.1.0 and older: always, when there are several test binaries). `catch panic` stops at a failing `assert!` with the assertion message in `detail`; use `break` instead to stop earlier. Without `ferros test`, find the binary yourself:

```sh
cargo test --no-run --message-format=json | jq -r 'select(.executable != null) | .target.name + " " + .executable'
ferros launch --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit <test-binary> -- test_name
```

## Recipe: a live session across separate shell calls

`ferros rpc launch` keeps one session open and takes one JSON-RPC 2.0 request per line. To drive it from separate shell calls, feed it from a file in the project's `target/` (give a second session in the same project its own file names):

```sh
: > target/ferros.in
nohup sh -c 'tail -f target/ferros.in | ferros rpc launch ./target/debug/my_app > target/ferros.out 2>&1' >/dev/null 2>&1 &
echo '{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"src/main.rs:42"}}' >> target/ferros.in
echo '{"jsonrpc":"2.0","id":2,"method":"continue","params":{"show":["operands","locals","bt:8"],"view":"agent"}}' >> target/ferros.in
tail -n 5 target/ferros.out
```

- `continue`, `next`, `step` and `finish` answer at once with `"state":"running"`; the stop arrives later as an `event/stopped` (or `event/exited`) line, carrying the `show` parts in the agent view.
- Resume params: `"show": ["operands", "locals", "bt:8"]`, `"view": "agent"`, `"delta": true`, `"base": <n>`, `"full": true`. `query` takes `{"query": "map | where < 0"}`; `tasks` takes `{"chains": true}`; `break` takes `{"args": "src/main.rs:95 log x={x} collect"}`, and a collected logpoint's summary arrives as `event/log_report`.
- For a hang, `continue`, wait, then send `{"jsonrpc":"2.0","id":3,"method":"interrupt"}`: its response is the stop. Then `tasks --chains`, `threads` and `bt --user`.
- `params` takes `args`, the text you would type after the command, or structured fields (`{"file":"src/main.rs","line":42}`, `{"path":"config.items"}`).
- End it with `{"jsonrpc":"2.0","id":99,"method":"quit"}` and then `echo >> target/ferros.in`, which lets `tail` exit.

To inspect a process that is already running, use `ferros attach --json -c 'bt --user' -c quit <pid>`; `quit` detaches and leaves it running.

## Errors

An error line has `error.code` (stable), `error.message` (says what went wrong) and, for common codes, `error.detail.remedy` (the next step in plain words). In `ferros rpc` the same code and detail are in `error.data.code` and `error.data.detail`. Every code is listed at https://ferros.jamallyons.com/docs/error-codes/.

| `code` | Meaning and what to do |
| --- | --- |
| `permission_denied` | macOS refused debugger access. If the message says the process belongs to another user, stop: only that user can debug it. Otherwise run `ferros report` and apply its `fix:` lines. A Homebrew install is already signed; a binary built from source needs `just sign-debugger <path>` in the ferros repo. Never use `sudo`. |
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

No expression evaluation (`print`, `query` and conditions read values; they cannot call functions or do arithmetic), task discovery for Tokio 1.23 or newer only (not `async-std` or `smol`), no Linux, Windows or Intel Macs. Command reference: https://ferros.jamallyons.com/docs/cli/
