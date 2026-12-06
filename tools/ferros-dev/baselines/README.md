# Benchmark baselines

`bench.json` is the baseline `ferros-dev bench` (`just bench`) compares against: the same
JSON it writes to `target/bench/bench.json`, with every run's samples and the median,
minimum and maximum of each metric per scenario. Its `machine` object records where it was
measured; its `commit` the ferros it measured. `--update-baseline` refuses a tree with
uncommitted changes to tracked files (`--allow-dirty` overrides it and records `<sha>+dirty`).

Current baseline: Mac16,1 (Apple M4, 10 CPUs, 16 GB), macOS 27.2.1, ferros debug build at
fb9d961, 9 runs per scenario. Recorded with desktop apps open; a first 5-run attempt under
load read launch-to-breakpoint CPU 34% high, so check the [min-max] spread before trusting
a single run.

Numbers only compare on similar hardware. The CI runner (GitHub-hosted macos-15) is a
different and noisier machine, which is why CI reports regressions as warnings and never
fails. Rewrite the baseline with `just bench --update-baseline` when a change is meant to
move the numbers or the scenarios change, on a quiet machine, and commit it with a note of
the machine here.
