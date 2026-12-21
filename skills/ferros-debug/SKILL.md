---
name: ferros-debug
description: Debug a Rust program on an Apple Silicon Mac with the ferros debugger, reading breakpoints, locals, backtraces and panics from the live process as JSON. Use when a Rust bug on macOS needs runtime state (a wrong value, a panic, a hang) that reading code, prints and tests have not explained.
license: Apache-2.0
compatibility: macOS on Apple Silicon (arm64) only. Needs the ferros CLI on PATH (brew install jamallyons/tap/ferros) and a Rust binary with debug info, such as a cargo dev-profile build.
metadata:
  homepage: https://ferros.jamallyons.com/docs/agents/
---

# Debug Rust with ferros

Ferros is a Rust debugger for macOS on Apple Silicon. Every command below runs non-interactively and prints one JSON object per line, so you can run it from a shell tool and read the result.

## Before the first session

1. `uname -sm` must print `Darwin arm64`. On Linux, Windows or an Intel Mac, ferros does not run: stop and debug another way.
2. `ferros --version` must print a version. If it is missing, install it with `brew install jamallyons/tap/ferros` (ask the user before installing).
3. Build the program with debug info: `cargo build` (the dev profile has it). A release build needs `[profile.release] debug = true`.

## Recipe: check an invariant in a loop or hot path

The cheapest investigation ferros offers is a conditional breakpoint used as an invariant check. Instead of stopping on every iteration and dumping `locals`, negate the invariant you expect to hold (`break <file:line> if <path> <op> <literal>`) so ferros stops only on the bad item, in one call:

```sh
ferros launch --json -c 'break src/main.rs:95 if running_sum < 0' -c continue -c locals -c quit ./target/debug/my_app
```

- `<path>` is any `print` path (`idx`, `item.len`, `map["key"]`, `*ptr`); `<op>` is `==`, `!=`, `<`, `<=`, `>` or `>=`; `<literal>` is an integer (decimal, `-42`, `0xff`), `true`, `false`, `'c'` or `"text"` (compares against `String` and `&str`).
- No arithmetic or function calls (`a + b == 10` does not parse): test a variable or field against a constant, or move the break one line down where the result is in a local.
- Combine with `hits >= <n>`, `hits == <n>` or `hits % <n>` when the invariant only applies after warm-up (`break src/main.rs:95 hits >= 100 if running_sum < 0`).
- If `<path>` cannot be evaluated at a hit (for example, optimized out), ferros stops anyway and explains why in `data.detail`.

## Recipe: stop at a function or line and read state

```sh
ferros launch --json -c 'break my_crate::parse' -c continue -c locals -c 'bt 8' -c quit ./target/debug/my_app -- arg1 arg2
```

- `-c` runs one command; repeat it. The session ends after the last one, and `quit` kills the program.
- `break` takes a function path (`my_crate::module::func`), `file:line` (`src/parse.rs:42`), or either with `if <path> <op> <literal>` and `hits <op> <n>`.
- After `continue` stops, use `locals`, `print <path>` (`print config.items[0]`, `print *node`), `bt [n]`, `frame <n>` then `locals`, `next`, `step`, `finish`.
- Arguments for the program go after `--`.

Output: a `launched` event, then one `response` or `error` line per command, with the program's stdout and stderr as `output` events in between. A resume command's response has `"type":"stop"`: read `data.reason` (`breakpoint`, `watchpoint`, `panic`, `single_step`, `signal`, `fault`, `interrupted`, `exited`, `killed`, `other`), `data.location` and `data.source_line`. After an `exited` or `killed` stop, remaining commands that need a live process are skipped together with one `not_attached` error (`error.detail.skipped`). The exit status is 0 when every command succeeded and 1 otherwise.

A breakpoint response whose `data.sites` is empty and whose `data.pending` is a string did not resolve: fix the function path or file name before continuing, or the program runs to the end.

## Recipe: inspect maps and large collections without flooding context

Look up a known `HashMap` or `BTreeMap` key directly with `print`, instead of expanding the map:

```sh
ferros launch --json -c 'break src/cache.rs:112' -c continue -c 'print map["key_1500"]' -c quit ./target/debug/my_app
```

- Keys can be `"text"` (matches `String` and `&str` keys), integers (including negative signed keys), `true`, `false` or `'c'`. Chain further paths after the lookup (`print users["ada"].roles[0]`).

When you must inspect children of a struct, `Vec`, slice or map by handle (`children_handle` from `locals` or `print`, or `h` such as `"3.1"` in `--view agent`), **never run a bare `expand_value <handle>`**—always pass explicit `start` and `count` to page through only the slice you need:

```sh
ferros launch --json -c 'break src/cache.rs:112' -c continue -c 'print map' -c 'expand_value 1 0 8' -c 'expand_value 1 8 8' -c quit ./target/debug/my_app
```

- The `value_children` response carries `data.start`, `data.total` and `data.children` (`count` is at most 4096; omitted `count` defaults to 16). Keep `count` small when reading JSON into your context, or scan pages in a shell loop with `jq` (below) so only the matching entry prints.

## Recipe: find where a panic happens

```sh
ferros launch --json -c 'catch panic' -c continue -c 'bt 12' -c locals -c quit ./target/debug/my_app
```

The stop has `"reason":"panic"`, its `location` is the first frame in your code, and that frame is selected, so `locals` shows the values that caused it. The panic message is in `data.detail`, or, when that is null, in an `output` event on stderr.

## Recipe: debug a failing test

```sh
ferros test --json -c 'catch panic' -c continue -c locals -c quit test_name
```

`ferros test` runs `cargo test --no-run`, launches the test binary with `test_name --nocapture`, and with several test binaries prints the `--lib` / `--bin` / `--test` flag that picks each. Without it, find the binary yourself:

```sh
cargo test --no-run --message-format=json | jq -r 'select(.executable != null) | .target.name + " " + .executable'
ferros launch --json -c 'catch panic' -c continue -c locals -c quit <test-binary> -- test_name
```

The first command prints each test target's name and binary path; `-- test_name` runs only that test. `catch panic` stops at a failing `assert!` with the assertion message in `data.detail`; use `break` instead to stop earlier.

## Recipe: async code and Tokio tasks

```sh
ferros launch --json -c 'break my_crate::handler' -c continue -c tasks -c 'bt --async' -c 'task 3' -c locals -c quit ./target/debug/my_app
```

- `tasks` lists live Tokio 1.x tasks: `id`, `state` (`running`, `scheduled`, `idle`, `complete`), the `thread_id` polling a running task, and the `future` it is in. `runtime` is null with a `diagnostic` when no Tokio runtime is found; that is not an error.
- `task <id>` selects a task, parked or running; `bt`, `frame`, `up`, `down`, `locals` and `print` then read its `.await` chain and the locals saved at its suspension point.
- A stuck or hung program: `tasks --chains` groups tasks by identical await chain (ids, state, your `.await` as `file:line`) in one call; then `bt --async <id>` or `task <id>` for the odd one out.
- `bt --async [id]` prints a task's logical call chain, innermost `.await` first, without changing the selection.
- `next`, `step` and `finish` are await-aware: `next` over an `.await` stops on the next line of the same `async fn` when that task runs again, even on another worker thread. Only a task running on an OS thread can be stepped; for a parked task, set a breakpoint inside it.
- Task names are always null (Tokio does not keep them); `spawn_location` is filled only when the program is built with `--cfg tokio_unstable`.

## Recipe: scripted `ferros rpc` loop (`sh` + `jq`) that prints only the answer

When a question needs dynamic follow-ups across one session—such as scanning `expand_value` pages until an entry matches, or walking every Tokio task—drive `ferros rpc launch` over two named pipes in `sh` and filter with `jq` so only the answer is printed to stdout:

```sh
sh -c '
set -eu
dir=$(mktemp -d "${TMPDIR:-/tmp}/ferros-rpc.XXXXXX")
mkfifo "$dir/in" "$dir/out"
trap '\''rm -rf "$dir"'\'' EXIT
prog=$1; shift
ferros rpc launch "$prog" -- "$@" <"$dir/in" >"$dir/out" &
rpc=$!
exec 3>"$dir/in" 4<"$dir/out"
id=0
req() {
  id=$((id + 1))
  printf '\''{"jsonrpc":"2.0","id":%d,"method":"%s","params":%s}\n'\'' "$id" "$1" "${2:-"{}"}" >&3
  while IFS= read -r line <&4; do
    case "$line" in *"\"id\":$id,"*|*"\"id\":$id}"*) printf "%s\n" "$line"; return ;; esac
  done
}
wait_stop() {
  while IFS= read -r line <&4; do
    case "$line" in
      *"\"method\":\"event/stopped\""*) return 0 ;;
      *"\"method\":\"event/exited\""*) return 1 ;;
    esac
  done
}
req break '\''{"file":"src/cache.rs","line":112}'\'' >/dev/null
req continue >/dev/null
wait_stop
h=$(req print '\''{"path":"map"}'\'' | jq -r ".result.data.variable.children_handle")
start=0
while :; do
  page=$(req expand_value "{\"handle\":$h,\"start\":$start,\"count\":256}")
  hit=$(printf "%s\n" "$page" | jq -r '\''.result.data.children[] | select(.value == "-1") | "\(.name) = \(.value)"'\'')
  if [ -n "$hit" ]; then
    printf "%s\n" "$hit"
    break
  fi
  n=$(printf "%s\n" "$page" | jq ".result.data.children | length")
  total=$(printf "%s\n" "$page" | jq ".result.data.total")
  start=$((start + n))
  [ "$n" -eq 0 ] || [ "$start" -ge "$total" ] && break
done
req quit >/dev/null
exec 3>&- 4<&-
wait "$rpc"
' _ ./target/debug/my_app
```

- Every raw JSON-RPC response and intermediate page stays inside shell variables; your context receives only the matched line (`"key_1500" = -1`).

## Recipe: a live session across separate shell calls (hangs, step-by-step)

`ferros rpc launch` keeps one session open and takes one JSON-RPC 2.0 request per line. To drive it from separate shell calls, feed it from a file:

```sh
: > /tmp/ferros.in
nohup sh -c 'tail -f /tmp/ferros.in | ferros rpc launch ./target/debug/my_app > /tmp/ferros.out 2>&1' >/dev/null 2>&1 &
echo '{"jsonrpc":"2.0","id":1,"method":"break","params":{"args":"src/main.rs:42"}}' >> /tmp/ferros.in
echo '{"jsonrpc":"2.0","id":2,"method":"continue"}' >> /tmp/ferros.in
cat /tmp/ferros.out
```

- `continue`, `next`, `step` and `finish` answer at once with `"state":"running"`; the stop arrives later as an `event/stopped` (or `event/exited`) line.
- For a hang, `continue`, wait, then send `{"jsonrpc":"2.0","id":3,"method":"interrupt"}`: its response is the stop. Then `threads` and `bt`.
- `params` takes `args`, the text you would type after the command, or structured fields (`{"file":"src/main.rs","line":42}`, `{"path":"config.items"}`).
- End it with `{"jsonrpc":"2.0","id":99,"method":"quit"}` and then `echo >> /tmp/ferros.in`, which lets `tail` exit.

To inspect a process that is already running, use `ferros attach --json -c 'bt' -c quit <pid>`; `quit` detaches and leaves it running.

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
| `stale_handle` | A value or frame handle from an earlier stop. Run `locals` or `bt` again. |
| `backend_unsupported` | Not supported on this platform. Debug another way. |
| `internal_error` | A ferros bug. Tell the user and include `ferros report` output. |

`ferros report --json` prints the signing, entitlement and Developer Mode checks as JSON. If macOS shows a **Developer Tools Access** prompt on the first session, ask the user to approve it.

## Limits

No expression evaluation (`print` reads values, it cannot call functions or do arithmetic), task discovery for Tokio 1.x only (not `async-std` or `smol`), no Linux, Windows or Intel Macs. Command reference: https://ferros.jamallyons.com/docs/cli/
