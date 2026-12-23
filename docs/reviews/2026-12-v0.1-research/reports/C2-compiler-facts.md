# Track C2: a compiler-facts layer for Ferros

Date: 2026-12-22. macOS arm64. Ferros 0.1.0-beta.3 (Homebrew) and a hacked build of commit 7128e489.
Compilers: 1.100.0 for debuggees, nightly-2026-12-22 (rustc 1.103.0-nightly, bd0fb336e) as oracle.
Code and commands: `~/ferros-v01-research/spikes/C2/README.md`.
Everything is **Observed** (I ran it or read the source) unless marked **Sourced** or **Inferred**.

## Conclusions

1. **Moved values can be marked correctly on stable Rust, without nightly.** A helper built on rust-analyzer's published crates produced "moved at line N" facts for ripgrep, just and mini-redis. All 8,860 such marks at positions it shares with the compiler's own dataflow agree with it; none was on a live variable. A hacked Ferros used the facts at the stops in `moved.rs`.
2. **Ship only the "moved/dropped at line N" mark at first.** The weaker marks are not safe: "partly moved" was wrong in 144 of 1,269 cases, and "not assigned" also had false marks (344 across the three crates).
3. **Async functions are the main gap.** rust-analyzer cannot lower `async` bodies, so they get no facts. Only the nightly compiler tool handled them.
4. **rust-analyzer is a moving dependency.** It deleted its own borrow checker on 2026-08-05, calling it "both hopeless and not important" ([PR 23043](https://github.com/rust-lang/rust-analyzer/pull/23043), **Sourced**). The spike uses its MIR and my own dataflow. That needs a separate, optional, version-pinned helper process.
5. **The std-layout problem has a cheaper fix, and it should come first.** Compiling a probe with a given toolchain and letting Ferros print it takes 0.4 s. It flags the Rust 1.101 break at once: 22 of 40 values print differently. No Ferros CI job builds with beta or nightly today.
6. **`LC_UUID` does not prove that facts match a binary.** It stayed the same after one source edit and changed when only `--emit` changed. Crate id plus source hashes plus object-file times classified all eight test cases correctly.
7. **Do not use `RUSTC_BOOTSTRAP=1`.** Nothing recommended here needs it, with one caveat: rust-analyzer's project loader sets it internally for some queries.

## 1. The problem, checked in both debuggers

| Stop in `moved.rs` | Ferros beta.3 | LLDB (`rust-lldb`) | Truth |
|---|---|---|---|
| line 10, `a` | `[3472328425649555523, 0, ...]` | same garbage, `size=3` | moved at line 8 |
| line 13, `s` | `"CHURN000\0\0\0\0\0"` | not reached in my run (it stopped three times on line 10) | dropped at line 11 |
| line 17, `m` | `Text("\n\0\0\0\0")` | not reached | payload moved at line 15 |
| line 19, `late` | `<unavailable: vector length ... exceeds capacity>` | not reached | never assigned |
| line 23, `map` | `{1: "one"}`, same as `map2` | not reached | moved at line 22 |

These are **silently wrong**, except `late`, which was caught only because its garbage length was implausible. The `map` row is the subtle one: the bytes look perfect, but the program no longer owns them through that name.

## 2. Spike 3a: move and init state

### Results on hand-written truth

`cases.rs` has 30 stops and 53 checked variables: loops, conditional and partial moves, shadowing, closures, `?`, generics, re-initialisation and an async fn. Facts are joined to a live frame by file, line and column from `ferros --json`. All but the syntax-only run were repeated from the caller's frame, with the same totals.

| Source of facts | Correct | Missed | Vague | No fact | False | Needs |
|---|---|---|---|---|---|---|
| Nightly `rustc_private` dataflow | 53 | 0 | 0 | 0 | 0 | pinned nightly + `rustc-dev` |
| rust-analyzer crates | 48 | 0 | 1 | 4 (async) | 0 | `rust-src` |
| Stable `--emit=mir,llvm-ir` text | 45 | 4 | 0 | 4 (async) | 0 | recompile |
| Syntax only (`syn`) | 42 | 4 | 0 | 5 | 2 | nothing |

I corrected the fixture and one expected value after the first run. Several markers shared a line with earlier code, and I had wrongly expected `r` to survive `r?`.

### Results on real crates, against the nightly oracle

| | ripgrep | just | mini-redis |
|---|---|---|---|
| rust-analyzer "moved" marks / on a live variable | 4,231 / **0** | 4,482 / **0** | 147 / **0** |
| Share of oracle moves found, at shared positions | 85% | 89% | 76% |
| Oracle positions that rust-analyzer also has | 49% | 53% | 24% (async) |
| Syntax-only marks / on a live variable | 14,702 / 8,187 | 28,928 / 13,379 | 909 / 447 |
| Same, only types with drop glue / live | 4,422 / 49 | 7,662 / 803 | 446 / 0 |

- A position without a fact gets no mark, so today's behaviour remains there. I did not measure how often a real breakpoint lands on such a position.
- "Agrees with the oracle" compares two static analyses. Only the 53 fixture values were also checked in a live process.

### Judgement of each source

**(i) Stable compiler text.** Better than expected, but not the one to build on.
- `--emit=mir` has scopes, `debug x => _n`, moves, drops and drop flags, but no statement positions on stable.
- `--emit=llvm-ir` is also stable. It keeps the same block names (`bb3`) and has a line and column on almost every instruction, so the two texts can be joined.
- The text is MIR after drop elaboration and optimisation. Even in a dev build some moves have become copies (`eat::<String>(copy _6)`), which explains the 4 misses. I saw this on 1.96, 1.98, 1.99, 1.100.0 and the 1.101 beta.
- On four ripgrep crates it had 12 false marks in the `ignore` crate, out of 1,001. I did not find the cause.
- The file itself says it is "intended for human consumers only and is subject to change without notice".
- Drop flags appear as unnamed stack slots in LLVM IR (`%_7`) with no debug entry, so DWARF cannot resolve a "maybe moved" at run time.
- Coroutine MIR names the saved fields per suspend state, but the variables sit behind a pointer. My parser skips them.

**(ii) Nightly `rustc_private`.** The best facts, and the wrong thing to ship.
- It ran on the source of a program built with 1.100.0, and its positions matched that binary's line table.
- My first draft failed to compile on three renamed or changed compiler APIs, which shows the upkeep.
- `rustc_public` is in this nightly's sysroot. From its source, it offers bodies with spans, scopes, and trait and impl lists, but no dataflow. `body()` returns the optimised MIR, so it has the same move-to-copy loss.
- One defect in my tool: `just` took 26.5 s and wrote 123 MB, probably because it stores every variable at every position (**Inferred**). The other crates took under a second each.
- Keep it as a **development oracle**, never as a user dependency.

**(iii) rust-analyzer crates.** The recommended source.
- Works with stable. Its operands are nearly all written as `Copy`, so the spike asks the trait solver whether each type is `Copy`.
- `rust-src` is mandatory. Without it, `u64` is not known to be `Copy` and plain integers got false "moved" marks. The spike now emits nothing in that case.
- **Side effect:** its loader runs `rustup component add rust-src` by itself. It did this to the shared 1.100.0 and 1.99 toolchains during my runs. I removed both components afterwards. A shipped helper must block this and ask the user.
- `await` and async blocks return "not supported". Without build scripts and proc macros loaded, generated code is not covered.
- Cost: 180 locked packages, 69 s to build at `-j4`, a 23 MB binary, minimum Rust 1.98, and roughly weekly releases with no stable API.

**(iv) Syntax only.** Rejected. About half its marks are false, because it cannot tell a copy from a move.

### In Ferros

The hack adds one file to the CLI and touches `locals` and `print` (`ferros-overlay.patch`). Built and run entirely on 1.100.0:

```
(ferros) print s
s: alloc::string::String = <moved at line 11> stale bytes: "CHURN000\0\0\0\0\0"
(ferros) print map
map: ...HashMap<...> = <moved at line 22> stale bytes: {1: "one"}
```

Live variables (`c`, `map2`) stay unmarked. The partly moved `m` is left unmarked on purpose. `drop(s)` reads as "moved", which is what the language does.

In an optimised build of `cases.rs`, 12 of 19 stops had facts. Most of the moved variables there were already reported unavailable, so the feature matters mainly for dev builds.

## 3. Spike 3b: traits

Fixture: `traits/src/main.rs`, stopped in `main`.

| Question | rust-analyzer | rustdoc JSON | Symbols in the binary |
|---|---|---|---|
| `Sq` implements? | Clone, Debug, PartialEq, Shape, Send, Sync; not Copy, Display | same explicit impls | Debug, Shape |
| `Wrap<Sq>: Shape`? | yes, proves the bound for this exact type | lists the generic impl only | yes |
| `Unused: Debug`? | yes | yes | **no symbol** |
| Type inside `Box<dyn Shape>` | cannot know | cannot know | Ferros already shows `Circle`, from the vtable |

- The two sources answer different questions. rust-analyzer says what a type **implements**. The symbol table says what is **linked and could be called**, for example `_RNvXs2_...Sq...5Debug3fmt`. A future "call Debug" feature needs the second, and Ferros can get it without any compiler facts.
- rustdoc JSON needs nightly or `RUSTC_BOOTSTRAP` (format version 61 here). It has no function bodies, so it cannot name a local's type.
- `.rmeta` is unusable from outside: nightly refused to read a 1.100.0 file, and 1.99 rejected it as an incompatible version.
- After loading, a trait answer took about 0.3 s for the first variable and under 1 ms for the others.

## 4. Spike 3c: proving the facts match the binary

| Candidate | Finding | Use |
|---|---|---|
| Crate id in v0 symbols (`Cs24a8HHXJo7j_`) | Changes with profile, compiler and workspace wrapper; **not** with source edits | Required, not enough |
| `LC_UUID` | Same after appending an unused function; different when only `--emit` changed | Hint only |
| `N_OSO` time field | **Always 0** in these rustc-linked binaries | Useless |
| Modification time of the object files named by `N_OSO` | Works while they exist; absent for packed or stripped builds | Shows a source is newer than the build |
| Source checksum in DWARF | None on macOS, even with `-Cdwarf-version=5`; only the LLVM IR text has an MD5 | Not available |
| Source content hash stored with the facts | Works | Main check |
| SVH in `.rmeta` | Not readable by another compiler version; not tested further | No |
| Dep-info `.d` | Lists the crate's sources | Input for the hashes |
| Cargo JSON messages | Not tested | - |

`identity/demo.sh` gives these answers:

| Case | Answer |
|---|---|
| Untouched | match |
| Edited, not rebuilt | stale: main.rs changed after the facts were made |
| Edited and rebuilt, old facts | stale: same reason |
| Source restored, binary still from the edit | unknown: main.rs was written after the binary was built; rebuild |
| Rebuilt from restored source | match |
| Other profile / other compiler | stale: compiled with other features, profile or compiler |
| Same source, extra `--emit` | match, although the UUID differs |

The rule: on anything but "match", show no marks and say why once. Limits: this relies on file times, and it does not cover files read by macros or build scripts unless they are in the source list.

## 5. Spike 3d: std layouts

| Approach | Would it have caught 1.101? | Verdict |
|---|---|---|
| Self-check: build a probe with toolchain X, let Ferros print it, compare with the pinned output | Yes: 22 of 40 differ on beta-2026-12-13 and the nightly, 0 on 1.99 | **Do first**, 0.4 s per run |
| DWARF shape manifest per toolchain (`rustc --emit=obj`, no link or run) | Yes: `typedef usize`, `alloc::rcs::*`, `BoxRaw` | Good for explaining a break. Noisy as a gate: 1.99 to 1.100.0 changed 10 shapes and broke nothing |
| Reading DWARF more structurally | Partly: the `usize` typedef yes, moved `Rc`/`Arc` paths no | Do as part of the 1.101 fix |
| `rust-src` parsing, or the sysroot's `lldb_providers.py` as oracle | Not tested | Lower value: the probe tests the real result |

The same check can run on a user's machine the first time Ferros sees an unknown compiler version. It can then say "Ferros has not been verified with rustc 1.101; these types may print raw". The current failure is at least visible: values print as raw fields with `<unrecognized layout>`.

This is urgent: 1.101 is due on 2026-12-24.

## 6. Cost and stability

| Mechanism | Status | Works on stable | What breaks | Second compile? | Fallback |
|---|---|---|---|---|---|
| Std self-check | uses stable outputs only | yes | nothing; it detects breaks | tiny probe | skip it |
| rust-analyzer helper | internal API, published crates | yes, with `rust-src` | any release, about weekly | no | no marks |
| `--emit=mir,llvm-ir` | flags stable, text format not | yes | text changes | yes | no marks |
| `rustc_private` | internal | no | most nightlies | yes, a check pass | not shipped |
| `rustc_public` | unpublished | no | not applicable | yes | not shipped |
| rustdoc JSON | unstable | no | format bumps | yes | not needed |
| `RUSTC_BOOTSTRAP=1` | permanently unstable | it is the bypass | anything | - | do not use |

- **rust-analyzer, one function on demand:** 3.1 to 4.2 s and 1.0 to 1.4 GB of memory on the three crates. **Whole workspace:** 8 s (mini-redis), 13 s (ripgrep), 53 s and 6.3 GB (just). On demand is the only sensible mode.
- **Extra emits on ripgrep** (58,000 lines, `-j4`, one cold run each): cold build 5.3 s to 6.1 s, rebuild after touching two files 0.6 s to 0.5 s, plus 230 MB of text.
- **User's build:** `cargo rustc -- --emit=...` built in its own unit, and the next plain `cargo build` was still fresh. A `RUSTC_WORKSPACE_WRAPPER` changes the crate id, so the wrapped binary is a different build.
- **A correction to the C report:** setting `RUSTC_BOOTSTRAP=1` did not cause a rebuild in my one-crate test; Cargo reported `Fresh`. The reason to avoid it is the lost stability guarantee, not the cache.
- rust-analyzer's `project_model` crate sets `RUSTC_BOOTSTRAP=1` for three queries (Cargo config, build dependencies, target data). The helper inherits that unless it supplies its own project description. The user's build is not affected.

## 7. Recommended architecture

- **Process boundary:** a separate, optional helper binary, `ferros-facts`. In-process is wrong: over 1 GB of memory, 180 packages, internal APIs, and a crash would take down the debug session.
- **Protocol:** the debugger asks for one function (`file:line`) and the helper stays alive for the session. Replies are versioned JSON. For each function: file, line range, variables in declaration order, and state before and after each position. Each reply carries the crate id and source hashes from section 4.
- **`ferros-mir`:** use the empty crate for the format-neutral part: the reply types, the match check and the position lookup. Rename it if the name misleads. It needs `serde` only.
- **`ferros-core`:** no change to its rules. It already supplies file, line, column and declaration order. The front ends or the controller merge the marks into the protocol's variable, as a new optional field rather than text inside `value`.
- **Helper crate:** outside the default workspace build, with every `ra_ap_*` version pinned exactly.
- **Oracle:** keep the nightly tool as a scheduled check that compares the helper with the compiler on a few real crates. A single "moved" mark on a live variable fails it.

### Stages

1. **Std self-check** in CI against beta and nightly, then on first use of an unknown toolchain. Needs no facts layer.
2. **Moved marks**, opt-in, for non-async code: only "moved at line N", only on a proven match, silent otherwise.
3. **Trait answers** from the same helper, with "linked" status from the symbol table.
4. **Later, if demand is shown:** async bodies, partial moves, "not assigned". Async needs either rust-analyzer support or a compiler interface that works on stable.

### Questions it answers, in priority order

1. Can I trust this value, or was it moved or dropped, and where?
2. Does Ferros understand this toolchain's std types?
3. Are these facts from the binary I am running?
4. Which traits does this value's type implement, and is its `Debug` code linked in?

**Go or no-go for stage 2:** a go as an opt-in experiment. Reconsider it if rust-analyzer removes MIR lowering as it removed borrow checking. That risk is real, and no stable replacement exists today.

## 8. Not tested, and side effects

- Not tested: workspaces with several versions of one crate, `cfg`-dependent code under non-default features, macro-generated functions sharing one position, inlined frames in depth, Linux, and reuse of a long-lived helper process.
- Timings are single runs on a shared machine with load averages between about 3 and 8.
- I updated the modification times of `lib.rs` and `main.rs` files in `corpus/ripgrep`, `corpus/just` and `corpus/mini-redis`; their contents are unchanged.
- `rust-src` was present on 1.100.0 from about 17:19 to 17:30 and briefly on 1.99. Another track that built or debugged with those toolchains in that window may have seen local std source paths instead of `/rustc/<hash>` paths.
- Nothing else was installed. Nothing was committed or pushed. The Ferros hack remains uncommitted in my worktree.
