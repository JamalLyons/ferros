# Benchmark baselines

`bench.json` is the local baseline `ferros-dev bench` (`just bench`) compares against by
default: the same JSON it writes to `target/bench/bench.json`, with every run's samples and
the median, minimum and maximum of each metric per scenario. Its `machine` object records
where it was measured; its `commit` the ferros it measured; its `profile` whether ferros was
built with `--release` (the default) or `--debug`. `--update-baseline` refuses a tree with
uncommitted changes to tracked files (`--allow-dirty` overrides it and records `<sha>+dirty`).

Current baseline: Mac16,1 (Apple M4, 10 CPUs, 16 GB), macOS 27.2.1, ferros release build,
9 runs per scenario across all 7 scenarios (`launch-to-breakpoint`, `backtrace`, `step`,
`dwarf-load`, `deep-backtrace`, `value-formatting`, `images-uuid`).

Numbers only compare on the same hardware and build profile. In CI (`integration-macos` on
`macos-15`), `.github/workflows/rust.yml` downloads the latest `bench` artifact from `trunk`
and passes it via `--baseline` so CI compares against a CI baseline from the same runner
model and profile, emitting `::warning` annotations on regressions without failing the job.
Rewrite the local baseline with `just bench --update-baseline` when a change is meant to
move the numbers or the scenarios change, on a quiet machine, and commit it with a note of
the machine here.
