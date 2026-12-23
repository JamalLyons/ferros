# v0.1 readiness research (2026-12-22)

The research behind epic [#1388](https://github.com/JamalLyons/ferros/issues/1388). It is a historical record: nothing here is built, tested or maintained, and the issues win where they differ. It ran against Ferros `0.1.0-beta.3` and commit `7128e489`.

| Path | What it is |
|---|---|
| [`readiness.md`](readiness.md) | The report: verdict, gaps, plan and decisions |
| [`reports/`](reports/) | One report per research track, and the red-team review |
| `corpus/drivers/` | Scripts that drive Ferros and LLDB through 13 real projects |
| `corpus/min/`, `corpus/proc_macro_demo/` | Small reproductions |
| `matrix/fuzz/` | Generated programs, checked against their true values |

The prototypes (`spikes/`) and the other compiler experiments (the rest of `matrix/`) are on the branch [`archive/v0.1-research`](https://github.com/JamalLyons/ferros/tree/archive/v0.1-research/docs/reviews/2026-12-v0.1-research), which is never merged. Paths in the reports that are missing here are there.

The corpus drivers and `matrix/fuzz/` are a starting point for [#1404](https://github.com/JamalLyons/ferros/issues/1404). Delete `corpus/` and `matrix/` here once it has its own version.

## Running it again

The scripts expect this folder at `~/ferros-v01-research`, so copy it there first; never run them inside the repository.

Clone the projects into `corpus/` at these commits:

| Project | Repository | Commit |
|---|---|---|
| axum | <https://github.com/tokio-rs/axum.git> | `c59208c86fded335cd85e388030ad59347b0e5ae` |
| bat | <https://github.com/sharkdp/bat.git> | `a1a7917e6bdceb8ba0563254b339935df914c9db` |
| egui | <https://github.com/emilk/egui.git> | `4c9460b644b27168d16fdadf646f4390aab2250f` |
| heapless | <https://github.com/rust-embedded/heapless.git> | `ca95c4beaf7340d678acefe44817e87547a9b8b4` |
| just | <https://github.com/casey/just.git> | `debd90f78f42da6b74bfd405435ed4c9fe5d84dd` |
| mini-redis | <https://github.com/tokio-rs/mini-redis.git> | `3d93b42bc363220f85af4fc9e1bebd35b588a4a3` |
| pyo3 | <https://github.com/PyO3/pyo3.git> | `f168538672f2c32e32f7c1b702a502ee92de1edf` |
| rayon | <https://github.com/rayon-rs/rayon.git> | `c9ced185ae3508246a9eb70c8407a1199bb1b77f` |
| ripgrep | <https://github.com/BurntSushi/ripgrep.git> | `669cb4c755db20b26c3af3d923c042ae224c7496` |
| ruff | <https://github.com/astral-sh/ruff.git> | `9c57bfb5156c57d704518ceee4fbbc39545a5ace` |
| rusqlite | <https://github.com/rusqlite/rusqlite.git> | `2bf39cdd95c32d5eb83dd98acda531ac9acbd1b4` |
| rust-analyzer | <https://github.com/rust-lang/rust-analyzer.git> | `93f48034d8e96a3428438ad77da548025550bf84` |

`matrix/fuzz/gen.py SEED N` writes the generated programs. The seeds used were 1, 2 and 3 with `N` = 25, 11 to 14 with 12, and 21, 22, 31 and 32 with 20.

## Left out

Neither place has the build output, compiler dumps, project clones, downloaded web pages or raw Ferros and LLDB transcripts that some reports cite as `logs/...`. The transcripts print the memory of live programs, so they do not belong in a public repository; the drivers write them again.
