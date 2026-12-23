# C2 compiler-facts spike

Throwaway code. Report: `../../reports/C2-compiler-facts.md`. All commands run from this directory unless noted.
Rustup's `cargo`/`rustc` must come first: `export PATH=/opt/homebrew/opt/rustup/bin:$PATH` (Homebrew's `rust` shadows it).

**Warning:** `ra.sh` uses rust-analyzer's project loader, which runs `rustup component add rust-src` by itself when the
component is missing. Use a toolchain that has it (default here: nightly-2026-12-22), or set `TC`.

| Path | What | Run |
|---|---|---|
| `move/moved.rs`, `move/cases.rs` | fixtures; `stop(N)` marks each checked line | `cd move && ./run.sh` (build, nightly facts, score) |
| `facts-nightly/` | oracle: `rustc_private` + `rustc_mir_dataflow` | `cd facts-nightly && cargo build --release`, then `./nightly.sh OUTDIR file.rs` |
| `facts_stable.py` | stable: `--emit=mir,llvm-ir` text | `cd move && python3 ../facts_stable.py cases.mir cases.ll cases.rs > out/stable-cases.json` |
| `facts-ra/` | stable: rust-analyzer crates 0.0.373 | `cargo build --release`; `facts-ra/score_ra.sh`; `./ra.sh DIR OUT.json [--proc-macros] [--at FILE:LINE [--traits a,b]]` |
| `facts-syn/` | syntax only (rejected) | `facts-syn/target/release/facts-syn DIR OUT.json` |
| `overlay.py`, `score.py` | join a sidecar to `ferros --json`; score against hand-written truth | `cd move && python3 ../score.py FACTS.json ./cases [--caller]` |
| `gold.sh`, `compare.py`, `precision.py` | compare a producer with the oracle on `corpus/` crates | `./gold.sh ripgrep`; `python3 precision.py out/ripgrep/gold /tmp/ra-ripgrep.json ~/ferros-v01-research/corpus/ripgrep` |
| `cmp_stable.sh`, `cost.py`, `emitwrap.sh` | stable text producer on ripgrep; cost of the extra emits | `python3 cost.py` first, then `bash cmp_stable.sh globset` |
| `identity/` | stale-facts detection | `bash identity/demo.sh` |
| `traits/` | trait questions | `./ra.sh traits /tmp/t.json --at src/main.rs:18 --traits sq,ci,wr,un,dy` |
| `shapes/` | std layout canary | `python3 shapes/shapes.py 1.100.0`; `bash shapes/selfcheck.sh beta-2026-12-13` |
| `ferros-overlay.patch` | hack on Ferros 7128e489 reading `FERROS_FACTS` | apply, build, `just sign-debugger target/debug/ferros`, `bash demo_ferros.sh` |

Saved results: `out/<crate>/*.txt`, `move/out/*.json`, `shapes/*.txt`.
