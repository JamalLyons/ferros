# Harder cases, Haiku 5.5 and Sonnet 5.6, 2026-12-22

A pilot on the four cases built for one feature each (#1366): ferros from before epic #1259 (`baseline`) against everything (`full`), over the CLI and over MCP. Haiku ran each case and arm 5 times, Sonnet 3 times: 128 runs, all valid. Claude Code reports $8.95 at list price ($1.26 Haiku, $7.69 Sonnet), plus $0.25 for two setup runs that are not counted here.

- [`haiku/`](haiku/summary.md) and [`sonnet/`](sonnet/summary.md): `summary.md`, `results.jsonl` (one row per run) and `meta.json`. Transcripts are not committed.

## Fix rate

Every run in every arm fixed the bug, so the fix rate says nothing about the features. The cases take more work than the first twelve, but they are still not hard enough to make either model fail.

## Effort

`full` against `baseline` with the same interface, means over the four cases. `p` is from a two-sided permutation test of the difference in means, shuffled within each case (10,000 shuffles), not corrected for the 12 comparisons.

| Model, interface | Turns | Ferros output (tokens) | Cost |
|---|---|---|---|
| Haiku, MCP | -29% (p = 0.0004) | -6% (p = 0.53) | -21% (p = 0.008) |
| Sonnet, MCP | -41% (p = 0.002) | -50% (p = 0.001) | -18% (p = 0.01) |
| Haiku, CLI | -1% (p = 0.90) | -27% (p = 0.05) | +6% (p = 0.28) |
| Sonnet, CLI | -14% (p = 0.06) | -37% (p = 0.01) | -7% (p = 0.13) |

Over MCP the new version takes fewer turns on both models, which holds after correcting for 12 comparisons. It probably costs less on these cases too, but that does not survive the correction, and the first run showed no cost saving over MCP (+1%). Over the CLI ferros prints less, but no saving in turns or cost is shown.

## Were the features used?

`full` runs that used the feature their case was built for, CLI and MCP together:

| Case | Feature | Haiku | Sonnet |
|---|---|---|---|
| `bin-balance` | `query` | 6/10 | 6/6 |
| `slot-drift` | `collect` | 4/10 | 6/6 |
| `shard-stall` | `tasks --chains` | 10/10 | 6/6 |
| `limb-vm` | delta stops | 1/10 | 1/6 |

- **Both models use the commands far more when a case calls for them.** In the [first run](../2026-12-22-haiku/README.md), 2 of 120 `full` runs used `query` and 1 used `collect`.
- **The model matters too.** Sonnet used `query` and `collect` every time on their cases, Haiku about half the time (10 of 20).
- **Deltas are still hardly used.** On `limb-vm` every Sonnet run logged the registers with `collect`, and five of the six did not step at all.
- Haiku asked for the stop bundle in 13 of 20 `full-cli` runs, against 19 of 60 in the first run. The skill no longer argues against it, but the cases changed at the same time, so this does not prove the skill was the cause.

The counts are requests, whether or not the call succeeded. Over MCP, `tasks` groups by chain unless told otherwise, so there the count only says the agent called `tasks`.

## Limits

- **In 113 of the 128 runs ferros showed source paths from another run.** ferros caches debug info by UUID, and runs of the same case build binaries with the same UUID (#1369). The other workspace was usually gone, so stops often had no source line. It hit every arm (Haiku 17, 19, 16 and 20 of 20 for `baseline-cli`, `baseline-mcp`, `full-cli` and `full-mcp`; Sonnet 10, 11, 8 and 12 of 12), so it does not clearly favor one, but it changes what turns, output and cost measure. Each agent still built and ran its own program, so the fix rate is not affected. The harness now gives each run its own cache; these numbers were not measured again.
- Four cases, each written to suit one feature. They show what the features can do where they fit, not how often real bugs look like this.
- Every prompt asked for ferros ([`prompt-debugger.md`](../../prompt-debugger.md)).
- `full` differs from `baseline` in everything the epic added, so a saving cannot be credited to one feature.
- Both models ran at the same time, 3 agents each, so wall times depend on load.
