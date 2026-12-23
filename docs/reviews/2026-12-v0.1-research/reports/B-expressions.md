# Track B: expressions and values

2026-12-22. Ferros commit 7128e489, macOS 27.2.1, Apple M4 (10 cores, shared; load average 4 to 8 during timings). Debuggees compiled by Homebrew rustc 1.100.1 unless stated. Spikes, logs and run instructions: `~/ferros-v01-research/spikes/B/README.md`. "Observed" means I ran it or read the code.

## Conclusions

1. **Build the native evaluator first.** A 282-line prototype over the existing `print` path engine evaluates `v.len() > 2 && p.x + 1 == 5` in about 45 µs (first evaluation in a session 18 ms). It matched rustc on 3,600 random well-typed expressions: 3,180 equal values, 420 where rustc panics and Ferros reports the same panic, none wrong. It never runs code, so it is safe for `print`, conditions, watches and hover. (Observed)
2. **Calling functions works on the current `Backend`, with exact restore.** Every register including V0-V31, FPSR and FPCR, plus the red zone and stack above it, was identical afterwards. A call and restore costs about 0.1 ms. The danger is not the call; it is panics, locks and threads inside system calls, and each has a specific fix below. (Observed)
3. **There is a better way to show `Debug` than prior art uses.** Point the `dyn Write` vtable at trap addresses and let the debugger serve `write_str`. It needs no allocation, no `String` and no std function lookup, and output can be capped mid-format. `Formatter`'s layout comes from DWARF. (Observed)
4. **Compiling with the user's rustc is feasible, but not as a dylib.** The obvious dylib design is silently wrong: it carries its own copy of the crate's statics. Compiling the probe *inside a copy of the user's crate* to an object file, and having the debugger bind its symbols to the running program, gave correct results with closures, new traits, private items and program statics, on stable. It is a later, experimental stage. (Observed)
5. **Do not pursue MIR interpretation.** It needs unstable compiler internals and gives nothing for this feature that stage 3 does not. (Sourced and Inferred; not prototyped)

## S1: injected calls

Driver: `spike_call.rs`, on the real `Session` and macOS backend. It uses `read/write_registers`, `read/write_memory` and `ResumeRequest` with one thread continuing and the rest suspended. The last two go through `backend_mut`, a test-only escape hatch, because `Session::resume` always resumes every thread (`crates/ferros-core/src/session/lifecycle.rs`, `resume_request`). A product needs a `Session`-level call operation.

| Case | Result (all Observed) |
|---|---|
| Integers, floats, struct return through x8, allocating function | Correct. All registers preloaded with patterns were identical after restore; 4,224 stack bytes and the trapped text identical; the program finished with the right output. |
| Stopped on each of 12 consecutive instructions from a function's entry | Correct at every one, red zone included. Scratch starts 128 bytes below `sp`, 16-byte aligned. |
| Function hits another breakpoint | Stops there and restores. The backtrace names the frame below the callee wrongly (`<Point as Debug>::fmt`), because the return address is a borrowed trap site. A product must label that frame. |
| Callee faults (I called a wrong function by accident) | Fault reported, registers restored, program finished normally. |
| Callee panics, plain call | **Crash inside the unwinder**, and after restoring registers `std::thread::panicking()` stays **true** in the program. Unusable. |
| Panic trapped at `rust_begin_unwind`, then abandoned | Panic count is clean, but destructors never ran: a held `Mutex` stayed locked and **the program later hung**. |
| Panic, called through the program's own `__rust_try` | Destructors ran, std's cleanup ran, `panicking()` false, registers exact. The mutex the callee held is now poisoned, so the program later panicked on `unwrap()`. That is Rust's own semantics, but the user must be told. |
| Mutex held by a suspended thread | Times out at 300 ms. Restoring registers alone is **not enough**: the thread is still blocked in the kernel and the program hangs. `thread_abort_safely` first, then restore: program finished correctly. |
| Thread already in a system call | Without an abort the call never starts. `thread_abort_safely` freed a semaphore wait but **not** a blocking `read`; `thread_abort` freed both. Restoring the old registers exactly then broke the program (crash in libdispatch), because the aborted wait looked finished. Moving `pc` back onto the `svc` so it re-executes fixed it. |
| Call while another thread, or the thread itself, is in the allocator | 400 stops, 162 inside the allocator, 800 allocating calls, no deadlock. This does not prove it cannot happen. |
| Pointer authentication | Not a problem seen: these are plain `arm64` programs. An `arm64e` target was not tested. |
| Hardened runtime with `get-task-allow` | Calls work the same. |

LLDB's debugserver also calls `thread_abort_safely` before saving registers ([DNBArchImplARM64.cpp](https://raw.githubusercontent.com/llvm/llvm-project/main/lldb/tools/debugserver/source/MacOSX/arm64/DNBArchImplARM64.cpp), `SaveRegisterState`). (Sourced)

### Debug output

- **Finding the function.** Match the demangled name `<T as core::fmt::Debug>::fmt` exactly, with `T` fully qualified. My first attempt matched loosely and called a different function. Ferros's `Variable::type_name` gives short names (`Point`, `Vec<u64, alloc::alloc::Global>`), so the lookup must use the qualified DWARF type and drop the default allocator.
- **Often there is none.** Only monomorphizations the program uses exist. In the test program `Point`, `Shape`, `LibPoint` and `u64` had one; `&[u64]`, `f64` and channel types had none under that name.
- **Layout stability**, read from DWARF of 9 toolchains:

| rustc | `Formatter` | `Arguments` |
|---|---|---|
| 1.86 | 64 bytes, options first | `pieces`, `fmt`, `args` (48 bytes) |
| 1.88 to 1.92 | 24 bytes, `buf` first | same as 1.86 |
| 1.93 to 1.100 and nightly | same as 1.88 | `template`, `args` (16 bytes) |

`Formatter` has been stable since at least 1.88 (1.87 not probed). `Arguments`, which `alloc::fmt::format` needs, changed again in 1.93 *and* requires building a byte template, so calling `format` is the more fragile entry point.

- **Cost.** `Point { x: 4, y: -2 }` took 11 stops, `Named("héllo", [...])` 30 stops, each about 1 ms in total. Capping at 12 bytes returned `Circle { c: ` and stopped cleanly.

## S2: compile and load

| Wall | Finding (Observed) |
|---|---|
| Same compiler | rustc refuses the user's rlib from any other build (E0514), even 1.100.0 against 1.100.1. I hit this by accident: `rustup run 1.100.0 cargo build` had used Homebrew's rustc. Take the compiler from `DW_AT_producer`, never from `PATH`. |
| Types in a binary crate, private items | A separate crate cannot name either (E0433, E0624). |
| Duplicate statics | **Silently wrong.** A dylib linking the user's rlib returned `bump() = 101, 102` from its own counter while the program's counter was untouched. |
| Library validation | Ad-hoc debuggee: `dlopen` works (32 ms). Hardened runtime: `dlopen` is refused ("different Team IDs"). |
| Injected pages | Code written by the debugger and set read+execute ran in **both**, unsigned. Read+write+execute was refused in both. Probably because a debugged process has relaxed signing (Inferred). |

What works instead: copy the crate's source, insert a one-line closure at the stopped line, compile with the exact Cargo flags (same `-C metadata`, so the same symbol names), pull missing std functions with `ld -r`, then load the object into the target. The debugger applies the relocations and binds every symbol the program already has to the program's copy. The compiler infers every local's type, so nothing has to be named.

- Correct: iterator chains, `match` with guards, a trait defined in the expression, a never-used type's `clone`, the program's real `LOCK` (reported held, which it was), `applib::bump()` (the program continued from the new value), a local after an `.await` in a generic `async fn`, statics in a release build.
- **Silently wrong once:** in a generic function the object holds one probe per instantiation. Picking the wrong one printed `["", ""]` for a `Vec<f32>`; the right one printed `[1.5, 2.5]`. The product must match the frame's exact instantiation or refuse.
- Refused by rustc with its own message: another crate's private method, unknown names, borrows that escape.
- Not solved: new `thread_local!` (aborts the program), unwinding through injected code (no unwind tables registered), locals held in registers in release builds, closure renumbering when the function already has closures, source edited since the build.

Compile time, one run each on a shared machine:

| Crate | Time |
|---|---|
| 60-line binary | 0.27 s, plus 0.03 s `ld -r`, 0.03 s load, under 1 ms to run |
| ferros-core (59,000 lines), type check only, warm | 0.45 s |
| ferros-core, probe edited, warm, per-unit objects | 3.5 to 4.2 s (5.4 to 5.8 s when the probe is first added or removed) |
| ferros-core, first compile with its own cache | 13.5 s |
| ferros-core as one object file | 18 s even when warm |

## Native evaluator prototype

Supported: literals with suffixes, `+ - * / %`, shifts and bit operators, comparisons, `&& || !`, primitive casts, `v[expr]`, deref, field paths, `str`/`String` comparison, `len()`, `is_empty()`, `is_some/none/ok/err()`, and `matches!(x, Variant)`.

**Reuse.** Path parsing, path evaluation, map lookup, enum decoding, string decoding and scalar reads are used unchanged. A path's text still goes to `Path::parse`; an index expression is evaluated first and spliced in as a literal. New code is the operator parser, a typed value, and arithmetic.

**Parser: hand-written, not `syn`.** `syn` with `full` and `parsing` added 1.06 MB to a stripped release binary, and answers `v[0` with "cannot parse string into token stream". `syn` is in Ferros's tree today only through procedural macros. It would also reject Ferros's own extensions, such as fields of an active enum variant.

**Semantics I recommend:** follow a debug build.
- Untyped literals take the other operand's type; an out-of-range literal is an error. Mixed types are an error naming the cast. Overflow and division by zero are errors, never wrapped values.
- Keep `f32` in single precision. The rustc comparison caught exactly this bug in my first version (10 wrong of 900).
- Look through references; do not call `Deref`, `Index`, `PartialEq` or any user operator.
- One deliberate difference: `-1 as u64` is accepted here, but rustc rejects it.
- Limits to lift later: `u128` above `i128::MAX`, strings of 1,024 bytes or more, comparing whole structs.

Existing conditions compare an integer literal with any width by value, so `u8_value == 300` is false today and would become an error. Decide this before merging the grammars.

## The four designs

| | 1. Native over DWARF | 2. Call existing functions | 3. User's rustc, object loaded | 4. MIR interpreter |
|---|---|---|---|---|
| Evidence | Prototype | Prototype | Prototype | Read only |
| Traits | Refused | Only existing impls | All | All |
| Generics | Reads any instance | Existing instances only | All; must match the frame's instance | All |
| Borrows | None; reads only | Unchecked | Checked by rustc | Checked or modelled |
| Private items | Yes | Yes | Yes in the edited crate; no in dependencies | Same as 3 |
| Never-monomorphized code | No | No | Yes | Yes |
| Side effects | None | Real | Real | Could be isolated |
| Deadlocks | Impossible | Timeout, abort, restore | Same as 2 | Must model or refuse locks |
| Panics | Reported as text | Through `__rust_try` | Abandon only, until unwind tables are registered | Interpreted |
| Async | Yes, paths already work | Yes; the callee must not block | Yes, tested after an `.await` | Hard; runtime state is live |
| Optimized builds | What DWARF can locate | Many functions are gone (`add` had no symbol in release) | Statics worked; locals in registers unsolved | Same limit on locals |
| macOS signing | None | None | Injected pages run; `dlopen` blocked if hardened | None |
| Toolchain | Any supported | Any; layout from DWARF | Exact compiler, **stable** | **Nightly**, `rustc_private` |
| Work per rustc release | Existing std layouts | Symbol names, `Formatter` check | Cargo flags, symbol naming | High: internal API |
| Latency | 45 µs | 0.1 ms; `Debug` 1 ms | 0.3 s small, 4 s large, 13 s first | Not measured |

On design 4: rustc's `Machine` trait offers hooks such as `load_mir`, `find_mir_or_eval_fn`, `ptr_from_addr_cast` and `before_memory_read` ([machine.rs](https://raw.githubusercontent.com/rust-lang/rust/master/compiler/rustc_const_eval/src/interpret/machine.rs)). `before_memory_read` receives an existing allocation id, so target memory would first have to be modelled as interpreter allocations with invented provenance. Miri itself installs on nightly ([README](https://raw.githubusercontent.com/rust-lang/miri/master/README.md)). (Sourced; the consequence is Inferred.)

## Prior art

- **BugStalker** ([source](https://github.com/godzie44/BugStalker), commit 1bb349fa, `src/debugger/call/`). Closest to design 2, for x86-64 register names. It builds a `String` vtable from four std functions looked up by name, with version switches at 1.95, 1.97 and 1.99, and three hand-written `Formatter` layouts. It waits with no timeout and expects a trap, so I see no handling of panics or deadlocks. It takes up to six integer, bool or address arguments and disables breakpoints during a call. The trap-served writer avoids all four name lookups.
- **Delve** ([`call` limits](https://raw.githubusercontent.com/go-delve/delve/master/Documentation/cli/README.md), [fncall.go](https://raw.githubusercontent.com/go-delve/delve/master/pkg/proc/fncall.go)). Calls are marked experimental, need a safe point and a runtime-provided protocol, resume all goroutines, and need the explicit `call` command. Rust has no such runtime protocol. Its plain [expression subset](https://raw.githubusercontent.com/go-delve/delve/master/Documentation/cli/expr.md) is close to stage 1.
- **GDB** ([rust-parse.c](https://sourceware.org/git/?p=binutils-gdb.git;a=blob_plain;f=gdb/rust-parse.c;hb=HEAD), 2,410 lines, hand-written; [manual](https://sourceware.org/gdb/current/onlinedocs/gdb.html/Rust.html)). No `if`, `match`, closures, trait method calls or operator overloading, and no `Drop`.
- **LLDB** ([Target.h](https://raw.githubusercontent.com/llvm/llvm-project/main/lldb/include/lldb/Target/Target.h)). Default expression timeout 500 ms. I did not examine its Rust expression limits.
- **evcxr** ([eval_context.rs](https://raw.githubusercontent.com/evcxr/evcxr/main/evcxr/src/eval_context.rs)). Builds with `-Cprefer-dynamic` and reports failure when a variable's type is private. It controls the whole program, so it avoids the duplicate-statics problem a debugger has.

## Recommended path

### Stage 1: operators in `print` and conditions
- **Syntax:** `print v.len() > 2 && p.x + 1 == 5`; `break main.rs:17 if n % 100 == 0 && name == "x"`; the same in logpoints, watches, DAP hover and MCP.
- **Modules:** new `ferros-core/src/values/expr/` (parser and evaluator); `values/path/eval.rs` (length and active variant); `values/condition.rs` and `session/conditions.rs` (a condition becomes a boolean expression); `session/value_tree.rs` (one entry point). An expression can name several variables, so front ends that use `Path::root` need the new entry point.
- **Boundary:** no `Backend` change, no ADR, no `unsafe`. Public API snapshots change.
- **Test:** keep the rustc comparison as a generated test. It found a real bug in one run.

### Stage 2: explicit calls
- **Syntax:** `call add(40, 2)`, `call lp.norm1()`, and a separate `debug <path>` for the type's own `Debug`.
- **Modules:** new `session/calls.rs`; the calling convention in `arch/arm64.rs`; panic entry, `__rust_try` and cleanup symbols in `TargetRuntime`; front ends.
- **`Backend` additions:** one operation that aborts a thread's kernel wait (`thread_abort_safely`, then `thread_abort`). It also needs mock, recording and replay support, and a trace format change.
- **ADR:** yes. Ferros has only read programs so far; "Ferros may run code in the target" is an owner decision.
- **First version:** scalar and reference arguments, scalar results, then `Debug`.

### Stage 3: `eval <any Rust>`, experimental
Start only if stage 2 is used. The object loader belongs in `ferros-macos` (Mach-O relocations), running rustc in the CLI, and `Backend` gains allocate and protect. Type-checking alone took 0.45 s on a large crate, so errors can be fast even when code generation is not.

### Safety policy
- `print`, conditions, logpoints, watches and hover never run target code. Only `call`, `debug` and `eval` do.
- Run only the selected thread, with user breakpoints off and a short timeout. On timeout: interrupt, abort the wait, restore, and say so.
- Refuse a thread that is inside a system call. Refuse in core dumps and replay.
- Catch panics through `__rust_try`. Under `panic = "abort"`, trap the panic entry and warn that locks and memory may be left behind.
- After any call, invalidate cached values and warn if the call panicked or timed out.

### Refusals (first five are from the prototype)

| Input | Message |
|---|---|
| `lp.norm1()` | `.norm1()` runs code in the program; use `call` to run it |
| `*p == *p` | operators on calltarget::Point are its trait implementations, code in the program; compare its fields instead |
| `local + p.x` | mismatched types: u64 + i32; cast one side, as in `x as u64` |
| `p.x + 2147483647` | attempt to add with overflow (i32) |
| `matches!(s, Shape::Square)` | calltarget::Shape has no variant Square |
| `debug v`, no impl | the program contains no `Debug` for `Vec<u64>`; `print` shows Ferros's own view |
| `call` in a system call | thread 3 is inside a system call; select a thread stopped in your code |

## Not tested
x86-64, Linux, `arm64e`, Swift or C++ frames, `panic = "abort"`, `dyn Trait` method calls, functions taking large structs by value, a real Tokio program under stage 3, workspaces with build scripts or procedural macros under stage 3, attach rather than launch, and any timing on an idle machine. The spike's object loader is not hardened against unusual relocations.
