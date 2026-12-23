# Ferros v0.1: from good beta to a debugger Rust users can rely on

Research report, 2026-12-22. Ferros `0.1.0-beta.3` (Homebrew) and commit `7128e489`, macOS 27.2.1, Apple M4. Nothing in this report has been implemented.

Every claim carries one of three labels. **[O]** observed: run or read in the code for this report. **[S]** sourced: read in a primary source listed in the appendix. **[I]** inferred: a judgement from those facts. "LLDB" is Xcode's LLDB or `rust-lldb`, as stated.

## 1. Verdict

**Ferros is already a good debugger for ordinary dev builds on Apple Silicon. It is not yet one to rely on, and the reasons are not the ones we expected.** The core (breakpoints, stepping, unwinding, values) held up: in 13 real projects and several thousand generated values, the only wrong values we found on supported compilers were ones LLDB gets wrong too: moved variables, and one compiler error. **[O]** What fails is the edge between Ferros and everything around it:

1. **The toolchain moves under it.** Rust 1.101, due 2026-12-24, turns 19 of 41 standard-library values in our test into raw fields, and makes `query v | len` answer `0`. **[O]**
2. **It can kill a program it only attached to.** Closing the terminal, or `SIGTERM`, kills the attached program in the REPL, JSON, RPC and DAP modes. The terminal UI already handles this correctly. **[O]**
3. **`ferros run` and `ferros test` do not run what Cargo runs.** They drop Cargo's environment and working directory, so a program that links a Rust dylib does not start, and a passing workspace test fails. **[O]**
4. **Real process behaviour breaks it.** A program that calls `exec` dies with signal 5. Every child exit stops the debugger, and a forked child that reaches a breakpoint loops for ever. **[O]**
5. **It refuses breakpoints in a Rust library loaded by a program without debug info**, such as a Python extension or a procedural macro. **[O]**

None of these needs a new platform, an expression evaluator or compiler internals. A v0.1 for Apple Silicon only is honest and reachable. Its promise should be narrow, written down and tested.

"Any Rust program, on any machine, correctly" is not a claim anyone can test. Section 2 gives a definition that can be.

## 2. The v0.1 contract

### What "any" and "correct" mean

- **Any Rust program** means: any program `cargo run` or `cargo test` can start on an Apple Silicon Mac, built by a stable `rustc` from the last year with debug info in a form Ferros reads, and that macOS lets a debugger control. It also covers a Rust library built that way and loaded by another program, such as Python or `rustc`.
- **Correct** means: Ferros shows what the debug info and memory say, or says that it cannot and why. It never fills a gap with a guess.
- **The limit of correct:** debug info itself can be wrong. We found one case. In a build at `opt-level = 1`, `rustc` 1.100.0 says a parameter is still in register `x2` one instruction after `adds x2, x2, x8` overwrote it. Ferros and LLDB both print `5`; the true value is `0`. **[O]** No debugger can promise more than its debug info. The documentation should say so.

### The promises

Each line has a test that could prove it false.

| # | Promise | Test that could disprove it | Today |
|---|---|---|---|
| C1 | On stable `rustc` from the oldest supported release (1.92 today) to the newest, the std types listed in the values guide print correctly in a dev build. Raw fields count as a failure | The value areas on oldest, middle, stable **and beta** toolchains | Fails on 1.101 |
| C2 | An unverified compiler is announced, and a value Ferros cannot decode is an error or raw fields, never a wrong answer | Build the std probe with a newer toolchain; print, index, compare and query every value | Fails (`len` is `0`) |
| C3 | Ferros never ends a program it only attached to, unless told to | Attach in every front end, then send `SIGTERM` and `SIGHUP` and close the terminal; the program must still run | Passes in the terminal UI, fails in the other four |
| C4 | A program does the same thing under `ferros run` and `ferros test` as under `cargo run` and `cargo test` | Compare arguments, environment, working directory and exit status for a workspace with a dylib, a build script and features | Fails |
| C5 | Child processes, `fork`, `exec` and signals do not change the program's result. Harmless signals do not stop it | Run each once natively and once under Ferros; compare output and status | `exec` fails; raw `fork` with a breakpoint fails; `SIGCHLD` stops |
| C6 | A `file:line` breakpoint in code with line information is set, or pending until its library loads | Dev, `line-tables-only`, and a stripped host with a Rust library | Fails on the stripped host |
| C7 | An optimized build shows a value or "unavailable", never one Ferros misread. Moved variables (L1) and wrong debug info (L3) are excluded | The generated-program check at `opt-level` 0, 1, 2, 3 and `s` | Passes, but no test in the repository checks it |
| C8 | On an M4 Mac, a 200 MB dev build reaches its first stop within 15 s after a build and 5 s later | The timing script on a small program, ripgrep, ruff and rust-analyzer | Passes (9.6 s, 3.7 s), but LLDB needs 1.8 s |
| C9 | JSON contract v1 only grows, clients know how it may grow, and signals have names | The golden tests, plus a stated rule that new `reason` values can appear | Rule missing: `docs/design/interface-layer.md:193` covers new fields, not new values |

### Outside the contract

Say these plainly in the known-issues page: Intel Macs, Linux and Windows; compilers older than the window (raw fields with a note); Cranelift builds; `split-debuginfo = "off"`; programs macOS protects; operators and function calls in expressions; moved or dropped variables, which still print their old memory (section 5, L1); and `SIGKILL` of Ferros itself, which makes macOS kill the program it traces (`crates/ferros-macos/src/task/mod.rs:385`).

Also absent today, and fine to leave for later if stated: changing a variable, core dumps, thread-local variables, attaching by program name, and in editors restart, `setVariable`, data breakpoints, program input and starting a Cargo target directly.

## 3. Compatibility matrix and evidence

All cells are **[O]** on `0.1.0-beta.3`. **OK**: correct. **Honest**: some values unavailable, and it says so. **Unclear**: it fails without a true reason. **Fails**: wrong, or cannot do it.

### By compiler and build

One probe program with four stops, compared with its known values, and a second program with 41 std-typed locals.

| Build | Ferros | LLDB | Notes |
|---|---|---|---|
| Dev, 1.92 to 1.100.0 | OK | OK for plain values | `packed`, `panic=abort`, v0 mangling and path remapping all OK |
| Dev, 1.86 to 1.91 | Honest | not scored | `String` prints raw with a note: below the support window |
| Dev, **1.101 beta**, 1.102 beta, nightly | **Fails** | OK for plain values | 19 of 41 locals raw (a second probe: 22 of 40); G1 |
| Release, `opt-level` 1, 2, 3, `s`, `z`, LTO | Honest | Honest | Lines move the same way in both |
| Dev at `opt-level` 1 | 1 wrong value | same wrong value | The compiler's debug info is wrong; section 2 |
| `line-tables-only`, `limited` | Unclear | OK | G8, G13 |
| No debug info, stripped | Honest | assembly only | Clear `no_debug_info` error |
| `split-debuginfo = "off"` | Unclear | does not stop | G16 |
| Cranelift (nightly) | Unclear | stops, no variables | G16 |
| `trim-paths` (1.101) | Unclear | not tested | Stops, no source; G12 |

### By real project

Thirteen projects, each driven by a script; commits in the appendix.

| Project | Shape | Result |
|---|---|---|
| ripgrep, dev and release | CLI | OK. Release: `Arc<dyn>` raw (G10) |
| bat | CLI with C code | OK |
| mini-redis | Tokio 1.32 service, launch and attach | OK except `tasks` (G14) |
| axum key-value store | Tokio 1.47 service | OK, tasks included |
| rust-analyzer | 211 MB program | OK; variables are not in this build (G8) |
| ruff | 57 MB, `line-tables-only` | Full function names fail (G13) |
| rayon demo | Threads, generics | OK |
| rusqlite | Rust and C callbacks | OK |
| **PyO3 word-count** | Rust library in Python | **Fails** (G4, G5) |
| egui hello world | GUI | OK; `Arc<dyn Fn>` raw (G10) |
| heapless | `no_std`, through `ferros test` | OK |
| **Procedural macro**, `build.rs` | Rust library in `rustc` | **Macro fails** (G5); `build.rs` OK with debug info |
| **just** | Starts child processes | Stops at every child exit (G6) |

### By trust and process behaviour

| Situation | Ferros | LLDB |
|---|---|---|
| Attach, then quit, detach or end of input | Program lives | Program lives |
| Attach, then `SIGTERM`, `SIGHUP` or a closed terminal | **Program killed** (REPL, JSON, RPC, DAP); lives in the terminal UI | Program lives |
| Program calls `exec` | **Killed by signal 5** | Stops, then continues |
| Child exits | **Stops** | Runs on |
| Raw `fork`, child reaches a breakpoint | **Loops** | Runs on |
| Source edited after the build | **Shows the wrong line's text** (warned in the terminal UI) | Shows the wrong line's text |

### Speed and memory

Medians of three runs (cold: one for rust-analyzer), load average about 2, Xcode LLDB without Rust printers. Each run launches, stops at a line in `main`, prints a backtrace and locals, and quits.

| Program | Ferros first run | Ferros later | LLDB | Peak memory, Ferros / LLDB |
|---|---|---|---|---|
| Tiny, 0.5 MB | 0.07 s | 0.07 s | 0.32 s | 41 / 131 MB |
| ripgrep, 15 MB | 1.36 s | 0.53 s | 0.40 s | 205 / 216 MB |
| ruff, 57 MB | 4.1 s | 2.2 s | 1.05 s | 972 / 1,168 MB |
| rust-analyzer, 211 MB | **9.6 s** | **3.7 s** | 1.8 s | 2,066 / 1,717 MB |

A step takes 3 to 11 ms in both. On large programs Ferros needs about twice LLDB's time for the first stop, and five times on the first run after a build, because it runs `dsymutil` over the whole program. Developers rebuild all day, so the first-run number is the one they feel. The corpus table's scripts showed Ferros faster than `rust-lldb` on most projects, but that tool also loads its Python printers.

### Not tested

Intel Macs; macOS versions other than 27.2; Rust 1.101.0 itself (not released); programs over 211 MB; `arm64e`; Swift or Objective-C frames in any depth; sanitizers; the terminal UI and DAP under `cargo` as launcher; editors (we relied on the repository's own dated tests); long sessions of hours; and `dlopen` of a library rebuilt while the program runs.

## 4. What is already good

Keep these, and say them out loud: several are better than LLDB. All **[O]**.

- **Optimized code.** On release ripgrep with full debug info, Ferros finished breakpoints, stepping, locals and unwinding in 0.9 s and reported `mode = <unavailable: optimized out>`. `rust-lldb` ran past 60 s trying to format a garbage string.
- **Conditional breakpoints.** a condition that fails 3,999 times and then holds took 1.4 s in Ferros and 20 s in LLDB. The 2026 debugging survey lists conditional breakpoints that do not work among the top complaints (29.3%). **[S]**
- **Rust names.** `rust-lldb` left Rust method breakpoints pending in bat and mini-redis. Ferros resolved them.
- **Async.** Tokio tasks with their real state, 112-frame axum backtraces, and stepping across `.await`. LLDB has none of this.
- **Mixed C and Rust.** Breakpoints, steps, locals and a 26-frame mixed stack in SQLite through rusqlite.
- **Honesty.** Across 14,000 generated checks at eight build settings, every value was right, marked unavailable, or (under 1%) missing from the list. A second script compared scalars with LLDB on part of them and found no disagreement.
- **The structure.** The core has no operating system or file format in it, enforced by a lint. That is why the Linux spike worked (section 8).
- **Remote-control surface.** JSON, RPC, DAP and MCP all drive one `Controller`, so most fixes below land once.

## 5. Gaps

Severity: **blocker** means v0.1 breaks a section 2 promise without it. The numbers continue through section 10, where each gap becomes an issue.

### Blockers

**G1. Rust 1.101 breaks standard-library printing.** Filed as [#1387](https://github.com/JamalLyons/ferros/issues/1387). **[O]** `usize` and `isize` became type aliases in the debug info ([rust#163104](https://github.com/rust-lang/rust/pull/163104)) **[S]**, and `Rc`, `Arc` and `Weak` moved module. Ferros compares names exactly (`crates/ferros-core/src/values/pretty/mod.rs:141`, `crates/ferros-core/src/values/pretty/shared.rs:13`). Relaxing the first check in a scratch copy fixed every value except `Rc`, `Arc` and `Weak`. CI tests oldest, middle and stable, never beta (`.github/workflows/rust.yml:344`), so nobody was warned.

**G2. Ending Ferros kills an attached program.** **[O]** Attach, then send `SIGTERM` or `SIGHUP` or close the terminal: the REPL kills the program every time, and `SIGTERM` does the same in `--json`, `rpc` and `dap`. The terminal UI released it in all three cases, because it is the only front end that watches for these signals (`crates/ferros/src/platform.rs:383`). The program an engineer attaches to is often one they cannot afford to lose.

**G3. `ferros run` and `ferros test` change the program's world.** **[O]** Ferros asks Cargo to build, then launches the file itself (`crates/ferros/src/cargo.rs:205`). Lost on the way:

| | `cargo run` / `cargo test` | `ferros run` / `ferros test` |
|---|---|---|
| Crate linking a Rust `dylib` | runs | `Library not loaded: libstd-….dylib`, signal 6 |
| Workspace test reading `data/f.txt`, started at the root | passes | **fails** |
| `CARGO_MANIFEST_DIR`, `CARGO_PKG_*` and similar at run time | set | unset |
| `--features`, `--profile`, `--target`, `--bench` | yes | not accepted |

The second row is the worst: the developer debugs a failure that Ferros created. Section 6 has a fix that removes the whole class.

**G4. `exec` kills the program.** **[O]** macOS sends the new image a `SIGTRAP`, Ferros passes it on, and the process dies with signal 5; run natively it exits with 7 as written. This hits Homebrew's `python3`, `env`-style launchers and any Rust program using `CommandExt::exec`. `StopEvent` (`crates/ferros-core/src/backend/types.rs:13`) has no case for it.

**G5. A program without debug info blocks breakpoints everywhere.** **[O]** `searched_images` stops at the main program's missing debug info (`crates/ferros-core/src/session/location.rs:249`) before it looks at loaded libraries. So Python with a PyO3 extension, and `rustc` with a procedural macro, cannot be debugged at all. LLDB handles both.

**G6. Every child exit stops the debugger.** **[O]** Every signal becomes a stop (`crates/ferros-macos/src/exception/event.rs:90`), the session has no list of signals to let through (`crates/ferros-core/src/session/lifecycle.rs:226`), and there is no setting. `just` stops once per recipe line. LLDB ignores it.

**G9. Raw `fork` with a breakpoint loops forever.** **[O]** The child inherits the trap and the exception port. Ferros drops the sender's identity (`crates/ferros-macos/src/exception/stops.rs:268`), then patches the parent while the child keeps hitting its own copy. Ordinary `Command` children are fine. A breakpoint inside a `pre_exec` closure triggers it.

### Important, not blocking

- **G7. Stale source is shown as if it were current.** **[O]** Edit a file after building and the REPL prints `6  let b = a + 1;` for a stop that was really on `let c = b * 2;`. JSON sends the same wrong text to agents as `source_line`. The terminal UI already warns, "source is newer than the binary" (`crates/ferros/src/tui/panes/source.rs:299`). LLDB is silent too.
- **G8. "No variables in scope" is said when the truth is "this build has no variable information".** **[O]** `crates/ferros/src/repl/output.rs:1073`. It happens with `line-tables-only` and `debug = 1`, which rust-analyzer and ruff both use, and which Cargo is testing as the default for dev builds on nightly (section 6).
- **G10. `Arc<dyn Trait>` and `Box<dyn Trait + Send>` print raw.** **[O]** `crates/ferros-core/src/values/pretty/dyn_trait.rs:27`, `crates/ferros-core/src/values/pretty/shared.rs:178`. Both are common in async and GUI code.
- **G11. Floats held in registers are unavailable in optimized builds.** **[O]** `FrameRegisters` stores only the integer registers (`crates/ferros-core/src/types/stack.rs:21`). LLDB printed all four of our test values.
- **G12. `trim-paths` builds have no source.** **[O]** Stable in 1.101, opt-in. Cargo writes a `.trim-paths.json` map beside the program, and `rust-lldb` loads it from 1.102 **[S]**.
- **G13. Function names lose their path without full debug info.** **[O]** `break ruff::commands::check::check` stays pending. The linker's symbol table has the full name, but Ferros reads names from DWARF only (`crates/ferros-core/src/symbols/functions.rs:18`).
- **G14. `tasks` fails on Tokio before 1.35.** **[O]** The older layout is one list, not many (`crates/ferros-core/src/async_rt/tokio.rs:279`). Those versions are about 12% of all-time Tokio 1.x downloads **[O]** (crates.io, 2026-12-22), so probably less of current use. The documentation promises "stable 1.x".
- **G15. Crashes are described poorly.** **[O]** Signals appear as numbers, and a stack overflow is not named. Worse, `memory access fault at 0x100fb4e2c` for a write to address `0x8` prints the address of the *code*, which reads as the bad address.
- **G16. Pending with a misleading reason.** **[O]** With `split-debuginfo = "off"` or a Cranelift build, breakpoints stay pending with "no source file matching ... it may resolve when a library loads". It never will. The real cause is knowable: the program has no line information that Ferros can read.
- **G17. Files grow without limit.** **[O]** One log file per run, never removed: 14,000 files and 165 MB after six days on this development machine, plus 1.4 GB of debug-info cache. `ferros clean` exists, but nothing calls it.
- **G18. Optimized builds are hardly tested.** **[O]** One fixture out of the whole suite is built with optimization (`crates/ferros-tests/build.rs:40`). Our generated check passed, but nothing keeps it passing.

- **G19. Slow first stop on large programs.** **[O]** Twice LLDB's time warm, five times after a build (section 3). [#1385](https://github.com/JamalLyons/ferros/issues/1385) already plans a profiling pass.

### Known limits to document, not fix now

- **L1. Moved and dropped values look alive.** **[O]** After `let b = a;`, `print a` shows whatever is in the old memory, sometimes a perfect-looking value. LLDB does the same. We first listed this as a blocker. We moved it, because the only method that was right in every check needs an optional helper of over 1 GB (section 6).
- **L2. No operators or calls in `print`.** Section 7.
- **L3. Compiler debug-info errors,** as in section 2.

## 6. Working with the Rust toolchain

### The strategy

**Let Cargo run the program, let the user's own compiler prove Ferros understands it, and read only what stable tools already write.** Nothing in v0.1 needs nightly, `rustc_private` or a fork of anything.

| Layer | What Ferros uses today | Where to go | Works on stable now | If it is missing |
|---|---|---|---|---|
| Build and launch | `cargo build`, then its own launch | **Cargo's `runner` setting**: Cargo builds and starts `ferros` with the program and arguments | Yes, documented | Today's path |
| Test tools | Only `ferros test` | The same runner, plus nextest's `--debugger` | Yes, documented | `ferros test` |
| Std types | Hard-coded layouts for a year of releases | The same layouts, **checked against each toolchain** by a small program Ferros prints | Yes | "Not verified with rustc 1.101" and raw fields |
| Source paths | Paths in DWARF | Add Cargo's `.trim-paths.json` | From 1.101 | Address and function, with a reason |
| Function names | DWARF names | Add the linker symbol table | Yes | Short names |
| Moved values, traits | Nothing | Optional helper on rust-analyzer's libraries, fact types in `ferros-mir` | Yes, but the library changes about weekly | No marks at all |
| Editors | A hand-made VS Code extension | A published extension, then an entry in rust-analyzer's engine list | Needs an upstream change | `launch.json` |
| Distribution | Homebrew | A `cargo-ferros` command beside it | Yes | `ferros run` |

### Cargo as the launcher

Cargo documents it: "executables for the target `<tuple>` will be executed by invoking the specified runner with the actual executable passed as an argument", for `cargo run`, `test` and `bench`. **[S]** Nextest's `--debugger` calls debuggers the same way. **[S]**

Ferros cannot be used like that today, because `ferros launch PROGRAM ARGS` rejects arguments without a `--` between them. With `--` first, it reports a missing program. **[O]** A 15-line stand-in that only moves the `--` made all of this work, each run once **[O]**:

- the dylib program that fails under `ferros run`, with its full Cargo environment;
- the workspace test that fails under `ferros test`;
- `--features` and a custom profile, with no Ferros code for either;
- nextest, stopping at a breakpoint inside one selected test;
- a doctest running under Ferros (visible on edition 2024; on older editions rustdoc hides the output, so it is of no use there);
- an interactive prompt on a real terminal.

So `ferros run X` can become `cargo run --config 'target.<host>.runner=[…]' X`, and any Cargo flag works because Cargo parses it. The red team and I then broke it in four ways **[O]**, and the design has to answer each:

- **A project with its own runner loses it silently,** including one set through `cfg()`. Ferros must detect it and say so.
- **`cargo test NAME` starts every test program,** so Ferros opened sessions with nothing to run. Ferros should pick the program first, as it does today.
- **Piped input goes to the Ferros prompt,** not the program, when no commands are given.
- **`--target` changes which runner setting applies.**

Ctrl-C worked. The terminal interface under Cargo is untested. So accepting the calling form is small and safe, and rebuilding `ferros run` and `ferros test` on it is a separate, larger step.

### Knowing the compiler

A small program using every supported std type, built with toolchain X and printed by Ferros, takes 0.4 s. It flags 1.101 at once and shows no change on 1.99. **[O]** Use it twice: in CI every night against beta and nightly, which gives about six weeks of warning before a release, and on the user's machine the first time a new compiler appears.

Two changes are coming that CI should watch for **[S]**:
- **Dev builds may lose variables by default.** Nightly builds dev with `line-tables-only` ([cargo#17518](https://github.com/rust-lang/cargo/pull/17518)). It was held back from beta on 2026-11-25 ([cargo#17797](https://github.com/rust-lang/cargo/pull/17797)). If it lands, `cargo run --profile debug` restores them (the profile exists since 1.99), and G8 becomes the first thing every new user sees.
- **LLDB is getting Rust support upstream** ([llvm#232927](https://github.com/llvm/llvm-project/pull/232927), [llvm#239745](https://github.com/llvm/llvm-project/pull/239745)). "Prints a `Vec`" will stop being a difference. Async, stepping, optimized code, conditions and Cargo integration will still be.

### Compiler facts: later, optional, separate

The question a user has is: **can I trust this value, or was it moved?** The spike answered it on stable, using rust-analyzer's libraries: 48 of 53 hand-checked variables right, 5 unknown, none wrong, and none of 8,860 marks in three real projects contradicted the compiler. **[O]** The costs are 3 to 4 seconds and 1.0 to 1.4 GB per function, no `async` bodies, and a library that has already deleted its borrow checker ([rust-analyzer#23043](https://github.com/rust-lang/rust-analyzer/pull/23043)). **[S]** That fits an opt-in helper process after v0.1, not a promise.

Rejected, with the reason: `rustc_private` ties each Ferros build to one nightly; `rustc_public` is still not on crates.io and offers no move information; `RUSTC_BOOTSTRAP` gives up the stability guarantee; the compiler's MIR text output says it can change without notice; a syntax-only guess was wrong about half the time.

One trap for whoever builds it: `LC_UUID` does not prove that facts match a program. It stayed the same after a source edit. Crate id plus source hashes plus object-file times got all eight test cases right. **[O]**

### Working upstream

There is no debugging team to join; work happens in T-compiler. **[S]** Small contributions that help every debugger: const generic parameters in debug info ([rust#85286](https://github.com/rust-lang/rust/issues/85286)), the wrong parent for enum and async generics ([rust#107351](https://github.com/rust-lang/rust/issues/107351)), and test cases for the compiler's new debugger-neutral debug-info tests ([rust#148483](https://github.com/rust-lang/rust/issues/148483)), which Ferros could also run itself. A `rustup` component is not realistic: it needs adoption by a Rust team and support for every main platform.

### First three steps

1. Fix #1387 and add beta and nightly to CI (I1).
2. Accept the runner calling form (I3a), then rebuild `ferros run` and `ferros test` on it (I3b).
3. Say "not verified with this compiler" on the user's machine (I14).

## 7. Expression evaluation

**Recommendation: after v0.1, build operators natively; make calls a separate, explicit command later; do not interpret MIR.** Incomplete expression support is a complaint for 33.8% of the survey's respondents. **[S]** It is below bad values (74.2%) and missing variables (55.3%).

| Stage | The user can write | Spike result **[O]** | Cost |
|---|---|---|---|
| 1. Native operators | `print v.len() > 2 && p.x + 1 == 5`, and the same in conditions | 3,600 random expressions compared with rustc, and 1,800 more when I reran it with new seeds: 0 wrong. About 45 µs each. Runs no code in the program | M, no ADR |
| 2. Explicit calls | `call lp.norm1()`, `debug x` | Registers and stack restored exactly. Panics are safe only through the program's own `__rust_try` | L, needs an ADR |
| 3. Compiled Rust | `eval items.iter().filter(…).count()` | Works on stable when compiled *inside a copy of the user's crate*. The obvious dylib design silently used its own copy of a static | XL, experimental |
| MIR interpreter | the same as 3 | Not built; needs unstable compiler internals | Rejected |

The rule that matters most: **`print`, conditions, watches and hover never run code in the program.** Only `call`, `debug` and `eval` would. The calls spike shows why. After a badly handled panic, a mutex stayed locked and the program hung later; after a timeout, restoring the registers was not enough because the thread was still waiting in the kernel. Both have fixes, and neither belongs in a hover.

RustRover now lowers expressions to MIR and sends them to GDB or LLDB. **[S]** That shows demand, not that Ferros needs the same design.

One decision is needed before stage 1: `break … if byte == 300` compares by value today and is false for a `u8`. Rust's rules would make it an error.

## 8. Platforms

**Recommendation: v0.1 ships for Apple Silicon only and says so. Linux, on x86-64 and arm64 together, is the headline of the release after it.**

| | Works in the spike | Core must change | Effort after v0.1 |
|---|---|---|---|
| **Linux arm64** | Launch, attach, breakpoints, threads, stepping, values, watchpoints, static musl, with a 1,711-line backend **[O]** | Read symbols from the file (36 lines, done in the spike), `exec`, `fork`, split DWARF | L |
| **Linux x86-64** | Not run | The unwinder, frame registers, resuming after a breakpoint, watchpoints and panic messages are arm64 only | L more |
| **Intel Mac** | Not run | The same x86-64 work | M after x86-64 |
| **Windows** | Not run | The same, plus a PDB reader, since the default toolchain emits no DWARF **[S]** | XL |

- **The design held.** Unmodified core ran launch, breakpoints, stepping, backtraces and locals on Linux, and its 391 unit tests and 242 portable tests passed there. **[O]** I repeated the main scenarios myself.
- **It also failed silently twice.** With unmodified core, `catch panic on` was accepted and never stopped, and `finish` ran past a caught panic. **[O]** That is the strongest argument against a rushed Linux preview.
- **x86-64 is core work on any system.** The register mapping already in the tree is wrong (`crates/ferros-core/src/symbols/unwind/mod.rs:606`), which nobody can notice, because nothing uses it. **[O]**
- **Remote debugging is cheaper than expected.** 426 lines on top of the existing trace format let macOS debug a Linux process. **[O]** One session made 680 calls, so a slow link needs batching.

**The case for Linux first:** the survey's best proxy puts Linux at about 50% of Rust developers and macOS at 18%. **[S]** We still recommend waiting. Most Linux users are probably on x86-64 **[I]**, which is the expensive half, and none of the seven blockers gets easier with a second platform. A cheap hedge is to keep the arm64 Linux backend building in CI after v0.1.

**Before promising a stable API:** the core crate already marks nearly 60 items as free to grow, but the ones a new platform needs cannot (`DebugSections`, `SignalContext`, `LoadedImage`, `ResumeRequest`, `LaunchSpec`, `Architecture`, `RegisterId`, `UnwindHint`). Nothing is published yet, so the simplest answer is to call these modules unstable in v0.1 (section 13, D4).

## 9. Roadmap

Each milestone ends on something measurable. Bugs come first, features next, documentation last. Items are in section 10.

| Milestone | Contents | Done when |
|---|---|---|
| **M0: Rust 1.101** (`beta.4`) | I1 | Value areas pass on 1.101; beta and nightly run every night; C2's wrong length is gone |
| **M1: It never hurts your program** | I2, I5, I6, I7, I21, I4 | C3, C5 and C6's stripped-host case pass; the corpus's PyO3, procedural-macro and `just` drivers finish as they do natively |
| **M2: It runs what Cargo runs** | I3a, I3b | The C4 comparison passes for a workspace, a dylib, features and nextest |
| **M3: It tells the truth** | I8 to I13 | Each has its failing test passing; no corpus run prints "No variables in scope" for a build without variables |
| **M4: It stays true** | I14, I15, I19 | The unverified-compiler notice works; the generated check runs on five optimization levels; the corpus runs before each release |
| **If time allows** | I16, I17, I18 | No promise in section 2 depends on them |
| **v0.1** | I20: the contract, published | All nine promises pass on the release build; known issues list every section 2 exclusion |
| *Later epics* | Expressions stage 1; Linux arm64 and x86-64; `ferros-facts`; calls; Windows | Each has its own epic and its own contract line |

**Rank inside M1 to M4** is `(impact × confidence) / effort`, then dependencies:

| Item | Impact (1 to 5) | Confidence | Effort | Score | Note |
|---|---|---|---|---|---|
| I1 Rust 1.101 | 5 | 0.95 | 2 | 2.4 | Dated: 2026-12-24 |
| I2 Survive a signal | 5 | 0.9 | 2 | 2.3 | The terminal UI already does it |
| I5 Host without debug info | 4 | 0.9 | 2 | 1.8 | |
| I6 `SIGCHLD` policy | 3 | 0.95 | 1 | 2.9 | Smallest fix here |
| I3a Runner calling form | 3 | 0.95 | 1 | 2.9 | Also unlocks nextest |
| I3b `run` and `test` on Cargo | 5 | 0.7 | 4 | 0.9 | |
| I4 `exec` | 4 | 0.7 | 4 | 0.7 | New `StopEvent`; needed for the Linux design too |
| I8 Stale source | 4 | 0.9 | 1 | 3.6 | Affects agents most |
| I9 Honest "no variables" | 3 | 0.95 | 1 | 2.9 | |

Effort: 1 is S (under a day), 2 is S to M, 3 is M (a few days), 4 is M to L or L. Scores are judgement in a formula's clothing **[I]**. They settle order, not value.

## 10. Epic and issues

**Filed on 2026-12-22 as [#1388](https://github.com/JamalLyons/ferros/issues/1388).** The issues hold the full text and tested reproductions; if they differ from this section, the issues win.

**Epic: Ferros v0.1, a debugger that does not surprise you.** Goal: all nine promises in section 2 hold on the release build. Children are I1 to I21, with I3 in two parts. Order: M1 bugs, M2, M3, M4, documentation last. Larger features (section 9, *Later epics*) stay on the roadmap, outside this epic.

No duplicates found in the 677 existing issues or by a GitHub search on 2026-12-22, except where named. Every engine item also needs its changelog fragment. "Test" names the integration test that would fail today.

| # | Title | Effort | Blocked by |
|---|---|---|---|
| I1 | [#1387](https://github.com/JamalLyons/ferros/issues/1387): Rust 1.101 breaks std value printing | S to M | |
| I2 [#1389](https://github.com/JamalLyons/ferros/issues/1389) | Release an attached program when Ferros gets SIGTERM or SIGHUP, in every front end | S to M | |
| I3a [#1395](https://github.com/JamalLyons/ferros/issues/1395) | Accept `ferros launch PROGRAM ARGS`, so Ferros works as a Cargo runner and nextest debugger | S | |
| I3b [#1396](https://github.com/JamalLyons/ferros/issues/1396) | Make `ferros run` and `ferros test` run what Cargo runs | M to L | I3a |
| I4 [#1394](https://github.com/JamalLyons/ferros/issues/1394) | Handle `exec`: report it, reload images, re-set breakpoints | L | I21 |
| I5 [#1390](https://github.com/JamalLyons/ferros/issues/1390) | Allow breakpoints in libraries when the main program has no debug info | S to M | |
| I6 [#1391](https://github.com/JamalLyons/ferros/issues/1391) | Pass SIGCHLD and other harmless signals through by default, with a setting | S | |
| I7 [#1392](https://github.com/JamalLyons/ferros/issues/1392) | A forked child that reaches a breakpoint must not loop | M | |
| I8 [#1397](https://github.com/JamalLyons/ferros/issues/1397) | Warn about source newer than the program in the REPL, JSON, RPC, MCP and DAP | S | |
| I9 [#1398](https://github.com/JamalLyons/ferros/issues/1398) | Say when a build has no variable information | S | |
| I10 [#1399](https://github.com/JamalLyons/ferros/issues/1399) | Print `Arc<dyn Trait>`, `Rc<dyn Trait>` and `Box<dyn A + B>` | S to M | I1 |
| I11 [#1400](https://github.com/JamalLyons/ferros/issues/1400) | Name functions from the symbol table when debug info has no full name | M | |
| I12 [#1401](https://github.com/JamalLyons/ferros/issues/1401) | Describe crashes: signal names, the bad address, stack overflow | S to M | |
| I13 [#1402](https://github.com/JamalLyons/ferros/issues/1402) | Name the build setting when a breakpoint is pending because the program has no line information | S | I5 |
| I14 [#1403](https://github.com/JamalLyons/ferros/issues/1403) | Tell the user once when their compiler is newer than Ferros was verified with | S to M | I1 |
| I15 [#1404](https://github.com/JamalLyons/ferros/issues/1404) | Add the generated-program check and the project corpus as repeatable commands | M | |
| I16 [#1406](https://github.com/JamalLyons/ferros/issues/1406) | Read Cargo's `.trim-paths.json` | S to M | |
| I17 [#1407](https://github.com/JamalLyons/ferros/issues/1407) | Read `f32` and `f64` locals held in registers | M to L | |
| I18 [#1408](https://github.com/JamalLyons/ferros/issues/1408) | Read task lists of Tokio before 1.35, or say the version is too old | S | |
| I19 [#1405](https://github.com/JamalLyons/ferros/issues/1405) | Limit the size of logs and the debug-info cache | S | |
| I20 [#1409](https://github.com/JamalLyons/ferros/issues/1409) | Publish the v0.1 contract and update known issues | S | all required items |
| I21 [#1393](https://github.com/JamalLyons/ferros/issues/1393) | State how JSON contract v1 can grow | S | |

### Details

**I1.** Already filed. *Add to it:* the nightly CI job covers beta **and** nightly and opens or updates one issue when printed values change; `Rc` and `Arc` say when their layout is unknown.

**I2.** *Problem:* G2. *Paths:* `crates/ferros/src/platform.rs`, `crates/ferros/src/repl/`, `crates/ferros/src/rpc/`, `crates/ferros/src/dap/`. *Accept:* after either signal, or a closed terminal, an attached program that was running with an armed breakpoint, and one that was stopped at it, both keep running with no traps left; a launched program is killed as today; Ferros exits non-zero. *Test:* `lifecycle::attached_program_survives_sigterm`, once per front end. *Limit to document:* `SIGKILL` cannot be handled.

**I3a.** *Problem:* section 6. *Paths:* `crates/ferros/src/main.rs`. *Accept:* `ferros launch PROGRAM --exact NAME` passes both arguments on; the `--` form still works; `cargo nextest run --debugger "ferros launch" NAME` stops at a breakpoint. *Test:* `cli::launch_accepts_program_arguments_without_separator`.

**I3b.** *Problem:* G3. *Paths:* `crates/ferros/src/cargo.rs`, `crates/ferros/src/main.rs`. *Accept:* the four rows of G3's table match Cargo; a project with its own runner, set by target or by `cfg()`, gets a clear message; `--target` picks the right setting; a test filter starts only the chosen program; piped input reaches the program or is refused with a reason; the terminal UI works under Cargo. *Test:* `cargo_targets::workspace_test_reads_its_package_directory` and `cargo_targets::program_linking_a_dylib_starts`.

**I4.** *Problem:* G4. *Paths:* `crates/ferros-core/src/backend/types.rs`, `crates/ferros-core/src/session/lifecycle.rs`, `crates/ferros-macos/src/exception/event.rs`, `crates/ferros-protocol/src/stop.rs`. *Accept:* a program that calls `exec` on a **different** program, with an old breakpoint armed, ends with its own status; Ferros reports the new program once; line breakpoints resolve again in it; old sites are forgotten. *Test:* `lifecycle::exec_keeps_the_program_alive`.

**I5.** *Problem:* G5. *Paths:* `crates/ferros-core/src/session/location.rs`. *Accept:* with a stripped host, `break lib.rs:5` is pending and resolves when the library loads; with no debug info anywhere, today's clear error remains. *Test:* `source_breakpoints::stripped_host_stops_in_loaded_library`.

**I6.** *Problem:* G6. *Paths:* `crates/ferros-core/src/session/lifecycle.rs`, `crates/ferros/src/config/`. *Accept:* `SIGCHLD`, `SIGURG` and `SIGWINCH` are delivered without a stop; a setting and a command change that per signal; a program with its own `SIGCHLD` handler sees every signal. *Test:* `lifecycle::child_exit_does_not_stop_the_debugger`.

**I7.** *Problem:* G9. *Paths:* `crates/ferros-macos/src/exception/stops.rs`, `crates/ferros-macos/src/task/`. *Accept:* the child runs to its end without the debugger; the parent's breakpoints still work; the child's stops are never shown as the parent's. *Test:* `breakpoints::forked_child_ignores_parent_breakpoints`.

**I8.** *Problem:* G7. *Paths:* move the check from `crates/ferros/src/tui/panes/source.rs` to where the shared stop text is built; add an optional field to the protocol. *Accept:* every front end marks source that changed after the build; JSON has `source_stale: true`. *Test:* `cli_json::edited_source_is_marked_stale`.

**I9.** *Problem:* G8. *Paths:* `crates/ferros/src/repl/output.rs`, `crates/ferros-core/src/session/variables.rs`, `crates/ferros-protocol/src/payloads.rs`. *Accept:* `locals` says the build has no variable information and names the Cargo setting; a function with no variables keeps today's text. *Test:* `values::line_tables_only_build_explains_missing_locals`.

**I10.** *Problem:* G10. *Paths:* `crates/ferros-core/src/values/pretty/dyn_trait.rs`, `shared.rs`. *Accept:* the four values of `dyn_smart_ptr.rs` print, with counts for `Arc`. *Test:* `values_dyn::shared_trait_objects_print`.

**I11.** *Problem:* G13. *Paths:* `crates/ferros-core/src/symbols/functions.rs`. *Accept:* `break ruff::commands::check::check` resolves; backtraces show full names; builds with full debug info are unchanged and no slower. *Test:* `symbols::line_tables_only_function_names_are_qualified`.

**I12.** *Problem:* G15. *Paths:* `crates/ferros-macos/src/exception/event.rs`, `crates/ferros/src/repl/output.rs`, `crates/ferros-protocol/src/stop.rs`. *Accept:* `signal 11 (SIGSEGV)`; a fault shows the code address and the bad address separately; a stack overflow is recognized from the address the hardware reported; JSON gains the signal's name. *Test:* `lifecycle::fault_reports_the_accessed_address`.

**I13.** *Problem:* G16. *Paths:* `crates/ferros-core/src/session/location.rs`, `crates/ferros-macos/src/macho/debuginfo.rs`. *Accept:* `split-debuginfo = "off"` and Cranelift builds each get a message that names the setting. *Test:* `source_breakpoints::pending_reason_names_split_debuginfo_off`.

**I14.** *Problem:* C2. *Paths:* `crates/ferros-core/src/values/release.rs`, `crates/ferros/src/repl/output.rs`, `crates/ferros-protocol/src/payloads.rs`. *Accept:* a program from a compiler newer than the last verified one gets one notice per session, in every front end; a verified one gets none. *Test:* `values::unverified_compiler_is_announced`.

**I15.** *Problem:* G18. *Paths:* `crates/ferros-tests/`, `JustFile`. *Accept:* the generated check runs with fixed seeds at five optimization levels and fails on any wrong value or on more missing variables than the recorded number; some variables are not printed by the program, so the optimizer can drop them; one command runs the pinned corpus and prints the section 3 table. *Test:* the check itself, shown to fail on a deliberately broken reader.

**I16.** *Problem:* G12. *Paths:* `crates/ferros/src/cargo.rs`, `crates/ferros-core/src/symbols/`. *Accept:* source text shows for `trim-paths = "object"`; an explicit path mapping also exists for programs without the file. *Test:* `source_breakpoints::trimmed_paths_show_source`.

**I17.** *Problem:* G11. *Paths:* `crates/ferros-core/src/types/stack.rs`, `crates/ferros-core/src/values/location.rs`, `crates/ferros-core/src/symbols/unwind/mod.rs`. *Accept:* the four floats in the test program match LLDB; caller frames show only registers that are really known. *Test:* `values::float_locals_in_registers_are_read`.

**I18.** *Problem:* G14. *Paths:* `crates/ferros-core/src/async_rt/tokio.rs`. *Accept:* `tasks` works on 1.32, or names the oldest supported version, and the guide says the same. *Test:* `async_tokio::older_task_list_layout_is_read`.

**I19.** *Problem:* G17. *Paths:* `crates/ferros-utils/src/logging.rs`, `crates/ferros-macos/src/macho/debuginfo.rs`. *Accept:* old logs and least-used cache entries are removed past a stated limit; a session in use is never touched. *Test:* a unit test on a temporary directory, plus `debuginfo::cache_stays_under_its_limit`.

**I20.** *Accept:* the contract is a page on the site; known issues list every exclusion and absent feature from section 2, L1 to L3, and the Tokio versions that work.

**I21.** *Problem:* C9. I4 adds a new stop reason, so clients need the rule first. *Paths:* `docs/design/interface-layer.md`, `docs/guide/cli.md`, `crates/ferros-protocol/src/stop.rs`. *Accept:* the contract says clients must accept unknown `reason` values and unknown fields, that a session is one process, and what a client sees on `fork` and `exec`. *Test:* a golden test decodes a stop with an unknown reason.

G19 (speed) stays with #1385. It should get section 3's numbers and the target "first stop after a build within twice LLDB's time".

## 11. Red-team results

A fresh Gemini 4 Neon agent, which had done none of the work, attacked the report with orders to break it. I then checked its findings and ran my own pass. Its full table is `reports/R-redteam.md`.

| Outcome | What |
|---|---|
| **Survived** | All six original blockers: it reproduced each with its own programs. Apple Silicon only for v0.1. Native operators first and no MIR interpreter. Moving L1 off the blocker list |
| **Changed** | G9 is now a blocker, because C5 fails without it. C1, C2, C5 to C9 are tighter. The runner design has four known holes and is two issues. I4 and I17 are larger. I7 no longer waits for I4. The beta and nightly CI job moved into M0. Five acceptance tests are stricter |
| **Added** | I21, and the list of absent features in section 2 |
| **Dropped** | A line that argued against a documentation claim nobody had made |
| **Rejected** | "Cargo does not use the runner for doctests." It does: a logging runner was called once on edition 2024 and once on 2021. Rustdoc hides the output on 2021, which explains the finding |

**The strongest objection** was to L1. A moved value is silently wrong, and it misleads agents most. The reviewer argued that side and still concluded that the only accurate fix is too heavy for v0.1. I agree, with less comfort than before: D3 now offers a cheap partial check.

**The second** was expressions: operators took under 300 lines in the spike and more people ask for them than for some items here. That is true. They stay out because the epic is for bugs and trust, but they are the first feature to pull forward if v0.1 slips.

**My own pass** corrected an earlier belief that Ferros is faster than LLDB on large programs. With LLDB's Rust printers out of the picture it is slower (section 3).

## 12. Verification plan

| Layer | What it runs | When | Cost |
|---|---|---|---|
| Std probe | 41 locals on oldest, middle, stable, beta, nightly | Every night | About 0.4 s per compiler, plus installing it |
| Generated programs | Fixed seeds at `opt-level` 0, 1, 2, 3, `s` | Every night; one level per pull request | About a minute for a small set **[I]** |
| Contract tests | One per promise in section 2 | Every pull request | Part of the normal suite |
| Corpus | 13 pinned projects, driven by script, with expected stops and values | Before a release, on a Mac, one project at a time | Several GB of builds |
| Timing | Section 3's script | Before a release, on a quiet Mac | About two minutes |

To keep the shared Mac usable: use the existing compile permits, run projects one at a time, keep their build directories between runs, and never run timings beside builds.

**What this cannot prove:** that Ferros is right on programs nobody listed; that a value is right when the compiler's debug info is wrong; behaviour on other macOS versions; or rare races. Our generated programs also print every variable, which keeps variables alive, so they make optimized builds look better than they are.

## 13. Decisions for you

**Decided on 2026-12-22:** D2 yes, `beta.4` ships with only the 1.101 fix. D3 (a), document it. D4 (a), declare them unstable. D5 as recommended. D8 (a), hand control to Cargo's runner. **Still open:** D1 (the epic is built on it), D6 and D7.

| # | Question | Options | Recommendation | Cost of waiting |
|---|---|---|---|---|
| D1 | What does v0.1 promise? | (a) section 2's contract; (b) wider; (c) no contract | (a) | Every later choice is argued again |
| D2 | Ship `beta.4` with only the 1.101 fix? | Yes, or wait for more | Yes, at once | From 2026-12-24, updated users see broken values |
| D3 | How should moved values be handled in v0.1? | (a) document it; (b) a one-line notice in every `locals`; (c) build the helper first; (d) mark two owned values in one frame that share a heap buffer | (a), helper later. (b) is noise. (d) is cheap and would catch `let b = a;`, but it misses values moved into a call and nobody has tried it | Users, and agents reading JSON, can believe a dead value |
| D4 | Freeze the platform interfaces in v0.1? | (a) declare them unstable; (b) make them extensible now; (c) freeze as they are | (a) | (c) would make Linux a breaking release |
| D5 | Is Linux the next headline? | Linux; expressions; both | Linux x86-64 and arm64 together, with native operators beside it | Each quarter, about half of Rust developers cannot try Ferros |
| D6 | May Ferros ever run code in the program? | Never; only by explicit command; anywhere | Only by explicit command, through a new ADR after v0.1 | None for v0.1 |
| D7 | Should `byte == 300` become an error? | Keep false; make it an error | Error, together with operators | None |
| D8 | Should `ferros run` hand control to Cargo? | (a) runner; (b) copy Cargo's environment by hand | (a). (b) chases Cargo's behaviour for ever | Users keep hitting G3 |

## 14. Appendix

### Method and limits

I led the work and wrote this report. Six delegates did parts of it: toolchain sources, the project corpus, expressions, compiler facts and platforms, plus the red team in section 11. I reran the reproductions behind every blocker and the main results of each spike. Tokio 1.32's failure I reproduced again on a small program while filing the issues. The delegate for the platform spike stopped once because its login expired; it then resumed and finished. The first corpus delegate was replaced on request, before it reported.

- [Rust toolchain sources](reports/C-toolchain-sources.md)
- [Real-project corpus](reports/A2-corpus.md)
- [Expression evaluation spikes](reports/B-expressions.md)
- [Compiler-facts spike](reports/C2-compiler-facts.md)
- [Platform trait fit and Linux spike](reports/D-platforms.md)
- [Red-team review](reports/R-redteam.md)

### Findings outside the planned tracks

G3 (Cargo's environment), G7 (stale source reaching agents) and G17 (files without limit) came from using Ferros as a daily tool, not from any planned track. So did the runner idea in section 6.

### Files

The reports, `corpus/` and `matrix/fuzz/` are in this folder. The rest is on the [`archive/v0.1-research`](https://github.com/JamalLyons/ferros/tree/archive/v0.1-research/docs/reviews/2026-12-v0.1-research) branch; [`README.md`](README.md) says what was left out.

| What | Where |
|---|---|
| Delegate reports | `reports/` |
| Expression, compiler-fact, Linux and runner spikes | `spikes/B`, `spikes/C2`, `spikes/D`, `spikes/runner` |
| Build matrix, generated programs, timing and trust scripts | `matrix/run.py`, `matrix/fuzz/`, `matrix/quiet.py`, `matrix/ra.py`, `matrix/trust/` |
| Project drivers and small reproductions | `corpus/drivers/`, `corpus/min/` |

The spikes are throwaway. Three delegate worktrees also hold uncommitted or local-only edits; none was pushed.

### Project versions

ripgrep `669cb4c7`, bat `a1a7917e`, mini-redis `3d93b42b`, axum `c59208c8`, rust-analyzer `93f48034`, ruff `9c57bfb5`, rayon `c9ced185`, rusqlite `2bf39cdd`, pyo3 `f1685386`, egui `4c9460b6`, heapless `ca95c4be`, just `debd90f7`. Most were built with Homebrew `rustc` 1.100.1; ruff with 1.100.0 and egui with 1.95.0, as those projects pin.

### Installed on this Mac

- rustup toolchains `beta` (1.102.0-beta.1), `beta-2026-12-13`, and `nightly-2026-12-22` with `rust-src`, `rustc-dev`, `llvm-tools` and Cranelift. Toolchain `1.95.0` appeared during the corpus work, most likely because egui pins it.
- Targets on 1.100.0: `aarch64-unknown-linux-gnu`, `aarch64-unknown-linux-musl`, `x86_64-unknown-linux-musl`.
- Homebrew: `zig`, `cargo-zigbuild`, and with them `llvm@22` and `lld@22`.
- `tart` images: an Ubuntu image and the VM `ferros-v01-linux`, both deleted afterwards. The cached macOS image is untouched.
- Test runs added about 1 GB to `~/.cache/ferros/debuginfo` and thousands of logs to `~/.ferros`.

### Sources

All opened on 2026-12-22.

- [2026 Rust Debugging Survey results](https://blog.rust-lang.org/2026/09/07/rust-debugging-survey-2026-results/)
- [Cargo configuration, `target.<tuple>.runner`](https://doc.rust-lang.org/cargo/reference/config.html) and [environment variables](https://doc.rust-lang.org/cargo/reference/environment-variables.html)
- [cargo-nextest: debuggers and tracers](https://nexte.st/docs/integrations/debuggers-tracers/)
- [Cargo changelog](https://doc.rust-lang.org/nightly/cargo/CHANGELOG.html), for release dates and `trim-paths` ([cargo#17488](https://github.com/rust-lang/cargo/pull/17488), [rust#163910](https://github.com/rust-lang/rust/pull/163910))
- [rust-analyzer's debugger list](https://github.com/rust-lang/rust-analyzer/blob/master/editors/code/src/debug.ts)
- [RustRover on native debugging](https://blog.jetbrains.com/rust/2026/11/10/debugging-rust/)
- [rustc codegen options](https://doc.rust-lang.org/rustc/codegen-options/index.html) and [platform support](https://doc.rust-lang.org/rustc/platform-support.html)
- [ptrace(2)](https://man7.org/linux/man-pages/man2/ptrace.2.html)
- Pull requests and issues linked in the text. The delegates' reports list further sources.
