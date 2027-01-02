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
| Choose where to stop, or collect values without stopping | `break` |
| Resume | `continue`, `step_over`, `step_into`, `step_out` |
| Look at the stop | `backtrace`, `locals`, `print`, `expand_value` |
| Search a collection | `query` |
| See async tasks | `tasks` |
| Handle a program that keeps running | `wait`, `interrupt` |
| Run any other Ferros command (`pin`, `frame`, `catch panic`, `catch err record`) | `command` |
| End the session | `quit` |

A resume tool returns the stop it leads to, with the stopped line's values and the locals, so one call answers "where did it stop, and with what". `view: "agent"` makes that record compact, `delta: true` reports only what changed, and `tasks` groups tasks by await chain unless `chains` is `false`.

Each session runs `ferros rpc` underneath. The signed `ferros` binary does the debugging, and `ferros-mcp` needs no entitlement of its own.

The server runs the `ferros` next to it, or the one on your `PATH` if there is none. To use another one, pass `--ferros <path>` or set `FERROS_BIN`.

Tool results are the same payloads `ferros rpc` returns. When Ferros reports an error, the result sets `isError` and keeps the error's `code` and `detail.remedy`. The [crate README](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-mcp/README.md) lists every tool's arguments.

## The ferros-debug skill

[`skills/ferros-debug/SKILL.md`](https://github.com/JamalLyons/ferros/blob/trunk/skills/ferros-debug/SKILL.md) is an [Agent Skill](https://agentskills.io). It teaches the agent view first, then a recipe per kind of bug: panics, invariant breakpoints, `collect` for how a value evolves, `--delta` and `pin` for stepping, `query` for large collections, `tasks --chains` for hangs, failing tests and live `ferros rpc` sessions, with what each error code means. Copy the `ferros-debug` folder into your agent's skills folder (for Claude Code, `.claude/skills/` in your project or `~/.claude/skills/`):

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

Stop where a panic happens, with the line's values, the locals and your own frames in one record:
```sh
ferros launch --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit ./target/debug/my_app
```

See which functions passed an `Err` up with `?`, without stopping (ferros 0.1.1 and newer):
```sh
ferros launch --json -c 'catch err record' -c continue -c 'catch err chains' ./target/debug/my_app
```

Check an invariant in one call (stops only when the condition holds):
```sh
ferros launch --json -c 'break src/parse.rs:42 if count > 100' -c 'continue --show operands,locals --view agent' -c quit ./target/debug/my_app -- args
```

Search a collection in the debugger instead of printing it: `query map | where < 0`,
`query items | where is Err`, `query items | len`. When stepping, pass `--delta --view agent`
on every resume so each stop lists only what changed. For a hang in async code, `tasks --chains`.

If `continue --show` is rejected with `'continue' takes no arguments`, this ferros predates
these features: use `-c continue -c locals -c 'bt 12'`, read one map key with `print map["key"]`,
and page values with `expand_value <handle> <start> <count>`, never a bare `expand_value`.

An `error` line's `code` says what failed and its `detail.remedy` what to do next; for
`permission_denied`, run `ferros report` and follow its `fix:` lines. Never use sudo. Docs: https://ferros.jamallyons.com/docs/agents/
````

Replace `src/parse.rs:42` and `./target/debug/my_app` with a source line and binary from your project.

## What the agent sees

Each command answers with one line. The program's own stdout and stderr arrive as `output` events, so they never mix with the protocol.

`continue`, `next`, `step` and `finish` resume the program. With `--json`, each one answers with a `stop` that says why and where the program stopped: `data.reason` is `breakpoint`, `panic`, `exited` or another stop reason, and `data.location` names the function, file and line. A newer Ferros may send a reason you do not know: the program is still alive unless the reason is `exited` or `killed`. `ferros rpc` does not hold the reply until the stop: a resume command answers `"state":"running"` at once, and the stop follows as an `event/stopped` notification.

A crash has the reason `signal` or `fault`. `signal_name` names the signal, such as `SIGABRT`. For a `fault`, `fault_address` is the address the program could not access, while `pc` is the address of the code that tried; `fault_cause` says why: `unmapped`, `not_permitted` or `misaligned`. When the two addresses are equal, the program tried to run code at a bad address, usually by calling a bad function pointer; only then does the agent view have `pc` too. `stack_overflow: true` means that the thread used all of its stack. `location` is the innermost frame in the program's own code, such as the line that made the bad call. When neither unwind information nor the instructions show which frame that is, as after a return to an overwritten address, `location` is the innermost frame that is certain instead: it can be in the standard library or a dependency, its file and line can be missing, and without such a frame `location` is missing too (`null` in the v1 view). Only hand-written assembly that breaks the platform's calling rules or describes itself wrongly, or a C `goto *p` to a bad address after a call through a pointer, can make it wrong. `bt` then shows the frames it can still find, and one may be left out between them.

An error passed up with `?` has the reason `error_propagated`, while `catch err on` is set (Ferros 0.1.1 and newer). `error` has its `value` and `type_name`, and `unavailable_reason` when it could not be read; in the agent view the text is in `detail`. [Where an error comes from](#where-an-error-comes-from) has the rest.

A stop can carry `notices`, warnings with a `code` and a `message`. `source_stale` means that the source file changed after the program was built, so `source_line` may be the text of another line: rebuild and launch again. `no_variable_info` comes with `locals`, or with a stop that brings the locals: the frame's crate was built without variable information, so an empty list does not mean that the function has no variables. Its message names the Cargo setting to change, with an "if" when Ferros cannot tell whether Cargo built the code, and none for the toolchain's own crates and code in other languages. `unverified_compiler` comes once, with the start, the first stop or the first `locals`: the program was built with a Rust release newer than the last one this Ferros was verified with. Its values are usually right; if a standard library value shows as raw fields, that is the likely reason. `source_not_found` comes with the first stop in a file whose directory the build removed (Cargo's `trim-paths`), when no file was found for it: there is no `source_line`, and the message names the paths tried. Pass `--source-map .=DIR` with the project's directory.

### Where an error comes from

When a function returns an `Err`, the message at the end does not say where it began. Let Ferros 0.1.1 or newer record it, and read the list after the program has exited:

```sh
ferros launch --json -c 'catch err record' -c continue -c 'catch err chains' ./target/debug/my_app
```

The last command answers with `"type":"error_chains"`:

```json
{"recording":"on","total":1,"chains":[{"number":1,"thread_id":6403,"error_chain":[{"error":"core::num::error::ParseIntError { kind: InvalidDigit }","type":"core::num::error::ParseIntError","frames":[{"function":"app::parse_port","at":"src/main.rs:16"}],"locals":[{"name":"text","value":"\" 80a\"","type":"&str"},{"name":"trimmed","value":"\"80a\"","type":"&str"}]},{"error":"BadPort(core::num::error::ParseIntError { kind: InvalidDigit })","type":"app::ConfigError","frames":[{"function":"app::load","at":"src/main.rs:22"}]}]}]}
```

- `chains` has the 5 chains that started last, the newest at the end; `catch err chains 20` asks for 20. `total` counts all of them.
- `error_chain` goes outwards from the first `?` known to have passed on that error. Where a `?` converted it, a new entry starts. `locals` are the variables of the first function. `omitted_before` on a frame counts functions left out before it.
- **The first function need not be where the error began.** After a `match`, and at every `?` in optimized code, the error goes on as a new chain: read the chains before it too.
- **An empty list never means that there was no error.** `empty_reason` says why it is empty. `catch err` sees `?` on a `Result`, not `return Err(..)`, a `match` that returns the error, `?` on an `Option`, or a `?` that the compiler removed.
- `notices` says what can be missing: `error_capture_capped` (the recording ended early: it holds 256 passes through `?`, and an error uses one for each function that passes it on), `error_sites_untrapped` (some code is not watched, such as your own when it has no debug information; a main executable that is not Rust has this one too) and `error_chain_uncertain` (an optimized build, or one where Ferros cannot tell).

`catch err on` stops at each `?` instead, with the function that has it selected. An error that is handled later stops the program too, so prefer `record` when you do not know the code. [Breakpoints](/docs/breakpoints/#follow-an-error-up-the-call-stack) has the details.

### The agent view

A resume can also bring what you would read next. `continue --show operands,locals,bt:8 --view agent` (in `ferros rpc`, `{"show": ["operands", "locals", "bt:8"], "view": "agent"}`) answers with one compact record:

```json
{"reason":"panic","detail":"division by zero in batch-alpha record 7: 12648 / 0 (bias 1)","function":"scenarios::compute_ratio","at":"src/main.rs:69","source_line":"assert!(","stop":3,"frames":[{"index":5,"function":"scenarios::compute_ratio","at":"src/main.rs:69"},{"index":6,"function":"scenarios::process_record","at":"src/main.rs:61"}],"bt_hidden":{"std":10,"unknown":2},"locals":[{"name":"record_idx","value":"7","type":"usize"},{"name":"label","value":"\"batch-alpha\"","type":"&str"},{"name":"numerator","value":"12648","type":"u64"},{"name":"divisor","value":"0","type":"u32"}]}
```

- `operands`: the values on the stopped line, by path.
- `frames`: the program's own frames (at most the `n` in `bt:<n>`), with the standard-library and unknown frames counted in `bt_hidden`.
- `locals`: `{"name", "value", "type", "h"}` rows. `h` (such as `"7.1"`) is a handle that `expand_value` takes while the program stays at that stop.

The MCP resume tools add `operands` and `locals` by default and take `show`, `view: "agent"`, `delta`, `base` and `full`. The [stop bundle](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md#stop-bundle-and-agent-view-1272) section of the interface layer document describes every field.

## Cheap investigation recipes

Each of these answers a question in one call that would otherwise take many stops or a large dump of values.

### Invariant breakpoints (`break file:line if path op literal`)

Instead of stopping on every loop iteration, turn your hypothesis into a negated invariant on `break`. Ferros evaluates the condition in the session and stops only on the offending state:

```sh
ferros launch --json -c 'break src/main.rs:95 if running_sum < 0' -c 'continue --show operands,locals --view agent' -c quit ./target/debug/my_app
```

A condition compares one value with one literal:

| Part | Accepts |
| --- | --- |
| Left side | Any `print` path: `idx`, `entry.len`, `map["key"]`, `*ptr` |
| Operator | `==`, `!=`, `<`, `<=`, `>` or `>=` |
| Literal | An integer, `true`, `false`, `'c'` or `"text"` (compared against `String` or `&str`) |

Arithmetic and function calls are not supported. Add `hits >= <n>` when the invariant only holds after warm-up.

### How a value evolves (`log ... collect`)

When the question is how a value changed over many hits, not which hit was wrong, make the breakpoint a logpoint with `collect`. The program keeps running, and at the next stop or exit one `log_report` event sums up every hit:

```sh
ferros launch --json -c 'break src/main.rs:95 log sum={running_sum} collect where running_sum > 600' -c continue -c quit ./target/debug/my_app
```

```json
{"version":1,"kind":"event","event":"log_report","data":{"breakpoint_id":1,"hits":16,"series":[{"path":"running_sum","first":"5","last":"1280","distinct":16,"runs":[{"value":"5","count":1},{"value":"20","count":1}]}],"samples":[{"hit":11,"thread_id":6147,"text":"sum=605"}]}}
```

Each `{path}` gets a series with its first and last value, how many distinct values it took (counted up to 32) and run-length `runs` (left empty past 32 runs). `where` keeps the message of up to 32 matching hits as `samples`. No `log` event is sent per hit. Editing a breakpoint while the program runs sends the report early, and a later one counts the hits after it. In `ferros rpc` the report is an `event/log_report` notification; the MCP `break` tool takes `log_message`, `collect: true` and `where`.

### Stepping with `--delta` and `pin`

Pass `--delta --view agent` on every resume, starting with the one that reaches the function you will step through, and each stop lists only what changed in that frame:

```sh
ferros launch --json -c 'break src/main.rs:262' -c 'continue --delta --view agent' -c 'pin threshold' -c 'next --delta --view agent' -c 'next --delta --view agent' -c quit ./target/debug/my_app
```

```json
{"reason":"single_step","line":264,"source_line":"checksum = checksum.wrapping_add(1);","stop":20,"base":12,"changed":{"step_count":"0->1"},"same":["acc","delta","threshold","checksum","phase"],"pins":[{"path":"threshold","value":"250"}]}
```

`changed` maps each path to `"<old>-><new>"` (or `{"old", "new", "h"}` for a value with children), `new` and `gone` list variables that entered or left scope, and `same` names the ones that did not change. The first stop in a frame, a thread switch, a restart, a wrong `base`, a missing CFA or `--full` returns full `locals` instead and names the reason in `delta_fallback`. `pin <path>` reports that path on every stop even when unchanged; `unpin <id | path>` removes it and `pins` lists them. The [delta stops](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md#delta-stops-and-pinned-expressions-1275) section describes every field.

### Large collections (`query`)

`query <path> | <stage> | ...` filters, projects and counts a collection inside the debugger, so a 3,000-entry map costs the answer's lines rather than the map's:

```sh
ferros launch --json -c 'break src/cache.rs:112' -c continue -c 'query map | len' -c 'query map | where < 0' -c 'query results | where is Err' -c quit ./target/debug/my_app
```

The stages are `len`, `keys`, `first n`, `slice a..b`, `map <rel>`, `where <rel> <op> <literal>`, `where <rel> is <Variant>`, `min`, `max` and `variants`; [Inspecting values](/docs/values/#query) explains each. In `ferros rpc` it is the `query` method with `{"query": "map | where < 0"}`, and in `ferros-mcp` the `query` tool.

For a single known key, `print map["key_1500"]` reads that entry directly (keys can be strings, integers, booleans or chars, and paths can continue past the entry: `print users["ada"].roles[0]`). When you need a value's children, never send a bare `expand_value <handle>`: pass a start and a count (`expand_value <handle> <start> <count>`, in JSON `{"handle": 1, "start": 0, "count": 8}`) so you choose the page size. `count` defaults to 16 and is capped at 4096.

### Hangs and async tasks (`tasks --chains`)

`tasks --chains` groups the live Tokio tasks by identical state and await chain, so a hang with hundreds of tasks fits in a few lines and the odd group stands out:

```sh
ferros launch --json -c 'break my_crate::handler' -c continue -c 'tasks --chains' -c 'bt --async 6' -c quit ./target/debug/my_app
```

```json
{"version":1,"kind":"response","id":null,"command":"tasks","type":"async_task_chains","data":{"runtime":"tokio","groups":[{"ids":[1,2,3,4,5],"state":"idle","function":"my_app::worker_inner","at":"src/main.rs:123","root":"my_app::worker_outer"},{"ids":[6],"state":"idle","function":"my_app::await_lost_reply","at":"src/main.rs:139","root":"my_app::stuck_request"}],"stop":3}}
```

Each group has its task `ids`, `state`, the innermost `.await` in your code (`function` and `at`) and the `root` future. `bt --async <id>` then prints one task's chain. The MCP `tasks` tool groups by default. [Async debugging](/docs/async/) covers tasks, await-aware stepping and their limits.

For more, see the [command reference](/docs/cli/#machine-interfaces---json-ferros-rpc-ferros-dap) on `--json` and `ferros rpc`, [Error codes](/docs/error-codes/) for each code and the next step in `detail.remedy`, and the [interface layer document](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md) for every message.

## Docs for agents

The site publishes [`/llms.txt`](https://ferros.jamallyons.com/llms.txt), an index of the pages an agent needs (install, `--json`, `ferros rpc`, `ferros dap`, error codes, the skill and known issues), and [`/llms-full.txt`](https://ferros.jamallyons.com/llms-full.txt), every guide page as one markdown file. Point an agent that reads llms.txt at the site root, or give it `llms-full.txt` when it should read the whole guide at once. The site build regenerates `llms-full.txt` from these pages, so it matches what the site shows.

The agent's shell runs Ferros as you, so the first session may show the macOS **Developer Tools Access** prompt; approve it once. [Signing and permissions](/docs/signing/) covers the rest.
