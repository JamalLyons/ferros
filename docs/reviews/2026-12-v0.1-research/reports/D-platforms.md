# Track D: platforms

Date: 2026-12-22. Base commit: `7128e489` (trunk). Labels: **Observed** (I ran it or read the code), **Sourced** (page I opened), **Inferred**.

## 1. Conclusions

1. **The docs' claim is mostly true for Linux arm64 and false for x86-64.** A 1,711-line `ferros-linux` crate ran launch, file:line and function breakpoints, threads, `next`/`step`/`finish`, backtraces, locals, attach, watchpoints and hardware breakpoints with **zero** changes to `ferros-core`. (Observed)
2. **Five things did not carry over on arm64:** symbol names missing from backtraces, `catch panic` silently doing nothing, `finish` silently running past a caught panic, split DWARF giving no source or variables, and fork/exec. A 36-line core change fixed the first two. (Observed)
3. **x86-64 needs core work before any backend matters.** The unwinder, the frame registers, resuming after a breakpoint, watchpoints and panic decoding are arm64-only in core, and the x86 register mapping already there is wrong. (Observed by reading; not run)
4. **A remote split is cheap.** 426 lines on top of the existing trace schema debugged the Linux process from macOS with the same output as running in the VM. (Observed)
5. **v0.1 does not need Linux** if it is described as a stable macOS arm64 debugger. It does need a few API decisions first (section 7). Linux x86-64 plus arm64 should be the next headline after it.
6. **Two macOS problems turned up on beta.3:** a program that calls `exec` is reported `killed by signal 5`, and a forked child's breakpoint stops are reported as if they were the parent's, on a thread that `threads` does not list. (Observed)

## 2. Linux result

### Setup

| Item | Version |
|---|---|
| VM | tart 2.43.0, Ubuntu 24.04, kernel 7.0.0-44 aarch64, glibc 2.39, yama `ptrace_scope` 1 |
| Build | rustc 1.100.0, cargo-zigbuild 0.25.1, zig 0.17.1, `-j3`, target `aarch64-unknown-linux-gnu.2.39` |
| Debuggee | `spikes/D/debuggee/main.rs`, dev profile, rustc 1.100.0, linked with clang/lld 22 against Ubuntu's own libc and libgcc packages |
| macOS comparison | installed `ferros 0.1.0-beta.3`, macOS 27.2.1, `demo_mac.rs` (same program, signal numbers adjusted) |

Command form: `ferros launch --no-tui -c '<command>' ... ./demo -- <scenario>`; wrapper in `spikes/D/scripts/f.sh`. The macOS column is the released build, not trunk.

### Scenarios

"Same" means same as the unmodified core column.

| Scenario | Unmodified core | With the core change | macOS beta.3 |
|---|---|---|---|
| Launch, breakpoint by line and function, `next`, `step`, `finish`, registers, exit | Correct | Same | Not run as one script |
| `bt` | Correct frames; `main`, `_start` and other `.symtab`-only names show `??` | Those names appear; stripped libc and vdso frames still `??` | Names present |
| `locals`: slice, enum, `Vec`, `String`, `HashMap`, `Arc<Mutex>`, `Box<dyn>`, `Option` | Correct | Same | Correct |
| 4 threads: break, `next`, `step`, join, `print` | Hung at first (spike bug 1). After the fix 19/20 | 20/20 | 10/10 |
| `catch panic on` | **Silently wrong**: accepted, never stops | Correct, message and user frame shown | Correct |
| `finish` out of a function that panics and is caught | **Silently wrong**: program runs to exit | Same. Works if the step cap is raised (below) | Correct |
| Backtrace out of a signal handler | Correct, through the vdso trampoline to `raise` | Same | Correct |
| Segfault, then `continue` | Fault reported; stops again at the same pc | Same | Same behaviour |
| `watch first`, `break --hw` | Correct | Same | Not run |
| Forked child reaches a breakpoint | **Child killed** by SIGTRAP (`child status 0x85`) | Same | **Wrong**: child's stops shown as the parent's |
| `exec` | Stop reported; old breakpoint silently lost, still listed as enabled at the old address. Deleting and re-adding it works | Same | **Wrong**: `process killed by signal 5`, even with no breakpoint. The program runs fine without Ferros |
| `std::process::Command` child | Works; stops on SIGCHLD first | Same | Same, SIGCHLD stop too |
| Attach (target opted in), break, locals, detach | Not run | Correct; target keeps running | Correct |
| Attach to a process that did not opt in | Not run | Refused, names `ptrace_scope`, but the hint is about macOS signing | n/a |
| `kill -9` of Ferros with a breakpoint armed | Not run | Attached target dies of SIGTRAP (exit 133); launched target is killed | Not run |
| Static musl: break, locals, `bt`, `next` | Not run | Correct. `finish` across a panic misses, as with glibc | n/a |
| `split-debuginfo=unpacked` (`.dwo`) and `packed` (`.dwp`) | Not run | **Unusable, no explanation**: address only, `No variables in scope.` | Different format |
| DWARF 5 (`-Cdwarf-version=5`) | Not run | Correct | Not run |
| zlib and zstd debug sections; separate file by `.gnu_debuglink` | Not run | Correct | n/a |

Every scenario was run once or twice except threads, so rare races are not excluded.

### Who is at fault

**My spike backend (fixed in the patch):**

1. The thread hang. `PTRACE_INTERRUPT` sent to a thread that had already stopped stayed pending and surfaced after the next resume, where I ignored it and left the thread stopped.
2. A single step over a system call arrives as SIGTRAP with `si_code` 0. I reported it as a signal.
3. `kill` recursed through `Drop` and overflowed the stack.
4. The remote server shared stdout with the debuggee, and my statistics line deadlocked on the CLI's stderr lock. Neither was a core problem.

**Core or trait design:**

1. **Symbol tables are read from target memory only** (`crates/ferros-core/src/objfile/mod.rs:82`). On ELF only `.dynsym` is mapped; `.symtab` is only in the file. This caused the `??` names and the silent `catch panic`. Fixed by the core change.
2. **`finish` across a panic** steps one instruction at a time out of the unwinder and gives up after 4,096 steps (`session/exits.rs:27`). On macOS a symbol near the end of unwinding can be trapped. Ubuntu's `libgcc_s` exports no equivalent, so stepping starts at `_Unwind_RaiseException`. With the cap at 4,000,000 the step landed correctly after about 130,000 steps, 4.3 s with trace logging on. (Observed) A better way is to trap `_Unwind_SetIP` and read the landing address from its argument. (Inferred, not tried)
3. **Static binaries.** `ExitSource` names an image by exact file name (`runtime/mod.rs:181`), so it cannot say "the main executable".
4. **Split DWARF.** `DebugSections` (`objfile/contents.rs:354`) holds one set of sections, and core never opens a `.dwo` or `.dwp`.
5. **Fork.** The backend may not know about traps (`backend/mod.rs:87`), so it cannot remove them from a child before letting it go.
6. **Exec.** The contract does not mention it. The session keeps breakpoint sites from the old address space.

**Unresolved:** in one of 20 thread runs, after deleting a breakpoint, a hit already queued on another thread came back as `trap at ...`. It did not recur in 20 more Linux runs or 10 macOS runs. I suspect core's handling of queued stops but did not confirm it.

### Core's own tests on Linux

Cross-compiled from unmodified core and run in the VM: `ferros-core` **391 of 391**, `ferros-tests --test portable` **242 of 242**. The first run failed 4 tests in each because they read data files from the Mac's checkout path. They passed once I copied the sources over and patched that path in the binaries. (Observed)

After the core change, `ferros-core` passes 391 of 391 on macOS and `check-boundary` passes. I did not run the macOS integration suite against it.

## 3. Line counts and the core diff

| Part | Lines |
|---|---|
| `ferros-linux` first working version | 1,711 |
| `ferros-linux` final, without the remote split | 1,735 |
| Remote split (`remote.rs` 406, server 20) | 426 |
| Wiring outside the crate (`ferros-sdk`, root `Cargo.toml`) | +12 -1 |
| `ferros-core` | +36 -3 |
| For scale: `ferros-macos/src` | 27,134 |

Core hunks (Observed):

| File | Lines | Reason |
|---|---|---|
| `objfile/mod.rs` | +17 | New `ObjectFormat::listed_symbols(memory, load_address, path)`; its default calls `mapped_symbols`, so other formats are unaffected |
| `session/stack.rs` | +1 -1 | Name frames through it |
| `session/panics.rs` | +9 -1 | Find the panic entry through it |
| `session/exits.rs` | +9 -1 | Find exit entries through it |

The size ratio is not an effort estimate. The spike omits output capture, pty, job control, process listing, `report`, error remedies, fault injection and nearly all error handling.

Patch: `spikes/D/linux-spike.patch` (applies to `7128e489`).

## 4. Remote split

**What works (Observed).** `ferros` on macOS drove a 20-line `ferros-server` in the VM over plain TCP: launch, breakpoints, threads, `next`, `step`, `finish`, `catch panic`, locals, user backtrace, exit. Symbols came from the Mac's copy of the binary. Source lines were shown too, which the VM could not do.

| Session | Backend calls | JSON received | Wall time from the Mac |
|---|---|---|---|
| Break, continue | 73 | 21 KB | 0.77 s |
| Plus locals, `bt`, `next`, `finish`, exit | 680 | 1.1 MB | 0.55 s |
| Threads | 297 | 326 KB | 0.49 s |
| Panic | 251 | 730 KB | 0.15 s |

The same second session run inside the VM took 0.43 s, including the time to start it through `tart exec`. Ping was 0.67 ms. These are single runs on a shared machine. At 30 ms, 680 sequential calls would cost about 20 s (Inferred), so a real version needs batching and a read cache.

**What is missing:** program output and input forwarding, authentication and encryption, a version handshake, reconnection, copying binaries and libraries, and x86-64 (`backend/record/schema/arch.rs` rejects it). Remote attach and Ctrl-C were not tested.

**Design consequence.** The guide tells a platform author to gate the whole crate with `cfg(target_os)` (`docs/guide/architecture.md:353`). A remote split needs the ELF and runtime parts to build on macOS. Only process control should be gated, as in my spike.

## 5. Trait-by-trait gaps

Paths are under `crates/ferros-core/src/`. Linux arm64 is Observed unless noted. The other three columns are Inferred from the code and platform documentation.

### `Backend` (`backend/mod.rs`)

| Contract | Linux arm64 | Linux x86-64 | Windows x86-64 | Intel Mac |
|---|---|---|---|---|
| All calls from one thread (`:79`) | Fits | Fits | Fits: only the creating thread may wait for debug events ([Microsoft](https://learn.microsoft.com/en-us/windows/win32/api/debugapi/nf-debugapi-waitfordebugevent), Sourced) | Fits |
| `wait` stops every thread (`:277`) | Fits; the backend stops each thread itself. `waitpid` has no timeout, so the spike polls | Same | Fits; the OS stops all threads per event | Fits |
| `resume` holds newborn threads (`:311`) | Fits, using clone events. Not tested in isolation | Same | Fits, using thread-create events | Existing entry traps are arm64 code; needs work |
| `write_memory` on code pages (`:454`) | Fits through `/proc/pid/mem` | Same | Fits; needs reprotect and cache flush | Fits |
| `images`, `image_load_notifier` (`:483`) | Fits, using maps and `r_debug`. Late loading not tested | Same | `LOAD_DLL` events have no trap address; the backend must queue its own stop or core needs a new notifier kind | Fits |
| `set_watchpoints` reports **before** the access (`types.rs:50`) | Fits | **Core change**: x86 reports after, and core would step one instruction too far (`session/watchpoints.rs:324`) | Same change | Same change |
| `hold_attached_on_drop` (`:222`) | Weak: tracees are released when the tracer dies ([ptrace(2)](https://man7.org/linux/man-pages/man2/ptrace.2.html), Sourced) | Same | Differs; not studied | Fits |
| Fork and exec | **Missing** | Missing | No fork; child processes missing | Missing; wrong today on arm64 |
| Thread names (`:358`) | Fits, cut to 15 characters by the kernel | Same | Fits | Fits |

### `ObjectFormat` (`objfile/`)

| Contract | Linux (both) | Windows x86-64 | Intel Mac |
|---|---|---|---|
| `mapped_symbols` (`mod.rs:82`) | **Changed**: needs the file path | Same need; names are in the PDB | Fits |
| `map_image`, `open_image` (`:132`, `:150`) | Fits, including position-independent executables | Fits for layout | Fits |
| Build id up to 32 bytes | Fits | Fits | Fits |
| DWARF 4 and 5, compressed sections, debuglink | Fits | windows-gnu only | Fits |
| Split DWARF (`contents.rs:354`) | **Core change** | n/a | n/a |
| PDB | n/a | **Missing**, see below | n/a |
| `UnwindHint` (`contents.rs:395`) | Not needed; `.eh_frame` was enough | Needs a new variant for Windows unwind data | x86 compact unwind needs new handling |

rustc defaults to DWARF 4 on Linux, and to unsplit debug information on ELF ([rustc book](https://doc.rust-lang.org/rustc/codegen-options/index.html), Sourced; DWARF 4 also Observed). Split DWARF is therefore opt-in, so it can wait if Ferros says clearly that it is unsupported.

**Windows.** The MSVC target emits a PDB, not DWARF (Sourced, same page). In `symbols/` and `values/` the readers use the DWARF library directly, so "DWARF lives in core" (ADR 0001) means PDB needs either a second reader behind a new neutral layer or conversion to DWARF. `x86_64-pc-windows-gnu` is Tier 1 ([rustc](https://doc.rust-lang.org/rustc/platform-support.html), Sourced) and carries DWARF, so it is a reasonable way to test process control. It is not a credible Windows release, because the default toolchain there is MSVC.

### `TargetRuntime` (`runtime/mod.rs`)

| Contract | Linux arm64 | Linux x86-64 | Windows x86-64 | Intel Mac |
|---|---|---|---|---|
| `exit_sources` (`:87`) | **Weak**: 130,000 steps, no static binaries | Same | Different unwinder; not studied | Fits |
| `signal_context` (`:99`) | Fits | **Core change**: only called for arm64 (`symbols/unwind/walk.rs:235`) | n/a; exceptions differ | Core change |
| `system_mutex_state` (`:109`) | Not needed; std uses futex and core reads it | Same | Not needed (Inferred) | Fits |
| `is_panic_entry` (`:126`) | Fits once symbols are found | Fits | Fits | Fits |

### `Arch`, unwinder, `FrameRegisters`

arm64 fits on Linux as is. For all three x86-64 targets:

| Item | State |
|---|---|
| `Arch` for x86-64 (`arch/x86_64.rs`) | **Missing**: constants only |
| Resuming after a breakpoint | **Missing**: `INT3` leaves the pc one byte past the trap, and I found no code in `session/` that moves it back |
| `FrameRegisters` (`types/stack.rs:13`) | Storage is large enough, but every x86 register reads as unknown (`symbols/unwind/mod.rs:498`), so locals would be unavailable |
| Restoring saved registers (`unwind/mod.rs:510`) | **Wrong if enabled**: does nothing for x86 but still marks the register known |
| DWARF-to-slot mapping (`unwind/mod.rs:606`) | **Wrong if enabled**: assumes 16 slots; `Registers::general` is documented as 14 in another order (`types/registers.rs`). DWARF 8 (`r8`) would read `r10` |
| Prologue and epilogue analysis | Missing. Less needed with full `.eh_frame` |
| Panic message (`session/panics.rs:641`) | Missing: returns nothing for x86 |
| Disassembler | Missing; needs its own decision (ADR 0003 covers arm64). DAP disassembly refuses variable-length instructions (`docs/design/interface-layer.md:742`) |
| Protocol register names (`ferros-protocol/src/payloads.rs:667`) | Wrong: `r0`, `r1`, ... instead of `rax`, `rbx` |

## 6. Everything around the engine

- **Permissions.** Linux needs no signing. Launch works at `ptrace_scope` 1, but attaching to an unrelated process does not. Levels 2 and 3 need privilege or forbid it (Sourced, ptrace(2)). Docker's default profile blocks `ptrace` only on kernels before 4.8 ([Docker](https://docs.docker.com/engine/security/seccomp/), Sourced); not tested in a container.
- **Terminal and CLI.** `crates/ferros/src/platform.rs` has 21 non-macOS fallbacks. On Linux, output capture, pty, `--terminal`, Ctrl-Z, process listing, signal names and report checks are absent, so the TUI and DAP are not usable yet.
- **Tests.** There are 807 native tests; 353 are in files that never name the macOS crate. That is an upper bound on what could move with little change. The test support code names the macOS crate or Mach APIs in 9 files, and `fixtures/build.rs` compiles its C and assembly for arm64 macOS only.

## 7. What must change before a v0.1 API freeze

**The deadline is softer than it sounds.** Every crate is `publish = false`, and Cargo treats 0.1 to 0.2 as a breaking release. "Must" here means: if v0.1 promises stability to embedders or protocol clients.

The simplest protection is to declare `ferros_core::spi`, `backend`, `objfile`, `runtime` and `arch` unstable in v0.1. Items 1 and 2 then become optional.

| # | Change | Why adding it later breaks people |
|---|---|---|
| 1 | Make `DebugSections`, `SignalContext`, `LoadedImage`, `ResumeRequest`, `LaunchSpec` and `HardwareWatchpoint` `#[non_exhaustive]`, with constructors | All fields are public, so any new field breaks code that builds them. Split DWARF needs one on `DebugSections`; x86 has no link register for `SignalContext::lr` |
| 2 | Make `Architecture`, `RegisterId`, `UnwindHint`, `ImageRole`, `StdioSpec` and `ProcessGroup` `#[non_exhaustive]` | A new variant breaks every exhaustive `match`. Windows unwinding needs one |
| 3 | Fix one x86-64 layout for `Registers::general` (`types/registers.rs`): 16 slots in DWARF order | The type stays `Vec<u64>`, so a later change compiles and silently returns the wrong register |
| 4 | State that protocol clients must accept unknown values of `reason` and other string enums | `docs/design/interface-layer.md:193` already allows new optional fields within version 1 but says nothing about new enum values. That cannot be imposed on clients already written. Exec and fork stops will add values |
| 5 | Add a signal name beside `signal: Option<i32>` (`ferros-protocol/src/stop.rs:143`) and make `Stop` `#[non_exhaustive]` | Number 10 is SIGUSR1 on Linux and SIGBUS on macOS. Clients that hard-code macOS numbers break silently on a Linux target |
| 6 | Document that a session is one process, and what happens on fork and exec | Clients will rely on whatever happens today, which is wrong on macOS |

**Can wait, because a default keeps old code working:** `listed_symbols`, a watchpoint-timing method on `Arch`, a child-process hook on `Backend`, and richer exit sources.

## 8. Recommendation

**Does v0.1 need Linux? No**, provided it is presented as a stable debugger for macOS arm64. Linux is still the largest gap in reach: Linux is 49.6% of print-debugging responses and WSL 9.4%, against 17.8% for macOS (track C, section 1, its proxy for OS share).

**Smallest credible Linux release:** x86-64 and arm64, glibc, kernel 5.x or later. Launch, attach, threads, breakpoints, stepping, `catch panic`, `finish` across panics, locals, watchpoints, output capture, REPL, TUI and DAP. Breakpoints removed from forked children and re-set after exec. Clear messages for `ptrace_scope` and split DWARF. The shared native tests running in CI on both architectures. Musl can be best effort.

**Order:** core preparation, arm64 backend, shared tests and CI, x86-64, front ends, release. arm64 comes first because it separates OS bugs from CPU bugs. It should not ship alone, since most Linux users are probably on x86-64 (Inferred).

| Piece | Effort | Confidence | Basis |
|---|---|---|---|
| API decisions in section 7 | S | High | Small edits |
| File symbols, exec, fork | M | Medium | First one done in 36 lines; the others not attempted |
| `finish` across panics on Linux | M | Low | Idea untested |
| Production arm64 backend | L | Medium | Spike works; `ferros-macos` shows how much hardening grows |
| x86-64 in core | L | Medium | Known gaps, none tried |
| Harness, fixtures, CI | L | Medium | 807 tests, 9 support files |
| CLI, TUI, DAP platform code | M | Medium | 21 fallbacks |
| Split DWARF | M to L | Low | Not attempted |
| Remote for daily use | L | Medium | Core of it works |
| Windows MSVC | XL | High | Needs a PDB reader and x86-64 |
| Intel Mac | M after x86-64 | Low | Tier 2 target; untested code exists |

**Against my own recommendation.** Leaving Linux out means v0.1 is invisible to most Rust developers, and "stable" gets defined by one OS's behaviour. The spike suggests arm64 Linux is close, and running the same tests on a second OS found real macOS bugs within an hour. A Linux preview in v0.1 would also force the API questions into the open. I still prefer to wait: the arm64 part is the easy part, the users are mostly on x86-64, and two of the failures here were silently wrong, which is the worst thing a "stable" debugger can ship. If the lead wants a hedge, an arm64 Linux CI job without a release gives most of the benefit.

## 9. Not tested

- Any x86-64, Windows or Intel Mac execution.
- Async and Tokio features, conditional breakpoints beyond one use, logpoints, late library loading, and `step` into libraries on Linux.
- TUI, DAP, RPC and output capture on Linux.
- Containers, `ptrace_scope` 2 and 3, setuid programs, seccomp-limited programs, WSL.
- Release or optimized debuggees, `.debug_names`, other distributions or kernels.
- Newborn-thread holding in isolation; programs that handle SIGSEGV themselves.
- The macOS integration suite with the core change; macOS trunk (only beta.3 was compared).

## 10. Installed, and left behind

**Installed by me:** Homebrew `zig` 0.17.1 and `cargo-zigbuild` 0.25.1, which pulled in `llvm@22` and `lld@22`. On toolchain 1.100.0, the rustup targets `aarch64-unknown-linux-gnu`, `aarch64-unknown-linux-musl` and `x86_64-unknown-linux-musl`. Nothing was installed in the VM; test files are in its `/home/admin/w`.

**Not mine:** toolchain 1.95.0 (created 17:11, before I started) and the `x86_64-unknown-linux-gnu` target (dated 15 November).

**Files:** `spikes/D/` has the patch, README, debuggees and scripts. `scratch/d/` has builds and the Ubuntu packages and can be deleted. The worktree has local WIP commits only, never pushed.

**VM incident:** `ferros-v01-linux` stopped by itself once during the work, with an empty log. I restarted it; the cause is unknown.
