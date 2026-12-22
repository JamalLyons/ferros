# Agent eval: the same Rust bugs with and without the ferros skill

This harness measures whether the [`ferros-debug` skill](../../skills/ferros-debug/SKILL.md) helps a coding agent fix Rust bugs. Every case is a small crate with one bug, a bug report written the way a user would, hidden tests the agent never sees, and the known fix. Each case runs in two arms that differ only in whether the skill is in the agent's workspace, and the harness keeps everything each run produced.

Published numbers come only from a run of this harness, with its raw output published beside them, losses included. Publishing results or posting them anywhere needs the maintainer's approval of the exact text (issue #1070).

## Run it

```sh
just agent-eval                               # every case, both arms, one run each
just agent-eval --runs 5 --model sonnet       # five runs per case and arm
just agent-eval --cases tier-hang,session-gaps --arms with
just agent-eval verify                        # check the cases themselves; no agent
```

`tools/agent-eval/run.sh --help` lists every option. A full run starts real agent sessions and costs money: sixteen cases, two arms, five runs is 160 sessions.

Needs `cargo`, `git`, `jq`, the agent's CLI (`claude` for the default adapter) signed in, and `ferros` on `PATH` (Homebrew or `just install`). Both arms get the same `ferros`; only the skill differs.

### Stage arms

The other arms compare ferros versions instead of the skill. `<stage>-cli` puts that stage's `ferros` first on `PATH` and its skill in the workspace; `<stage>-mcp` gives the agent that stage's `ferros-mcp` tools and no skill, and the `ferros` in its shell only says to use the tools.

| Stage | What it has | Compared with |
|---|---|---|
| `baseline` | Trunk before epic #1259 | |
| `ids` | The bug fixes (#1260-#1264) and stop ids | `baseline` |
| `bundle` | The stop bundle, line operands and agent view | `baseline` |
| `delta` | The bundle, delta stops and `pin` | `baseline` |
| `full` | Everything: `query`, `tasks --chains`, `collect` and the refreshed skill | `baseline` |
| `bundle-no-operands` | Ablation: `bundle` that never sends operands | `bundle` |
| `delta-masked` | Ablation: `delta` with all but the latest 3 ferros results masked from the agent's context | `delta` |

```sh
sh tools/agent-eval/run.sh build-stages       # builds each stage's commit into target/agent-eval-stages/
just agent-eval --debugger-prompt --runs 5 --jobs 6 --arms baseline-cli,full-cli,baseline-mcp,full-mcp
```

`stages/<stage>/` holds `stage.conf` (commit, optional patch, masking, hidden MCP tools, the arm it is compared with) and the `SKILL.md` its CLI arm gets. `baseline` and `ids` share the skill from before the epic; the skills of the stages between them and `full` are the current skill cut down to what the stage has. `delta` landed after `query`, so its build has the later features; its skill does not name them and `query` and `tasks` are left out of its MCP tools, but `collect` stays visible in the MCP `break` tool. The live-session recipe in every stage's skill uses `target/ferros.in`, not the original `/tmp/ferros.in`, which agents running at the same time would share.

`--debugger-prompt` adds [`prompt-debugger.md`](prompt-debugger.md), which tells the agent to diagnose with ferros, to every arm. Without it agents fix most of these small cases from the source and never start ferros, so arms that differ only in ferros cannot be told apart. With it the numbers say what a debugging session costs, not whether an agent chooses the debugger.

Masking runs the agent behind [`agents/mask-proxy.py`](agents/mask-proxy.py), a loopback proxy that rewrites old ferros results in each request. It changes the cached prefix, so a masked arm can cost more with a smaller context.

Committed runs are in [`results/`](results/).

## What a run writes

`target/agent-eval/<UTC time>/` (or `--out DIR`):

| File | What it holds |
|---|---|
| `meta.json` | Start time, agent and version, model, effort, `ferros --version` and path, ferros commit and whether the tree was dirty, the skill's sha256, host, runs, timeout, jobs, whether `--debugger-prompt` was on, whether the API base URL was custom, each stage's commit and binary hash, and each `--resume`. |
| `results.jsonl` | One row per run: `case`, `arm`, `run`, `fixed`, `timed_out`, `exit_status`, `wall_s`, `diff_lines`, `turns`, `tool_calls`, `ferros_calls`, `skill_loaded`, `skills_visible`, `mcp_visible`, `features`, `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`, `max_context`, `ferros_obs_bytes`, `ferros_obs_tokens`, `mcp_result_format`, `cost_usd`, `agent_duration_ms`, `result`, `is_error`, `valid`. |
| `summary.md` | Tables by arm and by case, computed by `summarize.sh` from `results.jsonl` and `meta.json` only. |
| `runs/<case>/<arm>/<n>/` | `prompt.md` as sent, `transcript.jsonl` (the agent's full stream), `agent.stderr`, `diff.patch` (the agent's edits), `check.log` (the hidden tests' output), `result.json`. `--keep` also keeps the workspace. |

Rerun `sh tools/agent-eval/summarize.sh <dir>` to regenerate `summary.md`.

## How a run works

1. The case's `repo/` is copied to a fresh temporary git repository. In the `with` arm, `skills/ferros-debug` is copied into its `.claude/skills/` and `.agents/skills/`.
2. The agent runs in that directory on the case's `prompt.md` plus [`prompt-footer.md`](prompt-footer.md), the same text in both arms, with permissions bypassed and a timeout (`--timeout`, default 1200 s). Nothing in the prompt mentions ferros unless you pass `--debugger-prompt`.
3. After it stops, the harness records the diff, copies the case's `hidden/` tests in, and runs `cargo test`. `fixed` is true when every test passes, including the crate's own.
4. `--jobs N` runs N agents at a time, which makes `wall_s` depend on load. Runs alternate arm order (`with` first on odd runs, `without` first on even ones). The queue spreads the cases, so agents running at the same time rarely work on the same one. On macOS each agent runs under `sandbox-exec` and can signal only its own run's processes: agents do run `pkill -f ferros`, which would otherwise kill the other runs and any debugger you have open. The sandbox also blocks setuid programs such as `ps`.
5. `--resume` with the same arguments and `--out` continues a run that stopped; it skips every run that has a row in `results.jsonl` and records itself under `resumed` in `meta.json`.
6. When the agent stops, the harness kills every process still running in its workspace, such as a background `ferros rpc` or a hung program.
7. Each run has its own `XDG_CACHE_HOME`, so every run starts with an empty debug-info cache. It was added because ferros could read debug info cached for another run of the same case, since fixed in [#1369](https://github.com/JamalLyons/ferros/issues/1369). Both runs in `results/` dated 2026-12-22 shared one cache.

**Isolation.** The Claude Code adapter ([`agents/claude.sh`](agents/claude.sh)) loads project settings only (`--setting-sources project`, `--strict-mcp-config`), so skills in `~/.claude/skills`, user `CLAUDE.md` and user MCP servers stay out of both arms. Built-in skills still load, in both arms alike. Each run checks the agent's own init record: a `without` run that saw `ferros-debug`, a `with` run that did not, an MCP arm without its server, a run that ended in an API error, or a run with no init record is `valid: false`, and the summary counts it but leaves it out of every rate and median.

**Metrics.** `turns`, `input_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `output_tokens`, `cost_usd` and `agent_duration_ms` come from the agent's `result` record. `max_context` is the largest per-turn input size (`input_tokens + cache_creation_input_tokens + cache_read_input_tokens`) across `assistant` turns. `tool_calls` counts every tool call, `ferros_calls` counts Bash commands that run `ferros` and `mcp__ferros__*` tool calls, `ferros_obs_bytes` sums the UTF-8 byte length of `tool_result` blocks answering those ferros calls, `ferros_obs_tokens` estimates tokens from `ferros_obs_bytes` at 4 bytes per token (`ceil(bytes / 4)`), `mcp_result_format` records whether MCP tool results reached context as `text`, `structuredContent`, `both` or `none`, `skill_loaded` records whether the agent opened the skill, and `features` lists the epic #1259 features its ferros calls asked for (an MCP resume brings the bundle even when not asked). `wall_s` is measured by the harness around the agent.

## Cases

| Case | Symptom | Bug |
|---|---|---|
| `window-mean` | Wrong mean | A ring buffer writes one slot past the newest sample. |
| `session-gaps` | Panic: subtract with overflow, only on the shipped log | Events sorted by user alone with an unstable sort, so timestamps come out of order. |
| `lru-refresh` | Wrong key evicted | Updating an existing key does not mark it recently used. |
| `tier-hang` | Hang at 100% CPU | Binary search sets `lo = mid`, so it never narrows. |
| `duration-units` | Wrong total for combined units | The number is not reset after a unit. |
| `nested-panic` | Panic: index out of bounds deep in a rollup pipeline | Upper-bound clamp uses `buckets.len()` instead of `buckets.len() - 1`. |
| `vec-invariant` | 3 of 2,500 orders exceed gross amount | Bulk loyalty rebate is added to gross instead of subtracted. |
| `map-err-entry` | 1 error entry in a 3,000-account map | Adjustments are sorted by `delta` ascending, applying debits before credits. |
| `tokio-lost-sender` | Hang in a Tokio pipeline with idle workers | The original `mpsc::Sender` is never dropped, so the collector awaits forever. |
| `generic-option-chain` | Disabled setting still resolves from fallback | `.and_then` flattens a `Some(None)` tombstone before `.or(fallback_hit)`. |
| `step-accumulator` | Wrong balance, EMA, peak, and drawdown | Streak bonus is declared outside the loop and never reset when a streak breaks. |
| `init-offset` | Every calibrated reading is shifted up by twice the zero point | Adversarial delta-stop case: `offset` is initialized with the wrong sign before the loop and never changes while stepping. |
| `bin-balance` | 1 of 5,000 bins holds more than its journal says | A transfer from a bin to itself stores the target copy last, which adds the units. Built for `query`. |
| `slot-drift` | Slots still in use after 9,000 jobs finish | A retry counts the attempt before releasing, so a job whose cost drops gives back fewer slots than it took. Built for `collect`. |
| `limb-vm` | Three limbs of a big-number sum are one too low | The interpreter's `dec` overwrites the carry between limbs. Built for delta stops. |
| `shard-stall` | Hang with 40 healthy idle tasks | One shard needs a migration, which waits for a write lock while its own task holds the read guard. Built for `tasks --chains`. |

The last four came after the first full run ([results](results/2026-12-22-haiku/README.md)), which fixed 11 of the first 12 cases every time and hardly used the newer features. Each has several modules, and only some of its input triggers the bug. `query`, delta stops and `tasks --chains` expose the bad value or the stuck task directly. `slot-drift` is the weakest match: `collect` on `Pool::release` sums up every release, but does not say which one is short. A [pilot](results/2026-12-22-harder-cases/README.md) with Haiku and Sonnet fixed all four every time; over MCP the newer version took fewer turns.

These sixteen cases were written for this harness. Each is a common bug pattern in Rust code (`nested-panic` to `init-offset` mirror the costly debugging paths measured in the review sessions, plus an adversarial case where the buggy value never changes while stepping), not a bug taken from a published project, and some (`duration-units`, `lru-refresh`) are readable from the source alone, so a skill that helps with runtime state may make no difference there. Report them as written cases; adding bugs from real projects' history makes a stronger set.

## Adding a case

`cases/<name>/` holds:

- `repo/`: the crate as the agent receives it, with its own `[workspace]` table so it builds outside this checkout. Keep dependencies vendored or absent so a run needs no network.
- `prompt.md`: the bug report: the command that shows the problem, what it prints, and what was expected. Check every line of output it quotes against the buggy build.
- `hidden/`: files copied over the workspace before the check, normally `tests/hidden.rs`. They must fail on the bug and pass with the fix.
- `fix.patch`: the known fix, a patch `git apply` accepts at the crate root.

`just agent-eval verify` checks that `prompt.md` is there and runs the last two for every case, and `just test-scripts` runs it.

## Other agents

`--agent NAME` runs `agents/NAME.sh`; `--agent ./path.sh` runs any adapter. An adapter answers `version`, `run WORKSPACE PROMPT_FILE` (the transcript on stdout, run from inside `WORKSPACE`) and `metrics TRANSCRIPT` (one JSON object with the fields above, including `skills_visible`, which decides validity). `scripts/tests/agent-eval.sh` shows a minimal one.
