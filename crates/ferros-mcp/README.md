# ferros-mcp

A [Model Context Protocol](https://modelcontextprotocol.io) server that lets MCP clients (coding agents, editors) debug Rust programs with Ferros. It speaks MCP over stdio and runs one `ferros rpc` process per debug session, so the debugger entitlement macOS requires stays on the signed `ferros` binary; `ferros-mcp` itself needs no signature and uses no platform API.

## Install

`brew install jamallyons/tap/ferros` installs `ferros-mcp` next to the signed `ferros` (from the first release that contains this crate). From a checkout:

```sh
cargo install --locked --path crates/ferros-mcp
```

`ferros-mcp` runs, in order: the binary given with `--ferros <path>`, `FERROS_BIN`, a `ferros` in the same directory, or `ferros` on `PATH`. That `ferros` must be signed with the debugger entitlement (`ferros report` checks it).

## Client configuration

Most clients take a command to start. For Claude Code:

```sh
claude mcp add ferros -- /opt/homebrew/bin/ferros-mcp
```

For clients configured with JSON (`mcpServers`):

```json
{"mcpServers": {"ferros": {"command": "/opt/homebrew/bin/ferros-mcp"}}}
```

## Tools

| Tool | Arguments | What it does |
|---|---|---|
| `launch` | `program`, `args`, `cwd`, `env`, `stdin`, `stop_at_main` | Start a program stopped at its entry (`ferros rpc launch`). |
| `attach` | `pid` | Attach to a running process (`ferros rpc attach`). |
| `break` | `location`, `condition`, `log_message`, `collect`, `where` | Breakpoint at a function, `file:line` or address. With `log_message`, acts as a non-stopping logpoint; `collect: true` (and optional `where`) aggregates hits into one `log_reports` summary at the next stop or exit. |
| `continue`, `step_over`, `step_into`, `step_out` | `timeout_ms`, `show`, `view`, `delta`, `base`, `full` | Resume (`continue`, `next`, `step`, `finish`) and return the `stopped` or `exited` event it leads to. The stop brings the stopped line's `operands` and the `locals` unless `show` or `delta: true` says otherwise (`["operands", "locals", "bt:4"]`, or `[]` for the stop alone); `delta: true` (with optional `base`) reports only what changed since the cached baseline (`base`, `changed`, `new`, `gone`, `same`) or falls back to full `locals` with `delta_fallback`; `view: "agent"` returns the compact agent record, `full: true` keeps addresses and forces full locals in delta mode. |
| `wait` | `timeout_ms` | Wait again when a resume returned `state: running`. |
| `interrupt` | | Stop the running program. |
| `backtrace` | `limit`, `user` | The call stack. `user: true` keeps only the program's own frames, at their full-stack indices, and counts the rest by origin in `hidden`. |
| `locals` | | Arguments and locals of the selected frame. |
| `print` | `expression` | A variable or a path into one. |
| `tasks` | `chains` | Async (Tokio) tasks grouped by identical await chain (`chains` defaults to `true`; `false` lists every task). |
| `expand_value` | `handle`, `start`, `count` | Expand a page of a value's children by `children_handle`, or by an agent record's `h` such as `"7.1"` (default 16 from 0, up to 4096). |
| `query` | `query`, `start` | Filter, project and count a collection in the selected frame, read-only and within budgets: `m \| where is Err`, `keys`, `len`, `map`, `first`, `slice`, `min`, `max`, `variants`. A partial result names a `cursor` to pass as `start`. |
| `command` | `command`, `args` | Any other ferros command in CLI syntax (`pin acc`, `unpin 1`, `pins`, `frame 2`, `delete 1`, `catch panic`). `catch` with `err on` stops at each `?` that passes an `Err` up; `err record` and then `err chains` list the functions each error went through, also after the program has exited. |
| `quit` | | End the session. |

Each result is the `ferros rpc` payload as JSON (`type` and `data`), as text and as `structuredContent`. A Ferros error sets `isError` and keeps Ferros's `code`, `message` and `detail.remedy` ([error codes](https://ferros.jamallyons.com/docs/error-codes/)). Program output received since the previous call is in `program_output`.

## MCP Registry

[`server.json`](server.json) is the registry entry. The registry installs only from npm, PyPI, NuGet, OCI images or MCP bundles, not Homebrew, so publishing it needs a `packages` entry for a release artifact (for example an `.mcpb` bundle attached to a GitHub release, with its `fileSha256`) and the maintainer's approval; it is not listed yet.

The end-to-end test is `crates/ferros-tests/tests/native/mcp.rs`.
