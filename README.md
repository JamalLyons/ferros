# Archive: carnage evaluation for Ferros (2026-12-29)

[carnage](https://github.com/stefanpenner/carnage) is a daemon that tries to make the Rust edit, check and test loop faster than `cargo`. This branch records whether it helps when developing Ferros, and holds everything needed to repeat the measurements or test a newer carnage.

It is never merged, and it is not Ferros source code: for that, use `trunk`.

**Result: keep watching, don't adopt.** On Ferros `d6bdcc51` with carnage `8207be1` (v0.2.0):

| 40 real edits from Ferros history, `check` | Wall time | CPU time |
|---|--:|--:|
| `cargo check --workspace` | 27.4 s | 29.1 s |
| `cargo check -p <crate>` | 21.6 s | 20.5 s |
| carnage, stable Rust | 47.2 s | 48.0 s |
| carnage with its nightly compiler driver | 48.6 s | 54.8 s |

Its best case is good (0.16 s against 0.48 s for `cargo check -p`), but 19 of the 40 edits fell back to a full `cargo` run. The carnage rows also need a one-line change to Ferros; without it, every workspace check falls back. No test loop got faster. carnage and `cargo` agreed on pass or fail every time.

Read [`REPORT.md`](REPORT.md) for the rest: which modes ran, every table, correctness, limits, and a draft upstream issue (section 8, not posted as of 2026-12-29).

## What is here

| Path | Contents |
|---|---|
| [`REPORT.md`](REPORT.md) | The full evaluation |
| [`results/`](results/) | Raw measurements, one JSON object per run |
| [`logs/`](logs/) | Console output behind the claims in the report |
| [`scripts/`](scripts/) | The harness: `setup.sh` builds everything, `run.sh` runs one phase |
| [`patches/`](patches/) | The one-line Ferros change ("workaround A"), and the local carnage patch used to look past upstream issue #5 |

In the logs and results, `$EV` stands for the work folder and `$HOME` for the home folder. The large ones are gzipped.

## Run it again

You need an Apple silicon Mac, about 60 GB free, and `brew install rustup just cargo-nextest jq`. The report used an M4 with 10 cores and 16 GB, macOS 27.2, `just` 1.60.0 and `cargo-nextest` 0.9.154.

```sh
git worktree add ../carnage-archive archive/carnage-eval-2026-12
cd ../carnage-archive
bash scripts/setup.sh          # clones, toolchains, builds; all in ~/carnage-eval
QUICK=1 bash scripts/run.sh check   # one run of each, to see that it works
rm ~/carnage-eval/results/*         # drop those numbers
bash scripts/run.sh check           # the real thing
```

Set `EV=/some/folder` on every command to work somewhere else. Your own toolchains, cargo home and checkouts are not touched. Delete the folder when you are done.

| Phase | What it measures | Recorded in `results/` |
|---|---|---|
| `check` | One edit of each kind, workaround applied | `check.jsonl`, `check-trait2.jsonl` |
| `stock` | The same on unmodified Ferros | `check-stock.jsonl` |
| `recheck` | A second function in another file | `recheck.jsonl` |
| `replay` | 40 real hunks, chosen with a fixed seed | `replay.jsonl`, `replay-summary.txt` |
| `tests` | `cargo test`, nextest, `just test-affected`, carnage | `test.jsonl`, `test2.jsonl`, `test-ta.jsonl` |
| `correct` | Injected errors and known test-breaking changes, with `cargo` as the reference | `correct.jsonl`; `logs/correct*.txt` |
| `gate` | How many edits since 2026-12-10 carnage could take the fast path for | `gatestat.txt` |
| `cover` | Which tests of `just test` carnage runs | none |
| `hot` | Hot patching on carnage's own fixture | `logs/hp-*.log` |
| `repro` | The three bugs in the draft issue, in tiny workspaces | `logs/repro-*.txt` |
| `integration` | `ferros-tests` through carnage | `logs/integ.json.gz` |

`run.sh` puts the Ferros trees in the state the report used, starts the daemons and stops them afterwards. `bash scripts/run.sh stop` stops them after an interrupted run.

Setup takes about 6 minutes. With `QUICK=1`, `tests` takes about 18 minutes and most other phases a few. Don't start `integration` with `nohup`: it makes child processes ignore SIGHUP, and five Ferros tests then fail.

**Before timing anything**, make sure nothing else is building or testing. The harness refuses to start while it sees `cargo`, `rustc` or `just`, but not once it is running.

## Test a newer carnage

```sh
export EV=~/carnage-eval-new
CARNAGE_REV=<commit> bash scripts/setup.sh
bash scripts/run.sh repro stock check replay
python3 scripts/summ.py $EV/results/check-stock.jsonl
python3 scripts/summ.py results/check-stock.jsonl      # this branch's numbers
```

Compare only numbers from the same Mac. Start with `repro`: if all three bugs still show, the verdict probably still holds. It is worth a full run once:

1. a build script without `rerun-if-*` no longer sends the whole workspace to `fallback-full`;
2. the hot runner accepts inherited `[lints]` ([carnage #5](https://github.com/stefanpenner/carnage/issues/5)) and functions outside `lib.rs`;
3. one custom macro in a test no longer turns off test selection.

The number to beat is 8.6 s, the `ferros-core` edit-and-test loop. About 98% of it is compiling.

`FERROS_REV`, `EVAL_STABLE` and `EVAL_NIGHTLY` change the other versions. A newer Ferros may need new edit anchors in `scripts/bench.py` (`E`), and its own coverage map (`just test-affected-map`) for the `just test-affected` column; the one here is only for `d6bdcc51`.

## Reading the raw data

- `wall` and `cpu` are seconds. `cpu` includes the daemon and its children. `peak_mb` is the peak memory of the command plus the daemon.
- `i` is the run number. Run 0 is a warm-up and is left out of every table.
- `tool` names ending in `-n` are the nightly runs. `carnage-check` and `carnage-test-p` are carnage on stable.
- `mode` is what carnage says it did. Any `fallback-*` mode ran plain `cargo`.
- `ferros` tests use `--test-threads=1`, because they fail at random under plain `cargo test`.

## Differences from the original run

The evaluation was run step by step. `setup.sh`, `run.sh`, `hot.sh`, `replay_summ.py` and `impl_scan.py` were put together afterwards from those commands, and the other scripts were changed only to work from any folder. The checks made on them are listed in [`logs/archive-check.txt`](logs/archive-check.txt).

Not included: install logs, copies of upstream issues, and two of three profiler samples. `logs/probe-*` are first looks at unmodified Ferros, and `logs/probe2-*` and `probe3-*` are with the workaround. `scripts/finish-map.sh` is how the coverage map was finished after one test failed while recording it.
