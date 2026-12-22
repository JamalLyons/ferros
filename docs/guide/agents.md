---
title: Coding agents
description: Let a coding agent debug Rust with ferros, with the ferros-mcp server, the ferros-debug skill or an AGENTS.md snippet to paste into your project.
---

A coding agent can run Ferros the same way a script does: `--json` prints one JSON object per line, and `ferros rpc` keeps a session open over JSON-RPC 2.0. An agent only reaches for a tool it knows about, so give it one of these.

![A terminal running ferros launch with --json on the shipyard demo, filtered with jq. It prints two objects: the stop, with reason panic and the message order 1042: quantity must be positive, got -3; and the value of order.items[2], an Item with qty -3.](./images/agent-json.webp)

## The MCP server

`ferros-mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server over stdio. The Homebrew formula installs it beside `ferros`, so after `brew install jamallyons/tap/ferros` you only register it with your client. For Claude Code:

```sh
claude mcp add ferros -- /opt/homebrew/bin/ferros-mcp
```

For a client configured with `mcpServers` JSON:

```json
{"mcpServers": {"ferros": {"command": "/opt/homebrew/bin/ferros-mcp"}}}
```

Its tools follow the order of a debugging session:

| To | Tools |
| --- | --- |
| Start | `launch`, `attach` |
| Choose where to stop | `break` |
| Resume | `continue`, `step_over`, `step_into`, `step_out` |
| Look at the stop | `backtrace`, `locals`, `print` |
| Handle a program that keeps running | `wait`, `interrupt` |
| Run any other Ferros command | `command` |
| End the session | `quit` |

A resume tool returns the stop it leads to, so one call answers "where did it stop".

Each session runs `ferros rpc` underneath. The signed `ferros` binary does the debugging, and `ferros-mcp` needs no entitlement of its own.

> **Newer than `0.1.0-beta.2`.** These came after the current release. Until the next one they need a build [from source](/docs/installation/#build-from-source):
>
> - the `expand_value`, `tasks` and `query` tools;
> - the `show`, `view`, `delta`, `base` and `full` arguments;
> - `--show`, `--delta`, `--base`, `--view agent` and `pin`/`unpin`/`pins` on the command line.
>
> In `0.1.0-beta.2`, reach expanded values and tasks through the `command` tool.

The server runs the `ferros` next to it, or the one on your `PATH` if there is none. To use another one, pass `--ferros <path>` or set `FERROS_BIN`.

Tool results are the same payloads `ferros rpc` returns. When Ferros reports an error, the result sets `isError` and keeps the error's `code` and `detail.remedy`. The [crate README](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-mcp/README.md) lists every tool's arguments.

## The ferros-debug skill

[`skills/ferros-debug/SKILL.md`](https://github.com/JamalLyons/ferros/blob/trunk/skills/ferros-debug/SKILL.md) is an [Agent Skill](https://agentskills.io): recipes for invariant breakpoints, map lookups and paged expansion, panics, failing tests, scripted `ferros rpc` loops, live sessions and attaching, and what each error code means. Copy the `ferros-debug` folder into your agent's skills folder (for Claude Code, `.claude/skills/` in your project or `~/.claude/skills/`):

```sh
git clone --depth 1 https://github.com/JamalLyons/ferros /tmp/ferros-src
mkdir -p .claude/skills
cp -R /tmp/ferros-src/skills/ferros-debug .claude/skills/
```

## AGENTS.md snippet

For an agent without skills, paste this into your project's `AGENTS.md` or `CLAUDE.md`:

````markdown
## Debugging with ferros
On this Mac (Apple Silicon), when a Rust bug needs runtime state (a wrong value, a panic,
a hang) that reading code and tests have not explained, debug it with ferros instead of
adding prints. Install: `brew install jamallyons/tap/ferros`. Build with `cargo build`
first (debug info is required).

Check an invariant in one call (stops only when the condition holds):
```sh
ferros launch --json -c 'break src/parse.rs:42 if count > 100' -c continue -c locals -c quit ./target/debug/my_app -- args
```

Read one map key with `print map["key"]`; never call a bare `expand_value`, always page with `expand_value <handle> <start> <count>`.

Stop where a panic happens, with that frame's locals:
```sh
ferros launch --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit ./target/debug/my_app
```
If that is rejected with `'continue' takes no arguments`, this ferros predates `--show`: use
`-c continue -c locals -c 'bt 12'` instead.

An `error` line's `code` says what failed and its `detail.remedy` what to do next; for
`permission_denied`, run `ferros report` and follow its `fix:` lines. Never use sudo. Docs: https://ferros.jamallyons.com/docs/agents/
````

Replace `src/parse.rs:42` and `./target/debug/my_app` with a source line and binary from your project.

## Cheap investigation recipes

Four habits with today's commands keep an agent's context small and save round-trips:

### 1. Invariant breakpoints (`break file:line if path op literal`)

Instead of stopping on every loop iteration and reading `locals`, turn your hypothesis into a negated invariant on `break`. Ferros evaluates the condition in the session and stops only on the offending state:

```sh
ferros launch --json -c 'break src/main.rs:95 if running_sum < 0' -c continue -c locals -c quit ./target/debug/my_app
```

A condition compares one value with one literal:

| Part | Accepts |
| --- | --- |
| Left side | Any `print` path: `idx`, `entry.len`, `map["key"]`, `*ptr` |
| Operator | `==`, `!=`, `<`, `<=`, `>` or `>=` |
| Literal | An integer, `true`, `false`, `'c'` or `"text"` (compared against `String` or `&str`) |

Arithmetic and function calls are not supported. Add `hits >= <n>` when the invariant only holds after warm-up.

### 2. Direct map key lookup (`print map["key"]`)

When you know the key in a `HashMap` or `BTreeMap`, read that entry straight from target memory instead of listing or expanding the map:

```sh
ferros launch --json -c 'break src/cache.rs:112' -c continue -c 'print map["key_1500"]' -c quit ./target/debug/my_app
```

Keys can be quoted strings (`"key_1500"`, matching `String` and `&str`), integers (including negative signed keys), booleans or chars, and you can project fields or elements past the entry (`print users["ada"].roles[0]`).

### 3. Paged `expand_value` (`start` and `count`)

Never send a bare `expand_value <handle>`. Pass a start and a count every time, so you choose the page size and can track your offset against `data.total`. The command is `expand_value <handle> <start> <count>`; in JSON-RPC and MCP the arguments are `{"handle": 1, "start": 0, "count": 8}`.

```sh
ferros launch --json -c 'break src/cache.rs:112' -c continue -c 'print map' -c 'expand_value 1 0 8' -c 'expand_value 1 8 8' -c quit ./target/debug/my_app
```

`count` is capped at 4096 (and defaults to 16 when omitted). Keep pages small when reading raw JSON, or scan larger pages in a shell script that filters with `jq`.

### 4. Scripted `ferros rpc` loop (`sh` + `jq`) that prints only the answer

Some investigations need several dynamic steps, such as paging through a collection for an unknown key or walking every Tokio task. Drive `ferros rpc launch` over named pipes in `sh` and filter with `jq`, so only the answer enters the model's context:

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

## What the agent sees

Each command answers with one line. The program's own stdout and stderr arrive as `output` events, so they never mix with the protocol.

`continue`, `next`, `step` and `finish` resume the program. With `--json`, each one answers with a `stop` that says why and where the program stopped:

- `data.reason` is `breakpoint`, `panic`, `exited` or another stop reason.
- `data.location` names the function, file and line.

`ferros rpc` does not hold the reply until the stop. A resume command answers `"state":"running"` at once, and the stop follows as an `event/stopped` notification.

After `0.1.0-beta.2`, a resume can also bring what you would read next. `continue --show operands,locals,bt:4 --view agent` answers with one compact record:

- `operands`: the values on the stopped line.
- `frames`: the program's own frames, with the rest counted in `bt_hidden`.
- the locals, as `{"name", "value", "type", "h"}` rows. `h` (such as `"7.1"`) is a handle that `expand_value` and `print` take while the program stays at that stop.

The MCP resume tools add `operands` and `locals` by default and take `show`, `view: "agent"`, `delta`, `base` and `full`. When stepping through a function, pass `--delta --view agent` (MCP `{"delta": true, "view": "agent"}`) so each step reports only `base`, `changed`, `new`, `gone` and `same` — falling back automatically to full `locals` (with `delta_fallback`) on the first stop in a frame, a thread switch, a restart, a base mismatch, a missing CFA, or `--full`. Use `pin <path>` / `unpin <id|path>` / `pins` to keep specific expressions reported on every stop even when unchanged. The [stop bundle](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md#stop-bundle-and-agent-view-1272) and [delta stops](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md#delta-stops-and-pinned-expressions-1275) sections describe every field.

For more, see the [command reference](/docs/cli/#machine-interfaces---json-ferros-rpc-ferros-dap) on `--json` and `ferros rpc`, [Error codes](/docs/error-codes/) for each code and the next step in `detail.remedy`, and the [interface layer document](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md) for every message.

## Docs for agents

The site publishes [`/llms.txt`](https://ferros.jamallyons.com/llms.txt), an index of the pages an agent needs (install, `--json`, `ferros rpc`, `ferros dap`, error codes, the skill and known issues), and [`/llms-full.txt`](https://ferros.jamallyons.com/llms-full.txt), every guide page as one markdown file. Point an agent that reads llms.txt at the site root, or give it `llms-full.txt` when it should read the whole guide at once. The site build regenerates `llms-full.txt` from these pages, so it matches what the site shows.

The agent's shell runs Ferros as you, so the first session may show the macOS **Developer Tools Access** prompt; approve it once. [Signing and permissions](/docs/signing/) covers the rest.
