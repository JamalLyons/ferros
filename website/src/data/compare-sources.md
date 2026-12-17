# Sources for the landing page comparison table

Internal. Not published on the site. Every cell of `compareRows` in `landing.ts` is backed by an entry here. When you change a cell, update its entry and the date.

Last reviewed: 2026-12-03 (Ferros watchpoints row: 2026-12-17). Versions checked: LLDB from Xcode (`lldb-2103.0.34.407`) and LLVM 23.1.7 docs, GDB 18.1 (2026-09-25), CodeLLDB v1.12.3 (2026-08-23), RustRover 2026.3, Rust 1.100.0.

LLDB and GDB were tested by hand on an Apple Silicon Mac against the `docs/guide/walkthrough.md` program. CodeLLDB and RustRover were checked from their documentation only, as agreed with the maintainer.

## Debugger engine

| Tool | Cell | Source |
|---|---|---|
| LLDB | Its own, in C++ | https://github.com/llvm/llvm-project |
| GDB | Its own, in C++ | https://sourceware.org/gdb/ |
| CodeLLDB | Bundled LLDB, Rust adapter | README and MANUAL.md: "bundles a complete LLDB package for every supported platform"; the adapter code is Rust. https://github.com/vadimcn/codelldb |
| RustRover | Bundled LLDB or GDB | https://www.jetbrains.com/help/rust/rust-switch-debuggers-and-renderers.html (macOS: LLDB only; Linux: either; Windows MSVC: LLDB; Windows GNU: GDB) |

## Apple Silicon Mac

| Tool | Cell | Source |
|---|---|---|
| LLDB | Yes | https://lldb.llvm.org/ ("macOS debugging for i386, x86_64 and AArch64"). Tested: break, step, `frame variable` and watchpoints work. |
| GDB | No native support | GDB 18.1 `gdb/configure.nat` and `gdb/configure.tgt` list Darwin native support for i386/x86-64 only. The Homebrew formula builds with `--target=x86_64-apple-darwin20` (https://github.com/Homebrew/homebrew-core/blob/main/Formula/g/gdb.rb). Tested, see the GDB transcript below: it loads the arm64 binary and sets a breakpoint, then `run` fails with `Don't know how to run.` and `help target` lists no native target. |
| CodeLLDB | Yes | README: "11.0+ for arm64"; releases ship `codelldb-darwin-arm64.vsix` |
| RustRover | Yes, through LLDB | Debugger docs above (LLDB on macOS). JetBrains does not state arm64 explicitly on that page. |

## Linux and Windows

| Tool | Cell | Source |
|---|---|---|
| LLDB | Yes | https://lldb.llvm.org/ (Windows ARM/AArch64 marked more experimental) |
| GDB | Yes | https://sourceware.org/gdb/news/ (Windows native through MinGW) |
| CodeLLDB | Yes | README: Linux x86_64/aarch64/armhf, Windows 10/11 x86_64 |
| RustRover | Yes | Debugger docs above |

## Rust value printing

| Tool | Cell | Source |
|---|---|---|
| LLDB | Python scripts shipped with Rust | `rust-lldb` imports `lib/rustlib/etc/lldb_lookup.py`, which registers summary and synthetic providers from `lldb_providers.py` (rust-lang/rust `src/etc/`). Tested: `Vec` and `HashMap` print through them. LLVM main has a new Rust language plugin (demangling, a `Vec` formatter; llvm-project PRs #232927 and #239745, Nov 2026), but no release includes it yet. Recheck this cell after the next LLVM release. |
| GDB | Python scripts shipped with Rust | `gdb_lookup.py` and `gdb_providers.py` in rust-lang/rust `src/etc/`, loaded by `rust-gdb` |
| CodeLLDB | Python scripts shipped with Rust | MANUAL.md: loads "LLDB data formatters provided by the Rust toolchain"; `lang_support/rust.py` finds them through `rustc --print=sysroot` |
| RustRover | Its own renderers | Debugger docs above: "Bundled renderers … implemented from scratch for both GDB and LLDB" (default and recommended; rustc's renderers are an option) |

## Expressions

| Tool | Cell | Source |
|---|---|---|
| LLDB | C++ syntax, not Rust | https://lldb.llvm.org/ ("converts debug information into Clang types"). Tested, transcript below. |
| GDB | Rust syntax, with limits | https://sourceware.org/gdb/current/onlinedocs/gdb.html/Rust.html ("reasonably complete"; no `if`/`match`/closures, tuple expressions, trait method calls, operator overloading, generic inference) |
| CodeLLDB | Its own simple syntax, or LLDB's | MANUAL.md: "simple" expressions by default, `/nat` for native LLDB, `/py` for Python |
| RustRover | Rust, compiled to MIR | https://blog.jetbrains.com/rust/2026/11/10/debugging-rust/ ("lowers it to MIR and sends it to the debugger"). Blog post only; no reference doc page found. Weakest cell in the table, recheck when JetBrains documents it. |

## Editor protocol (DAP)

| Tool | Cell | Source |
|---|---|---|
| Ferros | Built in: breakpoints, stepping, variables, hovers | `crates/ferros/src/dap/`; `crates/ferros-tests/tests/native/dap_breakpoints.rs`, `dap_inspect.rs` |
| LLDB | lldb-dap | https://lldb.llvm.org/use/lldbdap.html; LLVM 18 release notes ("lldb-vscode was renamed to lldb-dap") |
| GDB | Built in since GDB 14 | GDB 14 NEWS: "initial built-in support for the Debugger Adapter Protocol" |
| CodeLLDB | Is an adapter | README |
| RustRover | An IDE, not an adapter | It drives GDB/LLDB itself. Whether it uses DAP internally is not documented. |

## Watchpoints

| Tool | Cell | Source |
|---|---|---|
| Ferros | Yes, in hardware | `watch <path> [read\|write\|access]` on arm64 macOS (#873); `crates/ferros-tests/tests/native/watchpoints.rs`. Checked 2026-12-17. |
| LLDB | Yes | Tested: `watchpoint set variable result` was hit with `new value: 41` on arm64. Hardware support in debugserver `DNBArchImplARM64.cpp`. |
| GDB | Yes, where GDB runs | GDB manual, "Setting Watchpoints" (hardware where supported, otherwise software). Not available on Apple Silicon, since GDB cannot run programs there. |
| CodeLLDB | Yes | MANUAL.md: data breakpoints, need hardware support |
| RustRover | Not documented | Nothing found in RustRover's docs |

## License

| Tool | Cell | Source |
|---|---|---|
| Ferros | Apache-2.0 | `LICENSE` |
| LLDB | Apache-2.0 with LLVM exception | SPDX headers in llvm-project |
| GDB | GPL-3.0 or later | GDB `COPYING`; Homebrew formula `license "GPL-3.0-or-later"` |
| CodeLLDB | MIT | `LICENSE` in vadimcn/codelldb |
| RustRover | Proprietary, free for non-commercial use | https://www.jetbrains.com/help/rust/register.html; https://blog.jetbrains.com/rust/2024/09/05/pricing-and-licensing-changes-in-rustrover-and-the-rust-plugin/ |

## Transcripts

Program: the `docs/guide/walkthrough.md` example, built with `cargo build` (debug, packed dSYM), arm64. Line 17 is `let count = add_one(numbers.len() as u64);`.

### GDB 18.1 (Homebrew), installed for the test and then removed

```
GNU gdb (GDB) 18.1
This GDB was configured as follows:
   configure --host=aarch64-apple-darwin27.0.0 --target=x86_64-apple-darwin20
	     --enable-targets=all
Breakpoint 1 at 0x1000050cc: file src/main.rs, line 3.
Don't know how to run.  Try "help target".
target core -- Use a core file as a target.
target exec -- Use an executable file as a target.
target extended-remote -- Use a remote computer via a serial line, using a gdb-specific protocol.
target record-btrace -- Collect control-flow trace and provide the execution history.
target record-core -- Load a saved execution log, allowing replaying the last instructions.
target record-full -- Log program while executing and replay execution from log.
target remote -- Use a remote computer via a serial line, using a gdb-specific protocol.
target tfile -- Use a trace file as a target.
```

### rust-lldb (Xcode LLDB, Rust 1.100.0 formatters)

```
(lldb) breakpoint set -f main.rs -l 17
(lldb) run
warning: This version of LLDB has no plugin for the language "rust". Inspection of frame variables will be limited.
(lldb) frame variable
(unsigned long) seed = 40
(unsigned long) result = 41
(ferros_walkthrough::Point) point = {x:3, y:-4}
((u64, &str)) pair = (40, "two")
(alloc::vec::Vec<int, alloc::alloc::Global>) numbers = size=3 {
  [0] = 10
  [1] = 20
  [2] = 30
}
(std::collections::hash::map::HashMap<&str, int, std::hash::random::RandomState, alloc::alloc::Global>) ages = size=1 {
  [0] = ("ada", 36)
}
(int *) boxed = 0x0000000100628780
(lldb) p numbers[1]
error: type 'alloc::vec::Vec<int, alloc::alloc::Global>' does not provide a subscript operator
note: Expression evaluation in Rust not supported. Falling back to default language. Ran expression as 'Objective C++'.
(lldb) p point.x + point.y
(int) -1
(lldb) p add_one(1)
(unsigned long) 2
(lldb) p pair.1
(double) 0.10000000000000001
  Evaluated this expression after applying Fix-It(s):
    pair;.1
(lldb) p *boxed
(int) -1
(lldb) p ages["ada"]
error: no viable overloaded operator[] for type 'std::collections::hash::map::HashMap<&str, int, ...>'
note: Expression evaluation in Rust not supported. Falling back to default language. Ran expression as 'Objective C++'.
(lldb) watchpoint set variable result      # breakpoint at line 10
Watchpoint created: Watchpoint 1: addr = 0x16fdfe6b8 size = 8 state = enabled type = m
Watchpoint 1 hit:
new value: 41
```

`p pair.1` is worth noting: LLDB rewrote it to `pair;.1` and returned `0.1` instead of `"two"`, without an error.
