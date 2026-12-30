# Carnage for Ferros development: evaluation, 2026-12-29

## 1. Verdict: keep watching, don't adopt

On Ferros today carnage makes the loop slower. With no changes to Ferros, every workspace check falls back to cargo and costs more than plain cargo (2.37 s vs 1.72 s for a `ferros-core` edit, 0.84 s vs 0.22 s for `ferros-mcp`). With a one-line workaround, 40 random real hunks from Ferros history took 47.2 s through carnage on stable and 48.6 s with the nightly driver, against 27.4 s for `cargo check --workspace` and 21.6 s for `cargo check -p`. CPU went the same way (48.0 and 54.8 s vs 29.1 and 20.5 s). Hot patching never ran and structurally can't help Ferros yet; no test loop got faster. What works is good: the resident driver checks an eligible body edit in 0.16 s against 0.48 s, and carnage never disagreed with cargo on whether code compiles (98 of 98 comparisons). It is worth another look when the triggers in section 7 land. If you want something now, `cargo check -p <crate>` gives stable carnage's best case with no daemon.

## 2. Setup and which modes ran

| | |
|---|---|
| Machine | Apple M4, 10 cores, 16 GB, macOS 27.2 |
| carnage | `8207be1` (2026-12-29), v0.2.0, release build. `853495d` landed during the run; only the three repros in section 8 were rerun on it |
| Ferros | `trunk` `d6bdcc51`, 13 workspace crates |
| Toolchains | 1.100.0 (pinned); separately `nightly-2026-12-22` (1.103.0) with `carnage-driver`. Both in a scratch `RUSTUP_HOME` |
| Workaround A | `println!("cargo::rerun-if-changed=build.rs");` in `ferros-macos/build.rs`. Scratch copies only. Used in every carnage result below unless marked *stock* |

| Mode | carnage's own fixture | Ferros | Cause when it did not run |
|---|---|---|---|
| `daemon-body-only` (stable) | yes | Only with `-p ferros-core`, or with workaround A | `ferros-macos/build.rs` prints no `rerun-if-*` line. Since #11 that marks the whole workspace "dynamic or missing include!" |
| `daemon-driver-targeted` (nightly) | yes | Same condition | Also misses methods whose `impl` is in a different module from the type (529 of 2,649 inherent methods, by text scan) |
| `daemon-symbol-direct` (new pub item) | not tried | yes, with workaround A | |
| `daemon-hot-patch` | Only after removing a nested custom macro from the fixture's tests | never | Three layers: inherited `[lints]` (upstream #5, confirms your guess); then `ferros-fixtures`' build script, whose `asm/` and `c/` inputs are not copied; and only top-level functions in `lib.rs` can be patched. Ferros has 9 functions in `lib.rs` files |
| `daemon-callgraph-scoped` tests | yes | `ferros-test-affected` only | One custom macro in any test of the crate or its dependencies disables it: `json!`, `tracing::warn!` |

## 3. Results

Wall time is median (range), in seconds. CPU includes the daemon, its children and the driver. Memory is the peak physical footprint of the process tree plus the daemon. Runs were serial, each on a new edit, with the tool order rotated and a warm-up run dropped.

### Checks (5 or 6 runs; recheck 8)

| Edit | `check --workspace` | `check -p` | carnage stable | carnage + driver | carnage mode |
|---|---|---|---|---|---|
| Private fn, `ferros-core` | 1.52 (1.51-1.54), cpu 1.91 | 0.48 (0.48-0.61), cpu 0.47 | 0.49 (0.49-0.60), cpu 0.49 | **0.16 (0.15-0.16), cpu 0.15** | body-only / driver |
| Same, another file (recheck) | not run | 0.50 (0.48-0.52) | 0.50 (0.49-0.54) | **0.16 (0.16-0.17)** | body-only / driver |
| Method, `impl` beside its type | 1.52 | 0.49 | 0.50 | **0.17** | body-only / driver |
| `pub` method, `impl` in another module | 1.53, cpu 1.91 | 0.49, cpu 0.48 | 0.51, cpu 0.50 | 1.16 (1.15-1.18), cpu 1.64 | body-only; driver tried, then discarded |
| `ferros-mcp` body | 0.21 | 0.14 | 0.05 | **0.02** | body-only / driver |
| `ferros` binary body | 0.49 | 0.47 | 0.33 | **0.12** | body-only / driver |
| Test-only | 1.37 | 0.44 | 0.44 | 0.44 | test-only; like `cargo check`, it doesn't compile the test |
| Trait impl body | 1.76 (1.57-1.93), cpu 2.11 | 0.57 (0.49-1.37) | 2.91 (2.78-3.81), cpu 3.33 | 2.81 (2.66-3.07), cpu 3.27 | fallback |
| New `pub fn` | 1.68 (1.66-1.95) | 0.54 | 1.18 (1.13-1.32) | 1.15 (1.11-1.21) | symbol-direct |
| *Stock*, private fn | 1.72 (1.56-1.80), cpu 2.05 | 0.52 | 2.37 (2.14-2.42), cpu 2.67 | 2.16 (2.12-2.53), cpu 2.63 | fallback |
| *Stock*, `ferros-mcp` body | 0.22 | 0.15 | 0.84 | 0.84 | fallback |

- On stable, carnage ties `cargo check -p` on `ferros-core`. Its gain over `--workspace` is the narrower scope.
- `cargo check` on the nightly is no faster (0.47 for `-p`, 1.48 for the workspace), so the driver's gain is real and not the toolchain.
- Peak memory for a `ferros-core` check: 280 MB for `-p`, 354 for the workspace, 373 for carnage stable, 139 for the driver.

### 40 random real hunks (last 70 source commits, reversed onto HEAD, one at a time)

| | Total wall | Median | Total CPU |
|---|--:|--:|--:|
| `cargo check --workspace` | 27.4 | 0.59 | 29.1 |
| `cargo check -p <crate>` | 21.6 | 0.47 | 20.5 |
| carnage stable | 47.2 | 0.89 | 48.0 |
| `cargo check -p`, nightly | 20.3 | 0.44 | 20.2 |
| carnage + driver | 48.6 | 1.07 | 54.8 |

carnage beat the workspace check on 13 of 40 hunks (stable) and 10 of 40 (driver). 19 of 40 fell back. Half the hunks don't compile on their own; on the 20 that do, carnage took about twice the workspace check (32.6 and 33.1 s vs 15.9).

### Tests (3 runs; 5 for `ferros-test-affected`)

| Edit (scope) | `cargo test -p --tests` | nextest `-p --all-features` | carnage stable | carnage + driver | `just test-affected` |
|---|---|---|---|---|---|
| `ferros-core` pub body | 8.62 (8.55-9.58), cpu 24 | 9.85 (8.71-10.24), cpu 28 | 8.23 (8.09-8.50), cpu 24 | 6.91 (nightly cargo: 7.01) | 29.75, cpu 86, 7 tests |
| Test-only, `ferros-core` | 4.53 (3.39-4.66) | 5.08 (4.88-5.95) | 4.39 (3.96-4.90) | 4.13 (3.50-4.13) | 7.37, 1 test |
| Trait impl, `ferros-core` | 6.27 (5.66-6.55) | 7.17 (6.65-7.37) | 6.64 (6.22-6.90) | 5.61 (4.81-5.80) | 23.69, 5 tests |
| `ferros-mcp` body | 0.40 | 0.61 | **3.90** | **8.72** (nightly cargo: 0.41) | 3.62, 12 tests |
| `ferros` binary, one test thread | 12.28 (11.96-12.82) | 6.87 (parallel) | 12.51 (12.02-13.47) | 11.21 (10.69-11.60) | 6.75, 4 tests |
| `ferros-test-affected` body | 2.75 | 3.08 | **6.69** | **10.31** (nightly cargo: 2.32) | not run |

- All carnage rows are full fallbacks except the last, which is `daemon-callgraph-scoped` and selected all 86 tests.
- The first three rows and the `ferros` row are within noise of cargo on the same toolchain. There is no nightly cargo baseline for the test-only, trait and `ferros` rows, so their driver column can't be read as a gain.
- `just test-affected` is not the same test set: it also builds and runs the integration tests the edit can reach.
- **What faster compiling could buy.** For the `ferros-core` body edit, 425 tests execute in 0.21 s of 8.62 s, so about 98% is compiling and linking. A working hot-patch path would be a large win there. For `ferros` under nextest, execution is 3.9 of 6.9 s, which caps any compile gain at about 2.3x.

### Overhead, start-up and size

- After each fallback the daemon re-parses the whole workspace with `syn` about six times, roughly 0.5 s per pass (sampled profile). That is 0.6-1.2 s per check and 2.8-3.5 s per test run outside `gate_ms` and `rustc_ms`; 7-8 s with the driver, which I did not profile.
- Daemon cold start: 27-29 s with empty caches, 4-5 s and 4-6 CPU s after that.
- Daemon footprint: 78 MB at start. After a long test session the stable one was at 742 MB; the other was 178 MB plus 65 MB for its driver. One observation each.
- Disk: 0.8-1.2 GB per worktree on top of `target/`, plus a shared 458 MB dependency seed.

## 4. Correctness and coverage

- **Checks: 0 disagreements with cargo in 98 comparisons** (18 injected edits, plus 40 real hunks in two configurations).
  - 18 injected edits (9 kinds, stable and driver): type, method type, borrow, move, non-exhaustive match and `forbid(unsafe_code)` errors were all caught with cargo's error, still caught on an unchanged repeat, and cleared on repair. Two lint cases and a type error in a test body pass in both tools.
  - 40 real hunks: same pass or fail as `cargo check --workspace` in both configurations. `cargo check -p` passed 2 that the workspace check rejects.
- **Tests:** 6 known test-breaking changes from `crates/ferros-test-affected/sample/`, two of them `ferros-core` edits that break `ferros` tests. Every recorded failure was reported for the crates I ran. All ran the full crate suite, so this does not exercise carnage's test selection.
- **Upstream open soundness reports** (#3, #6, #7, #8, #9, #12) were read, not retested.
- **Coverage against `just test`:** `carnage test -p` runs the same 1,714 tests crate by crate, but never the 93 doctests. It has no `--all-features` or nextest option.
- **Process isolation:** carnage always uses `cargo test`. `ferros` unit tests fail there at random (3 to 39 of 801, same with plain cargo) and pass with `--test-threads=1` or nextest. Without that flag carnage can't hold a green baseline for `ferros`.
- **Integration tests can run:** `carnage test -p ferros-tests` signed and ran them; 1,079 of 1,080 passed. The failure counts process-wide Mach calls, so it needs its own process. Fail-fast then skipped the 281 `portable` tests. *Added while archiving:* the same command later passed all 1,361, so that failure is intermittent.
- **Unscoped `carnage test` fails** on unused dependencies in `ferros-fixtures`. Plain `cargo test --workspace` fails the same way, so this is Ferros's setup, not carnage.

**How often real edits qualify.** I ran carnage's own gate code over 314 commits since 2026-12-10:

| Unit | Passes the gate |
|---|--:|
| Whole commits | 3.8% of 314 |
| Files within a commit | 14.8% of 2,674 |
| Single hunks, applied alone | 37.1% of 9,155 (27.5% body, 9.6% test-only) |
| Functions in the 30 most-edited source files | 76.3% of 990 |

Agents edit in units between a hunk and a file, so expect something between 15% and 37%. New functions, type changes, imports and trait impls are what push edits out.

## 5. Fit with parallel agents and existing tooling

- Results weren't promising, so I did not run two worktrees at once. Interference is untested.
- Fixed cost per worktree: one daemon, about 1 GB of disk, and a 4-5 s start.
- Compile permits: a fallback `cargo` started through `scripts/permits.sh` does get Ferros's jobserver. From the source, direct `rustc` checks and call-graph-scoped `cargo test` use the daemon's environment, so they would only see permits if the daemon was started under them.
- `just test-affected` already picks tests more precisely (1 to 16 unit tests for the edits above, plus integration tests across crates). Its cost is building the test binaries, which carnage doesn't reduce today.
- carnage does not replace clippy, doctests, nextest or `just check`.

## 6. Upstream changes since `bbfdf03b`, and the prior run

Eight commits. What mattered: #11 (build-script contract, streaming AST passes) and v0.2.0.

| Prior lead | Now |
|---|---|
| `hot_runner` false, cause unknown | Confirmed: inherited `workspace.lints` (#5, still open), then two more blockers |
| Driver didn't build on 1.103 | Fixed |
| Body check 0.58 vs 1.85 s | 0.49 vs 1.52 s, but only with `-p` or workaround A. **Stock Ferros now falls back every time**, because of #11 |
| Fallback about 2x cargo, 1.8 s unaccounted | 1.4x on a stock `ferros-core` edit, 1.7x for a trait edit, 3.8x for `ferros-mcp`. The unaccounted time is whole-workspace re-parsing |
| Test-only edit 4.6 s for one test | 4.4 s, now running all 425 (macro guard) |
| Workspace test fails on `unused_dependencies` | Same, and plain cargo does too |
| Symlinked daemon looks stopped | Not reproduced |

## 7. Red team and open questions

**The case for adopting:** the driver is 3x faster and uses a third of the CPU on eligible edits, 76% of functions in hot files are eligible, and it never gave a wrong answer. **Why it fails:** it saves 0.32 s when it hits and costs 0.7 s (split `impl`) to 2.3 s (fallback) against `check -p` when it doesn't. The 40-hunk replay was my attempt to rescue it, and it took 1.8x as long as the workspace check.

**Rechecked:** the stable tie and the driver's 3x, on another function in another file (8 runs, same numbers); the fallback cost, in three separate batches.

**Possible harness artifacts**
- Edits insert a `black_box` line. The replay uses real hunks to cover this.
- Reversed hunks remove recent code, so half don't compile alone. The compiling subset gives the same ranking.
- The replay leaves out `ferros-tests` and `ferros-lints`.
- An extra idle carnage daemon was left running in the stable tree for part of the later batches. The recheck numbers match the earlier ones, so I see no effect.
- Test rows have 3 runs, and several overlap. I call those ties.
- One integration test failed while recording the coverage map, so `just test-affected` used a map finished from that run's profiles.
- A bug in my repro script deleted my own scratch installs after all timing was done. I rebuilt the same commits for the repros in section 8.

**Look again when** the build-script fallback is fixed, the hot runner supports inherited lints and functions outside `lib.rs`, and one macro no longer disables test scoping. The number to beat is 8.6 s for a `ferros-core` test loop.

**Open:** two worktrees at once; whether daemon memory keeps growing; how well test selection works on a crate that qualifies.

## 8. Draft GitHub issue for carnage (not posted)

Checked against issues #1-#14 and `853495d` just before writing.

> **Title:** A build script without `rerun-if-*` sends every check to `fallback-full`, plus two smaller findings from a 13-crate workspace
>
> I tried carnage on [Ferros](https://github.com/JamalLyons/ferros), a 13-crate debugger workspace (Apple M4, macOS 27.2, Rust 1.100.0, and nightly-2026-12-22 for the driver). When the fast path runs, it's excellent: the driver checks a body edit in a large crate in 0.16 s where `cargo check -p` takes 0.48 s. Across 18 injected edits and 40 real hunks, `check` never disagreed with Cargo. These three things kept me off that path. All reproduce on 8207be1 and 853495d.
>
> ### 1. One build script with no `rerun-if-*` output disables fast checks for the whole workspace
>
> ```sh
> mkdir -p a/src b/src
> printf '[workspace]\nresolver = "2"\nmembers = ["a", "b"]\n' > Cargo.toml
> for p in a b; do printf '[package]\nname = "%s"\nversion = "0.1.0"\nedition = "2021"\n' $p > $p/Cargo.toml; done
> printf '[dependencies]\na = { path = "../a" }\n' >> b/Cargo.toml
> printf 'pub fn add(x: i64, y: i64) -> i64 {\n    x + y\n}\n' > a/src/lib.rs
> echo 'pub fn two() -> i64 { a::add(1, 1) }' > b/src/lib.rs
> echo 'fn main() {}' > b/build.rs
> carnage daemon -w . &      # wait until it listens
> sed -i '' 's/x + y/y + x/' a/src/lib.rs
> carnage check --json -w .
> ```
>
> **Expected:** `daemon-body-only`. I get this without `b/build.rs`, or when it prints `cargo::rerun-if-changed=build.rs`.
> **Actual:** `fallback-full`, `workspace uses dynamic or missing include!(...)`, though nothing uses `include!`.
>
> `parse_build_script_rerun_entries` returns `None` when there are no directives, and `collect_extras` then adds the package to `dynamic_include_crates`. Only `b` has the script and only `a` was edited. Cargo's default in that case is to watch the package's own files, so could `b` be treated that way, or the fallback be limited to edits in `b`? A reason that names the package and its build script would also have saved me a while.
>
> On Ferros this makes `check` slower than Cargo for every edit: 2.37 s against 1.72 s for `cargo check --workspace` (medians of 5).
>
> ### 2. A failing hot-patched test aborts the daemon when the Cranelift component is installed
>
> Same workspace without `build.rs`, a test `assert_eq!(add(1, 2), 3)` in `a`, and a nightly with `rustc-codegen-cranelift`:
>
> 1. Start the daemon with `CARNAGE_HOT_RUNNER_WAIT_SECS=120` and run `carnage test -w .`.
> 2. Change the body to `x + y + 0`: `daemon-hot-patch`, passes.
> 3. Change it to `x - y`: the daemon dies.
>
> ```text
> fatal runtime error: Rust cannot catch foreign exceptions, aborting
> carnage test requires running daemon (`carnage daemon -w <dir>`): unexpected EOF from daemon before final response
> ```
>
> **Expected:** a normal test failure. The exit code is still non-zero, and the next run falls back to `cargo test` and reports the failure, so nothing passes wrongly. I tried this on a copy of `fixtures/bench-ws` too: it aborts whether carnage was built with stable or with that same nightly (the message is then "panics generated by a different instance of the Rust standard library"). With `CARNAGE_NO_CRANELIFT=1`, or on stable, all 8 failures are reported correctly.
>
> ### 3. The driver misses a method when its `impl` is in a different module from the type
>
> With `pub struct T(pub i64);` in `lib.rs`, editing a method of `impl T` in `lib.rs` gives `daemon-driver-targeted`. Editing one in `other.rs` (`use crate::T; impl T { .. }`) gives `daemon-body-only`. The driver runs first and its result is thrown away, so in a large crate this costs more than having no driver: 1.16 s against 0.51 s on the stable daemon.
>
> I think it's the name comparison: `def_path_str` prints such a method as `other::<impl T>::there`, which `def_path_matches_target` can't match with `T::there`. I read that from the source and did not print the path.
>
> ### Smaller notes
>
> - `fixtures/bench-ws` itself doesn't hot-patch for me. `vec![make_record!(..)]` in `bench-core`'s tests trips "unresolved custom macro", so each edit runs all 11 tests (about 0.9 s). Replacing the macro calls with struct literals gives `daemon-hot-patch` in 11-72 ms. In Ferros, `json!` and `tracing::warn!` in tests have the same effect, also on crates that only depend on the one using them.
> - Hot patching only covers functions in `lib.rs`. Moving `compute_score_inner` to `score.rs` turns `daemon-hot-patch` into `daemon-callgraph-scoped`. A line in the docs would help.
> - With #5 patched locally, the hot runner next failed on a build script that reads `asm/` and `c/` next to `src/`, because those folders aren't copied.
> - After a fallback, a profile shows about six whole-workspace `syn` passes (`SymbolIndex`, `CallGraph`, the macro audit). On about 200k lines that adds roughly 3 s to each `test -p`.

## Files

Raw data is in [`results/`](results/), logs in [`logs/`](logs/), and the harness in [`scripts/`](scripts/). [`README.md`](README.md) says how to run it again.
