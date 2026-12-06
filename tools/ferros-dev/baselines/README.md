# Benchmark baselines

`bench.json` is the baseline `ferros-dev bench` (`just bench`) compares against: the same
JSON it writes to `target/bench/bench.json`, with every run's samples and the median,
minimum and maximum of each metric per scenario. Its `machine` object records where it was
measured; its `commit` the ferros it measured (`+dirty`: uncommitted changes).

Current baseline: Mac16,1 (Apple M4, 10 CPUs, 16 GB), macOS 27.2.1, ferros debug build at
ea62851 plus the `bench` change, 5 runs per scenario, on an otherwise idle machine.

Numbers only compare on similar hardware. The CI runner (GitHub-hosted macos-15) is a
different and noisier machine, which is why CI reports regressions as warnings and never
fails. Rewrite the baseline with `just bench --update-baseline` when a change is meant to
move the numbers or the scenarios change, on a quiet machine, and commit it with a note of
the machine here.
