---
title: Coding agents
description: Let a coding agent debug Rust with ferros, with the ferros-mcp server, the ferros-debug skill or an AGENTS.md snippet to paste into your project.
---

A coding agent can run Ferros the same way a script does: `--json` prints one JSON object per line, and `ferros rpc` keeps a session open over JSON-RPC 2.0. An agent only reaches for a tool it knows about, so give it one of these.

## The MCP server

`ferros-mcp` is a [Model Context Protocol](https://modelcontextprotocol.io) server over stdio. An MCP client calls its tools: `launch`, `attach`, `break`, `continue`, `step_over`, `step_into`, `step_out`, `wait`, `interrupt`, `backtrace`, `locals`, `print`, `expand_value`, `query` (filter a collection in the debugger), `command` (any other ferros command) and `quit`. A resume tool returns the stop it leads to, so one call answers "where did it stop". Each session runs `ferros rpc` underneath, so the signed `ferros` binary does the debugging and `ferros-mcp` needs no entitlement of its own.

The Homebrew formula installs it beside `ferros` from the first release that includes it; until then, build it from a checkout with `cargo install --locked --path crates/ferros-mcp`. Register it with your client, for example Claude Code:

```sh
claude mcp add ferros -- /opt/homebrew/bin/ferros-mcp
```

or a client configured with `mcpServers` JSON:

```json
{"mcpServers": {"ferros": {"command": "/opt/homebrew/bin/ferros-mcp"}}}
```

`ferros-mcp` runs the `ferros` next to it, or the one named by `--ferros <path>` or `FERROS_BIN`. Tool results are the same payloads `ferros rpc` returns; a Ferros error sets `isError` and keeps its `code` and `detail.remedy`. The [crate README](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-mcp/README.md) lists every tool's arguments.

## The ferros-debug skill

[`skills/ferros-debug/SKILL.md`](https://github.com/JamalLyons/ferros/blob/trunk/skills/ferros-debug/SKILL.md) is an [Agent Skill](https://agentskills.io): recipes for breakpoints, panics, failing tests, live sessions and attaching, and what each error code means. Copy the `ferros-debug` folder into your agent's skills folder (for Claude Code, `.claude/skills/` in your project or `~/.claude/skills/`):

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

Stop at a function or `file:line` and read state (one JSON object per line):
```sh
ferros launch --json -c 'break my_crate::parse' -c continue -c locals -c 'bt 8' -c quit ./target/debug/my_app -- args
```

Stop where a panic happens, with that frame's locals:
```sh
ferros launch --json -c 'catch panic' -c 'continue --show operands,locals,bt:8 --view agent' -c quit ./target/debug/my_app
```

An `error` line's `code` says what failed and its `detail.remedy` what to do next; for
`permission_denied`, run `ferros report` and follow its `fix:` lines. Never use sudo. Docs: https://ferros.jamallyons.com/docs/agents/
````

Replace `my_crate::parse` and `./target/debug/my_app` with a function and binary from your project.

## What the agent sees

Each command answers with one line. With `--json`, a resume command (`continue`, `next`, `step`, `finish`) answers with a `stop` whose `data.reason` is `breakpoint`, `panic`, `exited` or another stop reason, and whose `data.location` names the function, file and line. The program's own stdout and stderr arrive as `output` events, so they never mix with the protocol. In `ferros rpc`, a resume command answers `"state":"running"` at once and the stop follows as an `event/stopped` notification. A resume can also bring what you would read next: `continue --show operands,locals,bt:4 --view agent` answers with one compact record holding the stopped line's values (`operands`), the program's own frames (`frames`, the rest counted in `bt_hidden`) and the locals as `{"name", "value", "type", "h"}` rows, where `h` (such as `"7.1"`) is a handle `expand_value` and `print` take while the program stays at that stop. The MCP resume tools add `operands` and `locals` by default and take `show`, `view: "agent"` and `full`; the [stop bundle section](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md#stop-bundle-and-agent-view-1272) describes every field. The [command reference](/docs/cli/#machine-interfaces---json-ferros-rpc-ferros-dap) describes `--json` and `ferros rpc`, [Error codes](/docs/error-codes/) lists every error code with the next step Ferros puts in `detail.remedy`, and the [interface layer document](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md) lists every message.

## Docs for agents

The site publishes [`/llms.txt`](https://ferros.jamallyons.com/llms.txt), an index of the pages an agent needs (install, `--json`, `ferros rpc`, `ferros dap`, error codes, the skill and known issues), and [`/llms-full.txt`](https://ferros.jamallyons.com/llms-full.txt), every guide page as one markdown file. Point an agent that reads llms.txt at the site root, or give it `llms-full.txt` when it should read the whole guide at once. The site build regenerates `llms-full.txt` from these pages, so it matches what the site shows.

The agent's shell runs Ferros as you, so the first session may show the macOS **Developer Tools Access** prompt; approve it once. [Signing and permissions](/docs/signing/) covers the rest.
