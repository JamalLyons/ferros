# Track C: Working with rustc, Cargo, std, and rustup as a Natural Extension of the Toolchain

**Date:** 2026-12-22  
**Scope:** Primary-source reading across `rust-lang/rust`, `rust-lang/cargo`, `rust-lang/goals`, `rust-lang/rfcs`, `rust-lang/surveys`, `rust-lang/rustc-dev-guide`, `rust-lang/rustc_codegen_cranelift`, `llvm/llvm-project`, `blog.rust-lang.org`, `blog.jetbrains.com`, `godzie44/BugStalker`, crates.io API, and locally installed toolchains (`rustc 1.94`–`1.100.0`, `1.102.0-nightly`, sysroot `/opt/homebrew/Cellar/rust/1.100.1`).  
**Evidence labels:** Every material claim is marked **Observed** (run or inspected directly), **Sourced** (opened primary URL), or **Inferred**.

---

## Executive Conclusions

1. **The 2026 Debugging Survey validates Ferros's core priorities—and highlights two major gaps.** Out of 2,173 respondents, only 46.8% currently use a debugger in Rust (27.6% used one in the past, 25.6% never have). The top pain points (n=1,481) are bad value representation (74.2%), unprintable/optimized-out variables (55.3%), over-stepping (38.8%), control-flow tracing (36.3%), and incomplete expression evaluation (33.8%). Stepping breaks most often in async/futures (28.1%), macros (23.0%), closures (16.5%), and iterators (15.4%). Mixed-language debugging is common (44.0% overall: C 70.4%, C++ 43.3%, Python 19.7%). On macOS, `lldb (in IDE)` is the top real debugger (15.5% of macOS workflow picks) followed by `lldb (CLI)` (8.03%). (**Sourced**)
2. **DWARF + Cargo stable interfaces already carry most of what a stable-Rust debugger needs, with two recent 2026 shifts Ferros must track.**
   - **`v0` symbol mangling became default on stable in Rust 1.97.0 (2026-07-09)** (`rust-lang/rust#151994`, **Observed** across installed `1.96` vs `1.97`–`1.100.0`).
   - **`profile.trim-paths` stabilized in Rust 1.101.0** (`rust-lang/cargo#17488`), with Cargo writing `<artifact>.trim-paths.json` unremap files and `rust-lldb`/`rust-gdb` loading them by default (`rust-lang/rust#163910`, merged 2026-11-27). Supporting `*.trim-paths.json` is low-cost, stable, and prevents broken source resolution when `trim-paths = "object"` becomes a future default (`rust-lang/cargo#17586`). (**Sourced**)
   - **`#[debugger_visualizer]` does not reach macOS binaries:** `emit_debug_gdb_scripts` is `false` on Apple targets (`compiler/rustc_target/src/spec/base/apple/mod.rs`), and Natvis is MSVC PDB-only. Only 1.69% of survey respondents use `#[debugger_visualizer]`. (**Observed** / **Sourced**)
3. **Do not bet Ferros on `rustc_private`, `rustc_public`, or `RUSTC_BOOTSTRAP`.**
   - `rustc_public` is **still not on crates.io** as of 2026-12-22 (`404 Not Found` on crates.io API; `@makai410` noted on `rust-lang/goals#266` on 2026-12-22 that progress has been slow due to limited bandwidth). (**Observed** / **Sourced**)
   - Every `rustc_private` tool (Kani, Flowistry/Aquascope) must pin a single nightly or beta toolchain; `RUSTC_BOOTSTRAP` is perma-unstable, explicitly discouraged by the Rust Project, and rejected by Cargo in build scripts. Even `cargo-semver-checks` (which invokes `RUSTC_BOOTSTRAP=1 cargo rustdoc -- -Zunstable-options --output-format=json`) breaks whenever rustdoc JSON format versions bump. (**Sourced** / **Observed**)
4. **There is no stable std layout manifest, and upstream LLDB is now building native Rust support.**
   - Std layouts are maintained manually in `src/etc/{lldb,gdb}_providers.py` and `library/core/*.natvis`. Upstream LLDB merged a minimal Rust language plugin (`llvm/llvm-project#232927`, 2026-11-04) and a C++ `Vec` data formatter (`llvm/llvm-project#239745`, 2026-11-24).
   - Meanwhile, `rust-lang/rust`'s `tests/debuginfo` is being rewritten to a debugger-agnostic JSON schema (`$DEBUGGER-repr`, MCP 936 / `rust-lang/rust#148483` and MCP 1012 / `#159635`). Ferros can run against that corpus as an external oracle. (**Sourced**)
5. **BugStalker's `core::fmt::Debug` printing is instructive—and shows why inferior-call `Debug` is fragile.** BugStalker injects `mmap`/`munmap` syscalls and a `CALL %rax; INT3` trampoline on Linux x86-64, synthesizes a `WriteStringVTable` and `core::fmt::Formatter` struct byte-for-byte in target memory, and must `version_switch!` across Rust 1.81, 1.85, 1.87, 1.95, 1.97, and 1.99 for both `Formatter` layout and internal symbol names. It only works if `<T as Debug>::fmt` was monomorphized into the binary. (**Observed** from source)
6. **Verified verbatim: JetBrains's 2026-11-10 RustRover blog post explicitly states RustRover lowers Rust expressions to MIR and sends them to GDB/LLDB.** (**Sourced**, HTTP 200 direct fetch)
7. **Distribution:** Ship `cargo-ferros` as a standard Cargo custom subcommand (`cargo ferros ...`) via Homebrew/cargo-binstall/crates.io. Becoming a `rustup` component requires `rust-lang` org governance, RFC approval, dual Apache-2.0/MIT licensing, and integration into `rust-lang/rust`'s `x.py dist` CI across Tier 1/2 hosts—not a near-term path for a small team. (**Sourced**)

---

## 1. Rust Debugging Survey 2026 Results

**Primary sources:**
- Blog post: [Rust debugging survey 2026 results](https://blog.rust-lang.org/2026/09/07/rust-debugging-survey-2026-results/) (Sam Kellam, 2026-09-07, **Sourced**)
- Full report PDF: [`debugging-survey-2026-report.pdf`](https://raw.githubusercontent.com/rust-lang/surveys/main/surveys/2026/debugging/report/debugging-survey-2026-report.pdf) (31 pages, charts read directly, **Sourced**)

### Demographics & Adoption
- Total responses: over 2,300 (n=2,321 on expertise; n=2,295 on current Rust use; n=2,173 on debugger use).
- Rust expertise (n=2,321): Intermediate **46.5%**, Advanced **42.7%**, Beginner **10.3%**, Never used Rust **0.5%**.
- Currently use Rust (n=2,295): Yes **95.4%**, No (used in past) **4.62%**.
- **"Do you use debuggers in Rust?"** (n=2,173):
  - **Yes:** **46.8%**
  - **No, I don't currently use debuggers in Rust, but I have in the past:** **27.6%**
  - **No, I have never used debuggers in Rust:** **25.6%**
  - (53.2% do not currently use a debugger in Rust.)
- Among former Rust users, nearly **3%** said debugging issues were the primary reason they stopped, and **24%** said partially responsible (small sample).

### Tools, Workflows, and OS Shares
- **"What tools and workflows do you use to debug Rust programs?"** (n=2,109, multiple answers):
  1. Print debugging (e.g. `println!`): **96.1%**
  2. The `dbg!` macro: **70.3%**
  3. `lldb` (in IDE): **38.5%**
  4. `gdb` (CLI): **29.0%**
  5. `gdb` (in IDE): **16.9%**
  6. `lldb` (CLI): **15.6%**
  7. "I don't know, I just hit 'Debug' in my IDE": **12.5%**
  8. Visual Studio debugger: **10.5%**
  9. Special embedded debugger: **7.3%**
  10. WinDbg: **4.1%**
  11. BugStalker: **2.0%**
- **Within-OS tool shares** (PDF p.10, "On OS X, % of tool selections"):
  - **Linux:** Print 34%, `dbg!` 25.1%, `gdb (CLI)` 11.5%, `lldb (in IDE)` 11.1%, `gdb (in IDE)` 5.82%, `lldb (CLI)` 4.8%, embedded 3.28%, "I don't know" 2.05%.
  - **Windows:** Print 36%, `dbg!` 23.9%, `lldb (in IDE)` 13.3%, Visual Studio debugger 7.27%, "I don't know" 5.6%, WinDbg 4.31%, `gdb (in IDE)` 3.99%.
  - **macOS:** Print 35.7%, `dbg!` 26.2%, `lldb (in IDE)` **15.5%**, `lldb (CLI)` **8.03%**, "I don't know" 4.07%, `gdb (in IDE)` 3.36%, `gdb (CLI)` 3.06%, embedded 2.16%.
  - **WSL:** Print 39.9%, `dbg!` 28.4%, `lldb (in IDE)` 10.7%, `gdb (CLI)` 6.62%, `gdb (in IDE)` 4.58%.
- **OS share per tool** (PDF p.11, "For users of tool X, % on OS Y"):
  - `lldb (in IDE)`: Linux **47.4%**, macOS **22.6%**, Windows **21.5%**, WSL **7.34%**, Other **1.14%**.
  - `lldb (CLI)`: Linux **53.5%**, macOS **30.7%**, Windows **7.09%**, WSL **5.26%**, Other **3.43%**.
  - `gdb (CLI)`: Linux **77.1%**, WSL 7.16%, Windows 7.02%, Other 4.41%, macOS 4.27%.
  - `gdb (in IDE)`: Linux **60.8%**, Windows 15.8%, macOS 12.0%, WSL 7.71%, Other 3.64%.
  - Print debugging (proxy for overall OS distribution): Linux **49.6%**, Windows **20.0%**, macOS **17.8%**, WSL **9.39%**, Other **3.2%**.
  - BugStalker: Linux **66%**, Windows 12.8%, WSL 8.51%, macOS 6.38%, Other 6.38% (small n; BugStalker is Linux x86-64 only).

### Usage, Mixed-Language, Pain Points, and Stepping Failures
- **"What are you using debuggers for?"** (n=1,860, multiple answers, PDF p.13):
  - Line-by-line stepping: **86.6%**
  - Stack traces: **53.8%**
  - Curiosity/learning: **29.4%**
  - Debugging async code: **25.0%**
  - Other: **10.2%**
- **Mixed-language debugging** (n=2,334 single answer, PDF p.18): **Yes 44.0%**, **No 56.0%**.
  - Languages among those who answered Yes (n=1,028, multiple answers, PDF p.19): **C 70.4%**, **C++ 43.3%**, **Python 19.7%**, **JavaScript 13.9%**, Other 5.8%, C# 5.3%, Java 5.3%, Kotlin 4.0%, Swift 3.5%, Go 3.0%, Zig 2.4%, Assembly 1.2%.
- **"When you DON'T use a debugger, why don't you?"** (n=1,943, multiple answers, PDF p.21):
  - Easier or faster through print debugging or logs: **81.3%**
  - Don't need to debug because my code works: **37.0%**
  - Language features I'm working with have poor debugger support: **25.5%**
  - Types from standard library have poor debugger support: **21.8%**
  - Types from external libraries have poor debugger support: **19.8%**
  - Don't know how to use debuggers: **17.3%**
  - Other: **16.0%**
  - Easier or faster to let an AI model debug my code: **13.2%**
- **Stepping issues** (n=2,036, PDF p.23–24): **51.4% Yes**, 48.6% No. When stepping issues occur (multiple answers):
  - Async code/futures: **28.1%**
  - Macros: **23.0%**
  - Closures: **16.5%**
  - Iterators: **15.4%**
  - Other: **9.7%**
  - Trait objects: **9.5%**
  - Panics: **9.1%**
  - Function pointers: **5.8%**
- **Pain points** (n=1,481, multiple answers, PDF p.30):
  1. Bad values repr. (e.g. `Vec<T>` is shown as a pointer): **74.2%**
  2. Cannot print variables (i.e. optimized-out code): **55.3%**
  3. Often step too many times and need to restart from scratch: **38.8%**
  4. Difficult to trace execution control flow: **36.3%**
  5. Incomplete support for the Expression parser: **33.8%**
  6. Conditional breakpoints don't trigger: **29.3%**
  7. Current line number jumps around unexpectedly: **28.2%**
  8. Cannot determine the actual type of trait objects: **26.9%**
  9. Unintuitive interface/errors: **23.6%**
  10. Irrelevant details (i.e. assembly views): **23.5%**
  11. Don't have a source view of the current line being run: **23.3%**
  12. Incorrect info shown (i.e. line nums, var values): **14.7%**
- **`#[debugger_visualizer]` awareness** (n=1,896, PDF p.27–28): Not aware **61.9%**, Not a library author **31.0%**, Aware and do not use **5.49%**, Aware and already use **1.69%**. Reasons for not using (n=114): No time to maintain (**50.0%**), Don't know how to write scripts (**48.2%**), Other (26.3%), Types don't need them (24.6%), Debugger not supported (12.3%).

**What this implies for Ferros:** Ferros's existing focus on Rust-native value rendering, Tokio async tasks/backtraces, trait-object dynamic type resolution, and zero-setup Cargo launch hits the top pain points directly. The biggest unmet demand from the survey is expression evaluation (33.8%), optimized-code variable visibility (55.3%), stepping ergonomics around macros/closures/iterators (15–23%), and C/C++ interop frames (44% mixed-language). Also note macOS is ~18–23% of Rust users (30.7% of `lldb CLI` users), while Linux is ~50%+.

---

## 2. What rustc and Cargo Already Emit (and Known Gaps)

### 2A. DWARF Contents and Known Gaps in `rustc`

| Feature / Area | What rustc emits today | Status / Stable? | Known gaps & tracking issues | What breaks on releases | Fallback when absent |
|---|---|---|---|---|---|
| **Traits & trait impls** | Traits are **not emitted into DWARF at all**. | Missing (no DWARF representation) | [`rust-lang/rust#33014`](https://github.com/rust-lang/rust/issues/33014) (open, updated 2026-11-26): GDB/debuggers cannot know which traits a type implements or resolve `x.method()` for trait methods. Requires LLVM `DIBuilder` + DWARF (`DW_TAG_interface_type`) + debugger changes (**Sourced**: `rustc-dev-guide`). | N/A (absent) | Infer inherent/monomorphized symbols from DWARF subprogram names / symbol table (fragile; misses un-monomorphized impls). |
| **Trait objects & vtables** | Emits a `DW_TAG_structure_type` named `vtable` with `DW_AT_containing_type` pointing to the concrete type DIE (**Sourced**: `rustc-dev-guide`). | Stable (DWARF extension) | [`rust-lang/rust#125126`](https://github.com/rust-lang/rust/issues/125126) (open): vtable symbols are not marked artificial in DWARF. | Rare vtable layout/symbol naming shifts (e.g., upcasting). | Read vtable pointer, look up symbol at vtable address, demangle `<Concrete as Trait>::vtable`. |
| **Generics (types vs consts)** | Generic **type** parameters emitted as `DW_TAG_template_type_parameter`; generic **const** parameters are **not** emitted (**Sourced**: `rdg_rust_codegen.md`). | Stable (types only) | [`rust-lang/rust#85286`](https://github.com/rust-lang/rust/issues/85286) (open): LLVM backend does not emit debuginfo for const generics. [`rust-lang/rust#107351`](https://github.com/rust-lang/rust/issues/107351) (open, updated 2026-12-09): enums, generators, and async envs have generic arguments at the wrong DIE level. | Type name string formatting can change between releases. | Parse const-generic values from the type name string when present. |
| **Constants & statics** | Statics get `DW_TAG_variable` with `DW_AT_location`; `const` bindings are **not** emitted into DWARF. | Stable (statics only) | [`rust-lang/rust#95903`](https://github.com/rust-lang/rust/issues/95903) (open): `const` bindings don't appear in debug info. [`rust-lang/rust#32574`](https://github.com/rust-lang/rust/issues/32574) (open): incorrect `DW_AT_location` for some statics. | N/A | Read source file / AST if evaluating a constant expression. |
| **Macros & `#[collapse_debuginfo]`** | `#[collapse_debuginfo(yes/no/external)]` stabilized in 1.79 ([`rust-lang/rust#100758`](https://github.com/rust-lang/rust/issues/100758), closed 2024-04-26); `-C collapse-macro-debuginfo` stable (**Observed** in `rustc 1.100.0 -C help`). | Stable | [`rust-lang/rust#150827`](https://github.com/rust-lang/rust/issues/150827) (open): represent macros as inline functions in debuginfo; RFC 2117 historical. Stepping still hits macro expansion noise (23.0% of survey). | Macro hygiene/span tweaks change line tables. | Step-over heuristics for same-line/call-site spans. |
| **Closures** | Emitted as anonymous struct types (`{closure_env#N}`) capturing upvars. | Stable | [`rust-lang/rust#33121`](https://github.com/rust-lang/rust/issues/33121) (open): DWARF does not describe closure type cleanly; stepping into closures trips 16.5% of users. | Closure env naming / capture-by-field changes. | Display struct fields of `{closure_env#...}` directly. |
| **Coroutine / `async fn` layouts** | Emitted as `DW_TAG_structure_type` with `DW_TAG_variant_part` (`Unresumed`, `Returned`, `Panicked`, `Suspend0..N`) (**Sourced**: `rdg_rust_codegen.md`). | Stable | [`rust-lang/rust#107351`](https://github.com/rust-lang/rust/issues/107351) (open): generic args at wrong level; state-machine variant names and discriminant layouts are internal to rustc. | Layout optimizations (e.g., `async-future-memory-optimisation` / `async-statemachine-optimisation` 2026 goals) can change variant packing. | Read DWARF `DW_TAG_variant_part` generically rather than hardcoding state numbers. |
| **Niche enums** | Emitted as `DW_TAG_variant_part` (DWARF extension for tagless/niche discriminated unions, DWARF issue 180517.2). | Stable | Historical issues (#59509, #84670) closed; Rust 1.97.0 changed encoding of certain `enum`s without layout guarantees ([`rust-lang/rust#155473`](https://github.com/rust-lang/rust/pull/155473), **Sourced**: `RELEASES.md`). | Non-`#[repr]` enum discriminant/niche placement can change on any release. | Always read DWARF `DW_TAG_variant_part` / `DW_AT_discr_value` / default variant rather than assuming Rust enum layout rules. |
| **Zero-sized types (ZSTs)** | Emitted as 0-byte `DW_TAG_structure_type`; locals of ZST type often have no `DW_AT_location` (no storage). | Stable | Values without location expressions look "missing" unless debugger recognizes `byte_size == 0` and synthesizes the unit/ZST value. | Low breakage. | Synthesize ZST value directly from its DWARF type when `byte_size == 0`. |
| **Type aliases** | **Not emitted** (`DW_TAG_typedef` is used for debugger workarounds, not source `type Foo = Bar;`) (**Sourced**: `rdg_rust_codegen.md`). | Missing | Documented limitation in `rustc-dev-guide/src/debuginfo/rust-codegen.md`. | N/A | Show underlying concrete type name. |
| **Line-tables-only (`-C debuginfo=1` / `line-tables-only`)** | Emits line tables and subprogram ranges, **no variable or type DIEs** (**Observed**: `rustc -C help`). | Stable | Common in large Rust builds (e.g., Zed benchmark in `goal_cg_clif.html`). | Stable. | Honest "no variable debuginfo (compiled with line-tables-only)" diagnostic; backtraces/breakpoints still work. |
| **Optimized code (SROA / LLVM salvage)** | LLVM optimizes variables into registers, splits structs (SROA), or drops values (`<optimized out>`). | Stable (best-effort) | [`rust-lang/rust#68817`](https://github.com/rust-lang/rust/issues/68817) (open): `llvm.dbg.value` vs `llvm.dbg.declare`; [`rust-lang/rust#46698`](https://github.com/rust-lang/rust/issues/46698) (open): arguments `<optimized out>`; [`rust-lang/rust#134909`](https://github.com/rust-lang/rust/issues/134909) (open): ICF/merged call stacks break optimized backtraces; [`rust-lang/rust#167159`](https://github.com/rust-lang/rust/issues/167159) (open): cleanup blocks wrong lines. | Every LLVM upgrade (e.g. LLVM 23 in `#158734` -> regression `#166324`) can shift location lists. | Evaluate full DWARF location lists + `DW_OP_piece`/`DW_OP_stack_value`/`DW_OP_implicit_value`; report `<optimized out>` honestly when no location covers PC. |

### 2B. Toolchain Mechanisms, Flags, and Cargo Interfaces

| Mechanism | Status (as of 2026-12-22) | Works on stable Rust? | Details & Links | What breaks on release | Fallback when absent |
|---|---|---|---|---|---|
| **Symbol mangling `v0`** | **Default on stable since Rust 1.97.0 (2026-07-09)** ([`rust-lang/rust#151994`](https://github.com/rust-lang/rust/pull/151994); tracking [`#60705`](https://github.com/rust-lang/rust/issues/60705) still open). **Observed** in `rustc 1.96` (`legacy` default) vs `1.97`–`1.100.0` (`v0` default). | **Yes** (default >= 1.97; `-C symbol-mangling-version=v0` on older). | `v0` encodes full crate/generic/impl paths unambiguously. Note [`rust-lang/rust#159426`](https://github.com/rust-lang/rust/issues/159426) (open): large arm64 macOS debug binaries failing to exec since v0 default. | Symbol names changed at 1.97 (see BugStalker `drop_in_place` -> `drop_glue` break); `#165061` changed hash disambiguator encoding. | Support both `legacy` and `v0` demangling (`rustc-demangle`). |
| **`#[debugger_visualizer]`** | Stable since 1.71 ([`rust-lang/rust#95939`](https://github.com/rust-lang/rust/issues/95939), [RFC 3191](https://rust-lang.github.io/rfcs/3191-debugger-visualizer.html)). | **Yes** (ELF GDB & MSVC PDB only). | **Does NOT reach macOS Mach-O binaries**: `compiler/rustc_target/src/spec/base/apple/mod.rs` sets `emit_debug_gdb_scripts: false` (**Observed**). On ELF leaf crates (`Executable`/`Dylib`/`Cdylib`/`StaticLib`/`Sdylib`), `rustc_codegen_llvm/src/debuginfo/gdb.rs` embeds `.debug_gdb_scripts` with `\x01gdb_load_rust_pretty_printers.py\0` plus `\x04<name>\n<python>\0`. On MSVC, `/NATVIS` embeds into PDB. No LLDB support yet. | N/A on macOS; GDB Python API changes on Linux. | Built-in Rust-aware pretty-printers in Ferros (already present). |
| **`rust-src` component** | Stable rustup component (`rustup component add rust-src`). | **Yes** | Installs std/core/alloc sources at `$(rustc --print sysroot)/lib/rustlib/src/rust/library/`. Since [`rust-lang/rust#129687`](https://github.com/rust-lang/rust/pull/129687), rustc remaps `/rustc/<hash>` to local `rust-src` if present at compile time (unless `--remap-path-prefix` or `trim-paths` overrides it). | Source file paths in std move between releases; commit hash changes every release. | Map `/rustc/<commit>/library/...` to active sysroot's `lib/rustlib/src/rust/library/...`, or show assembly/frame without source. |
| **Cargo `--message-format=json`** | Stable. | **Yes** | Emits `compiler-artifact` records with exact executable path, target kind, `profile`, `features`, `filenames`, `package_id`. | Schema is backwards-compatible (additive). | User passes binary path directly (`ferros launch ./bin`). |
| **`cargo metadata`** | Stable (`--format-version 1`). | **Yes** | Workspace root, package graph, targets, manifest paths. Does not include feature resolution or exact build units. | Backwards-compatible. | Walk upward for `Cargo.toml` or operate without workspace metadata. |
| **`--unit-graph` / `--build-plan` / Cargo plumbing** | `--unit-graph`: unstable ([`rust-lang/cargo#8002`](https://github.com/rust-lang/cargo/issues/8002)). `--build-plan`: **closed/deprecated for removal** ([`rust-lang/cargo#5579`](https://github.com/rust-lang/cargo/issues/5579), closed 2025-11-06; FCP in `#7614`). **Cargo plumbing commands**: 2026 Project Goal ([`goals.rust-lang.org/2026/cargo-plumbing.html`](https://goals.rust-lang.org/2026/cargo-plumbing.html), [`rust-lang/goals#264`](https://github.com/rust-lang/goals/issues/264)), still prototyping in `crate-ci/cargo-plumbing`. | **No** (all unstable/experimental). | Goal #264 has no assigned task owner as of 2026 and needs refactoring of Cargo internals (`cargo-plumbing#82`). | Unstable JSON schemas can break without notice. | Stick to stable `cargo build --message-format=json` + `cargo metadata`. |
| **`-Zbuild-std`** | Unstable; active 2026 Project Goal ([`goals.rust-lang.org/2026/build-std.html`](https://goals.rust-lang.org/2026/build-std.html), [`rust-lang/goals#274`](https://github.com/rust-lang/goals/issues/274)). | **No** (nightly only). | As of 2026-12-03 update on `#274`, Cargo merged the new `build-std.{when, crates}` UI (`rust-lang/cargo#17602`) and builtin-dependency internals (`#17497`–`#17539`), moving toward replacing `-Zbuild-std`. | Flag/config syntax transitioning from `-Zbuild-std` to `build-std.{when, crates}`. | Prebuilt std from rustup (no debuginfo for std unless user builds std from source). |
| **`profile.trim-paths`** | **Stabilized in Rust 1.101.0** ([`rust-lang/cargo#17488`](https://github.com/rust-lang/cargo/pull/17488), RFC 3127). Default not yet changed (proposed in [`rust-lang/cargo#17586`](https://github.com/rust-lang/cargo/issues/17586)). | **Yes (from 1.101.0)** | With `trim-paths = "object"` and debuginfo on, Cargo writes `<artifact>.trim-paths.json` (`v: 1`, `rust_version`, `workspace_root`, `remaps: [{from, to}]`). `rust-lldb`/`rust-gdb` load it by default ([`rust-lang/rust#163910`](https://github.com/rust-lang/rust/pull/163910), merged 2026-11-27). | Default `DW_AT_comp_dir` becomes `"."` when enabled; debuggers that ignore `*.trim-paths.json` fail to find non-workspace / std / registry sources. | Read `<artifact>.trim-paths.json` if present alongside binary; fall back to `DW_AT_comp_dir` + workspace root. |
| **`split-debuginfo`** | Stable (`off`, `packed`, `unpacked`). | **Yes** | macOS Cargo dev profile defaults to `unpacked` since [`rust-lang/cargo#9298`](https://github.com/rust-lang/cargo/pull/9298) (2021-03-26); rustc Apple target default is `packed` (`.dSYM`). Note [`rust-lang/rust#161824`](https://github.com/rust-lang/rust/issues/161824) (open): `*.rcgu.o` files accumulate with `unpacked` since 1.88. | Occasional `.dwo`/`.rcgu.o` reuse bugs (`#167153`, `#161824`). | Ferros already handles Mach-O OSO debug map (`unpacked`) and `.dSYM` (`packed`). |
| **`CARGO_PROFILE_*`** | Stable environment variables (e.g. `CARGO_PROFILE_DEV_DEBUG=2`, `CARGO_PROFILE_DEV_SPLIT_DEBUGINFO=unpacked`). | **Yes** | Allows a debugger wrapper to override profile settings without editing `Cargo.toml`, though changing debuginfo level triggers a rebuild. | Stable. | Use project's existing profile as-is. |
| **`-Zembed-source`** | Unstable nightly flag (**Observed** in `rustc 1.102.0-nightly -Z help`). Requires DWARF 5 (`DW_LNCT_source`). | **No** (nightly only). | Embeds full source text into DWARF line tables. Still has rough edges with `remap-debuginfo` (`rust-lang/rust#166344`, fixed 2026-11-27). | Unstable flag; Apple's tools expect DWARF <= 4 by default. | Read source files from disk via DWARF paths + `*.trim-paths.json` + `rust-src`. |
| **Cranelift backend (`rustc_codegen_cranelift`)** | Nightly rustup component `rustc-codegen-cranelift-preview` (**Observed** in `rustup component list --toolchain nightly`: `rustc-codegen-cranelift-aarch64-apple-darwin`). macOS arm64 is supported (✅ in `Readme.md`). | **No** (nightly + `-Zcodegen-backend`). | Emits DWARF via `gimli::write`: has **line info, backtraces, unmangled symbol names, and statics**, but **NO arguments/locals, NO full type DIEs, NO inlining, NO unwinding on macOS** (`-Cpanic=abort` default). Tracked in [`rustc_codegen_cranelift#166`](https://github.com/rust-lang/rustc_codegen_cranelift/issues/166) (open, updated 2026-08-29). | Nightly-only component; experimental DWARF. | Detect producer `"rustc version ... with cranelift"` in `DW_AT_producer` and report honestly that local variables are not emitted by Cranelift. |

**What this implies for Ferros:** Reading `<artifact>.trim-paths.json` (stabilized in 1.101) and detecting Cranelift's `DW_AT_producer` are high-leverage, low-risk integrations that work cleanly with stable/standard toolchains. Do not build on `--unit-graph`, `--build-plan`, or `-Zembed-source`.

---

## 3. Compiler Access (`rustc_driver`, `rustc_private`, `rustc_public`, rustdoc JSON, and Compiler Dumps)

### 3A. Current State of `rustc_public` (as of 2026-12-22)
- **crates.io status:** **Not published.** Direct queries to `https://crates.io/api/v1/crates/{rustc_public,rustc-public,rustc_public_bridge,stable_mir}` all returned **HTTP 404 Not Found** on 2026-12-22 (**Observed**).
- **2026–2027 Project Goal:** [Publish first version of `rustc_public` on crates.io](https://goals.rust-lang.org/2026/rustc-public.html) (`rust-lang/goals#266`, owner `@makai410`, champion `@celinval`). Still consumed only as an in-tree `extern crate` on nightly via `#![feature(rustc_private)]`.
- **Latest status (`rust-lang/goals#266`, updated 2026-12-22):** Josh sync for `rust-lang/rustc_public` hit a `t-infra` blocker (2026-10-03); `@makai410` reported on 2026-10-30 ("No real progress in the last month") and **2026-12-22** ("Progress has been slow since we've both had limited bandwidth these days. I'll have some time off early next year..."). (**Sourced**)
- **Works on stable Rust?** **No.** Multi-version rustc support and SemVer are explicitly described in the goal doc as "still hypothetical for now."

### 3B. How Existing Compiler-Coupled Tools Match Toolchains and Distribute

| Tool | Compiler Interface | Toolchain Matching & Distribution | Works on user's arbitrary stable Rust? | What breaks on release |
|---|---|---|---|---|
| **Clippy** | `rustc_driver` / `rustc_private` | Lives in `rust-lang/rust` (`src/tools/clippy`), built & shipped by `rustup` in lockstep with every `rustc` release (`rustup component add clippy`). | Yes, **only** because `rust-lang` builds it with every toolchain. | Every compiler internal API change (fixed in-tree before merge). |
| **Miri** | `rustc_driver` / `rustc_private` | Lives in `rust-lang/rust` (`src/tools/miri`), shipped as a nightly `rustup` component (`miri`), compiled in lockstep with `rustc`. | No (nightly only; builds std from `rust-src` on the fly). | Every internal MIR/rustc change (fixed in-tree/subtree sync). |
| **rust-analyzer (`proc-macro-srv`)** | `rustc_private` ABI for proc-macro dylibs | `rust-analyzer-proc-macro-srv` is shipped **inside each `rustc` sysroot** (`src/tools/rust-analyzer` in `rust-lang/rust`) so the host `rust-analyzer` binary spawns the target toolchain's own `proc-macro-srv` over IPC. | Yes, because `rust-lang` ships the ABI-matched server binary inside every toolchain. | Proc-macro ABI changes every release; decoupled via IPC to the sysroot binary. |
| **Kani** | `rustc_driver` / `rustc_private` + `rustc_public` | Distributed via `cargo install kani-verifier` + `cargo kani setup`, which downloads a **pinned** prebuilt `kani-compiler` + pinned toolchain (**Observed** in `model-checking/kani/rust-toolchain.toml`: `channel = "beta-2026-12-22"`, components `rustc-dev`, `rust-src`, `llvm-tools`). | **No**—runs its own pinned toolchain, not the user's arbitrary `rustc`. | Must rebase `kani-compiler` on every Rust release; cannot analyze code using features newer than Kani's pinned toolchain. |
| **Flowistry / Aquascope** | `rustc_driver` / `rustc_private` via `rustc_plugin` | Pins a specific nightly in `rust-toolchain.toml` (**Observed** in `willcrichton/flowistry/rust-toolchain.toml`: `channel = "nightly-2026-05-01"`, components `rust-src`, `rustc-dev`, `llvm-tools-preview`). Installs via `rustup` + `cargo` or prebuilt VS Code extension binary for x86-64 (ARM Macs compile from source). | **No**—requires that exact pinned nightly. | Breaks on nearly every nightly bump; requires manual port. |
| **`cargo-semver-checks`** | **rustdoc JSON** (`rustdoc-types` 0.61.0 on crates.io, **Observed**) | Distributed as a normal `cargo install` binary (`0.52.0`, 2026-12-02). Invokes `RUSTC_BOOTSTRAP=1 cargo rustdoc -- -Zunstable-options --output-format=json` (**Observed** in `src/data_generation/generate.rs`). | **Works with user's stable `rustc` via `RUSTC_BOOTSTRAP=1`**, within a supported window of rustdoc JSON format versions. | Breaks whenever rustdoc JSON `format_version` bumps (unstable, tracking [`rust-lang/rust#76578`](https://github.com/rust-lang/rust/issues/76578)); must ship a new `cargo-semver-checks` release to support new format versions. |

### 3C. What Compiler Interfaces Can Provide That DWARF Cannot

| Compiler Source | Status / Stable? | What it provides beyond DWARF | Limitations & Breakage | Fallback when absent |
|---|---|---|---|---|
| **`rustc_driver` / `rustc_private` / `rustc_public`** | Unstable / Nightly (`rustc-dev` component). | Full trait/impl tables, exact `TyCtxt` layouts, MIR bodies + lexical scopes, drop flags (elaborated MIR), Polonius borrow facts (`-Zpolonius=next`, 2026 Goal [`goals/2026/polonius.html`](https://goals.rust-lang.org/2026/polonius.html) / `#118` stabilizing Polonius Alpha), coroutine state-machine MIR. | Requires matching exact `rustc` binary/dylib (`librustc_driver`), re-running front-end typechecking on the user's crate graph, and nightly/pinned toolchain. | DWARF + runtime memory inspection. |
| **rustdoc JSON** (`-Zunstable-options --output-format json`) | Unstable ([`rust-lang/rust#76578`](https://github.com/rust-lang/rust/issues/76578)); usable on stable only via `RUSTC_BOOTSTRAP=1`. | Trait definitions, trait impls (`impl Trait for Type`), inherent methods, type aliases, doc comments, `const` item definitions (with `--document-private-items`). | **No layouts, no MIR, no local variables, no monomorphizations, no private function bodies**; slow on large dependency graphs; format version breaks across releases. | DWARF type/subprogram tables. |
| **`-Zprint-type-sizes`** | Unstable nightly flag (**Observed** in `rustc -Z help`). | Prints exact byte size, alignment, field offsets, padding, and enum variant sizes/discriminants to stdout during compilation. | Text output (not JSON), nightly-only, requires rebuilding the crate with the flag. | DWARF `DW_AT_byte_size`, `DW_AT_data_member_location`, `DW_TAG_variant_part`. |
| **`-Zdump-mir=<filter>`** | Unstable nightly flag (**Observed** in `rustc -Z help`). | Dumps MIR passes (text/dot) including scopes, drop elaboration, coroutine state transform. | Text/human format, nightly-only, requires rebuild, huge output. | DWARF line tables + inlined subroutine DIEs + disassembly. |
| **`--emit=metadata` (`.rmeta`) & `-Zalways-encode-mir`** | `--emit=metadata` is stable; `-Zalways-encode-mir` and `-Zls` are unstable (**Observed**). | `.rmeta` contains crate metadata (traits, impls, types, generic MIR); `-Zalways-encode-mir` forces MIR of all functions into `.rmeta`. | **`.rmeta` binary format is completely internal and unstable**—only readable by the exact same `rustc` version/commit. | Never parse `.rmeta` from an external tool. |

### 3D. Matching Sidecar Compiler Data to the Exact Debugged Binary
- **Mach-O `LC_UUID`:** Uniquely identifies a linked executable/dylib and its `.dSYM` / OSO objects (already standard on macOS).
- **Crate Hash (SVH — Strict Version Hash) & `StableCrateId`:** `rustc` computes a crate hash (`-Z metadata-crate-hash=yes` by default, **Observed**) embedded into `.rmeta`, symbol mangling (`v0` crate disambiguator), and Cargo artifact filenames (`libfoo-<hash>.rlib`).
- **Dep-info (`--emit=dep-info` / `.d` files):** Stable; lists every source file path that fed a compilation unit. Combined with DWARF5 `DW_LNCT_MD5` / `-Z src-hash-algorithm` source checksums, this verifies source freshness.
- **Implication:** Any out-of-band compiler pass (e.g., rustdoc JSON) does **not** carry the binary's `LC_UUID`, so it can only be matched heuristically by `(workspace_root, Cargo.lock, git/mtime/source-hash, rustc -Vv)` and can drift if flags/features differ.

**What this implies for Ferros:** Ferros must never require `rustc_private` or a pinned nightly to debug a user's program. If Ferros ever adds optional compiler-assisted features (e.g. trait-impl lookup for expression evaluation), `rustdoc JSON` (or `rustc_public` once it actually ships on crates.io and stabilizes) should be strictly optional, cached per build, and gracefully degrade to pure DWARF.

---

## 4. `RUSTC_BOOTSTRAP`: Official Position, Real-World Usage, and Cargo Rules

**Primary source:** [`src/doc/unstable-book/src/compiler-environment-variables/RUSTC_BOOTSTRAP.md`](https://github.com/rust-lang/rust/blob/main/src/doc/unstable-book/src/compiler-environment-variables/RUSTC_BOOTSTRAP.md) (**Sourced**, read in full).

### Exact Official Position (Verbatim Quotes)
- **Status:** *"This feature is perma-unstable and has no tracking issue."*
- **What it does:** *"The `RUSTC_BOOTSTRAP` environment variable tells rustc to act as if it is a nightly compiler; in particular, it allows `#![feature(...)]` attributes and `-Z` flags even on the stable release channel."* (`1` = all crates, `crate_name` = specific crate, `-1` = emulate stable on nightly per `rust-lang/rust#132993`.)
- **Stability policy:**
  > *"Despite being usable on stable, this is an unstable feature. Like any other unstable feature, we reserve the right to change or remove this feature in the future, as well as any other unstable feature that it enables. Using this feature opts you out of the normal stability/backwards compatibility guarantee of stable."*
  > *"Although we do not take technical measures to prevent it from being used, we strongly discourage using this feature. If at all possible, please contribute to stabilizing the features you care about instead of bypassing the Rust project's stability policy."*
- **Why it isn't locked down again:**
  > *"However, doing so is extremely disruptive for several major projects that we very much want to keep using the latest stable toolchain version, such as Firefox, Rust for Linux, and Chromium. We continue to allow `RUSTC_BOOTSTRAP` until we can come up with an alternative that does not disrupt our largest constituents."*

### Who Uses It & What Cargo / Build Scripts Do
- **Major users named by Rust itself:** `rustc` bootstrap (`x.py`), Firefox, Rust for Linux, Chromium (**Sourced**: Unstable Book).
- **Tooling users:** `cargo-semver-checks` sets `RUSTC_BOOTSTRAP=1` when spawning `cargo rustdoc` for JSON output (**Observed** in `src/data_generation/generate.rs` and `src/witness_gen/artifacts.rs`).
- **Cargo build scripts:** Cargo **disallows** `cargo::rustc-env=RUSTC_BOOTSTRAP=...` in `build.rs` ([`rust-lang/cargo#9181`](https://github.com/rust-lang/cargo/pull/9181), `compiler-team#350`, **Observed** in `rust-lang/cargo/src/compiler/custom_build.rs`). If `RUSTC_BOOTSTRAP` is already set in the user's environment, Cargo downgrades the error to a warning so `RUSTC_BOOTSTRAP=<crate>` still works.
- **Opt-out:** Crates can forbid unstable features with `#![forbid(unstable_features)]`.

**What this implies for Ferros:** Ferros must **not** rely on `RUSTC_BOOTSTRAP=1` during normal builds or debugging. Using it silently opts the user's build out of Rust's stability guarantees, invalidates Cargo's build fingerprint cache (causing full rebuilds), and is explicitly discouraged by the Rust Project.

---

## 5. Standard Library Layouts, Visualizers, and Debuginfo Test Suites

### 5A. What Exists in the Sysroot Today
Inspected directly in `$(rustup run 1.100.0 rustc --print sysroot)/lib/rustlib/etc` (**Observed**):
- `lldb_providers.py` (59.9 KB), `lldb_lookup.py` (20.3 KB), `rust_types.py` (4.2 KB)
- `gdb_providers.py` (16.9 KB), `gdb_lookup.py` (3.8 KB), `gdb_load_rust_pretty_printers.py` (0.5 KB)
- In `rust-lang/rust/library/core/` (**Observed**): `intrinsic.natvis`, `liballoc.natvis`, `libcore.natvis`, `libstd.natvis` (embedded into MSVC PDBs via `#[debugger_visualizer(natvis_file = "...")]`).

### 5B. Maintenance Model and Fragility
- **No stable layout manifest exists.** All three sets of visualizers (LLDB Python, GDB Python, MSVC Natvis) are hand-maintained in `rust-lang/rust` and hardcode private std field names (`buf.inner.ptr.pointer.pointer`, `table.bucket_mask`, `ctrl`, etc.).
- When std internals change (e.g., `HashMap` / `hashbrown` refactors, `RawVecInner` changes, `String`/`Vec` internal wrappers), visualizers break silently unless caught by `tests/debuginfo`.
- **No accepted RFC or proposal exists** for a cross-debugger, std-provided declarative layout description. In the 2026-11-02 Maintainer Spotlight ([`@Walnut356`](https://blog.rust-lang.org/inside-rust/2026/11/02/maintainer-spotlight-anthony-bolden-walnut356/)), Anthony Bolden mentioned ideas like LLDB's improved plugin interface, formatter bytecode (`https://lldb.llvm.org/resources/formatterbytecode.html`, **Sourced** in `rdg_visualizers.md`), or shipping visualizers written in Rust—none are yet an RFC or stable contract.
- **Works on stable Rust?** The sysroot Python scripts ship with every stable toolchain, but they target LLDB's `SBValue` / GDB's `gdb.Value` Python APIs, not a format-neutral data spec.

### 5C. Debuginfo Test Suites Ferros Could Run or Join
- **`rust-lang/rust`'s `tests/debuginfo`:** Undergoing a major rewrite under **MCP 936** ([`rust-lang/compiler-team#936`](https://github.com/rust-lang/compiler-team/issues/936), tracked in [`rust-lang/rust#148483`](https://github.com/rust-lang/rust/issues/148483), implemented by `@Walnut356` in GSoC 2026) and stabilized under **MCP 1012** ([`rust-lang/compiler-team#1012`](https://github.com/rust-lang/compiler-team/issues/1012), tracked in [`rust-lang/rust#159635`](https://github.com/rust-lang/rust/issues/159635), `@jieyouxu`).
- **Key new mechanism (`rdg_testing.md`, **Sourced**):** Replaces brittle raw-string `$DEBUGGER-command`/`$DEBUGGER-check` with a structured JSON directive **`$DEBUGGER-repr:<var>`** backed by `src/etc/debugger_tester/common.py` (`TargetData` schema, `--bless` support, target groups `non_windows`, `windows_gnu`, `windows_msvc`). As of Nov/Dec 2026, `pretty-std` was converted to `gdb-repr` (`rust-lang/rust#165939`) and deduplication landed (`#167370`).
- **How Ferros can use it:** Ferros can compile `tests/debuginfo/*.rs` fixtures externally and compare Ferros's `--json` variable/value trees against `TargetData` JSON expectations (or run them alongside `rust-lldb` as a differential oracle—without needing `rust-lang/rust` CI to adopt Ferros).

**What this implies for Ferros:** Ferros cannot avoid maintaining its own std pretty-printers (`crates/ferros-core/src/values/pretty/`) today, because no std layout manifest exists and `lldb_providers.py` is LLDB-Python-specific. However, `tests/debuginfo`'s new `TargetData` JSON schema and `rust-lang/rust`'s `lldb_providers.py` diffs are a direct early-warning feed whenever std layouts change on beta/nightly.

---

## 6. Upstream Changes That Would Help Every Rust Debugger

### 6A. Active People, Teams, and 2026–2027 Activity
- **No standalone active "debugging working group" in `rust-lang/team`** (historical `wg-debugging` is inactive; debugging work is coordinated inside **T-compiler** and Zulip `#t-compiler/debuginfo`).
- **Key active people in 2026:**
  - **Anthony Bolden (`@Walnut356`):** Joined T-compiler in late 2026 after GSoC 2026 on `tests/debuginfo`; actively maintaining LLDB/GDB visualizers and `debugger_tester` (`#167370`, `#167222`, `#166894`, `#166015`, `#165939`, `#165718`, `#165267`).
  - **Jakub Beránek (`@Kobzol`):** Authored MCP 936 (`compiler-team#936`), mentored GSoC.
  - **Jieyou Xu (`@jieyouxu`):** Authored MCP 1012 (`compiler-team#1012`), `compiletest`/debuginfo CI stabilization.
  - **Sam Kellam:** Led and published the 2026 Rust Debugging Survey on behalf of T-compiler.
  - **Adrian Prantl (`@adrian-prantl`, Apple) & Caroline Tice (`@cmtice`, Google) in `llvm/llvm-project`:** Driving upstream LLDB Rust support!
    - [`llvm/llvm-project#232927`](https://github.com/llvm/llvm-project/pull/232927) (`@adrian-prantl`, **merged 2026-11-04**): `[lldb] Move demangling into a minimal Rust language plugin` — creates a dedicated Rust language plugin in upstream LLDB recognizing Rust source files and v0 mangling.
    - [`llvm/llvm-project#239745`](https://github.com/llvm/llvm-project/pull/239745) (`@cmtice`, **merged 2026-11-24**): `[LLDB] Add data formatter for Rust vectors.` — establishes the C++ Rust data formatter framework in LLDB starting with `Vec`.
- **2027 Project Goals:** As of 2026-12-22, `rust-lang/goals/src/` only has `2024h2`, `2025h1`, `2025h2`, and `2026` (**Observed**); no `2027/` goal directory or 2027 debugging goal PR has been opened yet. The 2026 `rustc-public` goal spans `2026-2027`.

### 6B. High-Impact Upstream Improvements (Helping Every Debugger)

| Upstream Improvement | Existing Issue / PR / RFC | Active Owners / Teams | Likely Process | Credible Small First Contribution |
|---|---|---|---|---|
| **Emit `DW_TAG_template_value_parameter` for const generics** | [`rust-lang/rust#85286`](https://github.com/rust-lang/rust/issues/85286) (open) | T-compiler (`rustc_codegen_llvm/src/debuginfo`) | Direct PR to `rust-lang/rust` (+ `tests/codegen-llvm` & `tests/debuginfo` test) | Emit integer/bool const-generic params via LLVM `DIBuilder::createTemplateValueParameter` for simple scalar consts. |
| **Emit `DW_TAG_typedef` for source type aliases & fix enum/async generic param DIE nesting** | [`rust-lang/rust#107351`](https://github.com/rust-lang/rust/issues/107351) (open); `rdg_rust_codegen.md` | T-compiler (`@Walnut356`, debuginfo reviewers) | PR for `#107351`; MCP for source type aliases (check DWARF size/perf impact) | Fix `#107351` DIE parent scope for enum/coroutine generic params with a `codegen-llvm` test. |
| **Emit `const` bindings in DWARF (`DW_TAG_constant` / `DW_AT_const_value`)** | [`rust-lang/rust#95903`](https://github.com/rust-lang/rust/issues/95903) (open) | T-compiler | MCP + PR (bounded to scalar/in-scope consts to control binary size) | Emit `DW_AT_const_value` for primitive `const` items in lexical scope behind an opt-in or `-C debuginfo=full`. |
| **Mark vtable symbols artificial & fix cleanup-block line numbers** | [`rust-lang/rust#125126`](https://github.com/rust-lang/rust/issues/125126), [`#167159`](https://github.com/rust-lang/rust/issues/167159) (both open) | T-compiler | Direct PR to `rust-lang/rust` | Add `DW_AT_artificial` on vtable DIEs (`#125126`) or fix cleanup drop-glue span attribution (`#167159`). |
| **Traits / trait impls in DWARF** | [`rust-lang/rust#33014`](https://github.com/rust-lang/rust/issues/33014) (open) | T-compiler + LLVM + DWARF committee | Multi-repo: DWARF proposal -> LLVM `DIBuilder` -> `rustc` MCP/PR | Not a small first PR; start with a minimal DWARF/LLVM RFC prototype or wait for `rustc_public`. |
| **Debuginfo test suite (`$DEBUGGER-repr`) coverage** | [`rust-lang/rust#148483`](https://github.com/rust-lang/rust/issues/148483) (MCP 936) | `@Walnut356`, `@Kobzol`, `@jieyouxu` | Direct PR converting existing `tests/debuginfo/*.rs` to `repr` | Convert 2–3 high-value std tests (enums, `HashMap`, slices) to `$DEBUGGER-repr` and `--bless` on macOS arm64. |
| **macOS arm64 v0 mangling binary size / exec regression** | [`rust-lang/rust#159426`](https://github.com/rust-lang/rust/issues/159426) (open) | T-compiler | Bug investigation + PR | Reproduce on macOS arm64 and narrow whether `ld64` or Mach-O symbol table/v0 length is the trigger. |

**What this implies for Ferros:** Small, high-signal upstream PRs in `rustc_codegen_llvm/src/debuginfo` (`#85286`, `#107351`, `#125126`, `#167159`) improve DWARF for Ferros, LLDB, GDB, and BugStalker simultaneously—and build credibility with T-compiler without waiting on multi-year RFCs.

---

## 7. Distribution: `cargo ferros` vs. Becoming a `rustup` Component

### 7A. `cargo ferros` as a Custom Subcommand
- **Mechanism ([Cargo Book: Custom Subcommands](https://doc.rust-lang.org/cargo/reference/external-tools.html), **Sourced**):** Cargo translates `cargo <cmd> <args...>` to invoking `cargo-<cmd>` anywhere on `$PATH`, passing `argv[0] = "cargo-<cmd>"`, `argv[1] = "<cmd>"`, followed by `<args...>`. `cargo help <cmd>` invokes `cargo-<cmd> --help`.
- **Works on stable Rust?** **Yes**, zero toolchain coupling.
- **Distribution channels:** Homebrew (already shipping `/opt/homebrew/bin/ferros`), `crates.io` (`cargo install`), `cargo-binstall` (prebuilt signed macOS binaries—important because macOS `task_for_pid` requires code signing with `com.apple.security.cs.debugger`!). Note: `cargo install` compiles unsigned binaries locally, so a `cargo-ferros` installed from source on macOS would need self-signing or a documented `codesign` step unless distributed as a signed binary via Homebrew/`cargo-binstall`.

### 7B. What Becoming a `rustup` Component Actually Requires
Based on `rust-lang/rfcs` precedents ([RFC 2912 `rust-analyzer`](https://github.com/rust-lang/rfcs/blob/master/text/2912-rust-analyzer.md), [RFC 2476 `clippy-uno`](https://github.com/rust-lang/rfcs/blob/master/text/2476-clippy-uno.md), `miri`, `llvm-tools-preview` [`rust-lang/rust#85658`](https://github.com/rust-lang/rust/issues/85658), `rustc-codegen-cranelift-preview`) and `rust-lang/rust/src/tools/` (**Sourced** / **Observed**):
1. **Official Rust Project adoption & governance:** Must be adopted by a `rust-lang` team (e.g. T-devtools or T-compiler) via an **RFC** (FCP across relevant teams), typically transferring the repo into `rust-lang/` or syncing it as a git subtree into `rust-lang/rust/src/tools/` (or `compiler/`).
2. **Licensing:** Must be dual-licensed **`Apache-2.0 OR MIT`** (standard across all `rust-lang` repositories, verified in `rustc_codegen_cranelift/Readme.md` and `rust-lang/rust`).
3. **Bootstrap & CI integration:** Must build cleanly inside `rust-lang/rust`'s `x.py dist` pipeline, pass `tidy` / license checks (`collect-license-metadata`), and build across Tier 1 / Tier 2 host platforms (Linux, Windows, macOS)—a macOS-arm64-only debugger would not qualify as a general official component, and even platform-scoped previews (`rustc-codegen-cranelift-preview`) are maintained by core compiler team members inside `rust-lang`.
4. **Release train & signing constraint:** On macOS, `rustup` distributes official binaries signed by the Rust Foundation's Apple Developer ID, but `com.apple.security.cs.debugger` entitlement signing has historically been a known blocker even for `rust-lldb`/GDB (noted in `rustc-dev-guide/debugging-support-in-rustc.md`).

**What this implies for Ferros:** Ship `cargo-ferros` as a custom Cargo subcommand via Homebrew and signed release archives (`cargo-binstall`). Do not plan around becoming a `rustup` component in v0.1–v1.0.

---

## 8. Verification of Claim: "RustRover Lowers Rust Expressions to MIR"

**URL:** `https://blog.jetbrains.com/rust/2026/11/10/debugging-rust/`  
**Result:** **Opened directly with HTTP 200** (141,539 bytes, accessed 2026-12-22; Wayback Machine returned 503/timeout, not needed). (**Sourced**)

- **Title:** *Debugging Rust in 2026*  
- **Author:** Orhun Parmaksız (RustRover Developer Advocate)  
- **Date:** 2026-11-10

### Verbatim Quotes Verified from the Post
1. **In section "3. RustRover's debugger":**
   > *"Good question! There is actually some interesting Rust-specific machinery behind the debugger. In my Rust in Production episode with Matthias Endler , I explained how RustRover turns the source into its own PSI, then a typed high-level representation and finally MIR. When we evaluate a Rust expression or call a function during a debug session, RustRover lowers it to MIR and sends it to the debugger to execute against the paused process."*
2. **In the FAQ ("Can RustRover evaluate Rust expressions while debugging?"):**
   > *"Yes. It lowers the expression to MIR and sends it to the debugger to run against the paused process. The debugger understands the Rust you ask it to evaluate."*
3. **Context on underlying debugger:**
   > *"RustRover provides a graphical interface for GDB and LLDB, which means we can use the same workflow as before but with a more user-friendly interface."*

**Verification assessment:** The claim is **confirmed verbatim** from JetBrains's own blog post (**Sourced**). Note what the post does **not** specify: it does not publish the wire/bytecode/evaluation protocol between RustRover's MIR lowering (built on JetBrains's own Kotlin PSI/type-inference/MIR implementation, *not* `rustc`) and GDB/LLDB, nor which subset of Rust expressions or function calls are supported vs. rejected.

**What this implies for Ferros:** RustRover proves that an IDE-side frontend (separate from `rustc`) can lower a Rust expression into an IR/plan executed against a paused process, **without** linking `rustc_private`. For Ferros, a small DWARF-typed expression evaluator (operators, indexing, field/enum access, simple casts) solves most of the 33.8% pain point without building a full Rust compiler frontend.

---

## 9. BugStalker: Function Calls and `core::fmt::Debug`-Based Display

**Repository:** [`https://github.com/godzie44/BugStalker`](https://github.com/godzie44/BugStalker) (MIT license, 1,436 stars, Linux x86-64 only).  
**Latest release & activity:** **`v0.4.10`** published **2026-11-27** (prior releases: `v0.4.9` 2026-10-10, `v0.4.8` 2026-08-22; actively maintained). (**Observed** via `gh api`)

### 9A. How Inferior Function Calls Work (`src/debugger/call/mod.rs`, **Observed**)
1. **Function lookup (`search_fn_to_call`):** Searches DWARF across loaded modules (`tpl_in_pub_names` + `dwarf.search_functions(linkage_name_tpl)`), optionally filtering by DWARF `DW_AT_name` (`name`) and requiring a non-zero prologue address. Fails with `CallError::FunctionNotFoundOrTooMany` if 0 or >1 module matches.
2. **Argument marshaling (`CallArgs`, `liter_to_arg_bin_repr`):**
   - **Hard limit:** At most **6** 8-byte arguments (`CallError::TooManyArguments`), mapped to System V AMD64 general-purpose registers `rdi, rsi, rdx, rcx, r8, r9` (`RegType::Floating` is `#[allow(unused)]`—no FP/SIMD/stack/aggregate-by-value args).
   - **Supported literals for user `call`:** integers (1/2/4/8-byte signed/unsigned/char) and `bool` only. Strings, enums, arrays, and assoc arrays return `CallError::UnsupportedLiteral`.
3. **Execution mechanics (`CallContext`, `CallHelper`, `call_fn_raw`):**
   - Operates on `pid = dbg.ecx().pid_on_focus()` (the focused thread only).
   - Disables all active software breakpoints (`with_disabled_brkpts`) for the duration of the call, then re-enables them.
   - Saves current `RegisterMap` and the 8 bytes of text at current `pc`.
   - **Injects `mmap` syscall** (overwrites instruction at `pc` with `0x0F 0x05` `syscall`, sets `rax=9`, single-steps via `ptrace::step`, restores text) to allocate a scratch RWX page in the debuggee.
   - Jumps to `alloc_ptr`, writes `0xFF 0xD0 0xCC` (`CALL %rax; INT3`) at `alloc_ptr`, loads `rax = fn_addr` and argument registers, calls `ptrace::cont(ccx.pid, None)`, and waits for `WaitStatus::Stopped(pid, Signal::SIGTRAP)`.
   - Restores original registers, injects `munmap` (`rax=11`) to free the scratch page, and restores original text at `pc`.
   - **Threads:** `ptrace::cont` is issued only on `ccx.pid` (the focused thread); other threads remain stopped in Linux ptrace group-stop. If the called function tries to acquire a lock held by another stopped thread, it will deadlock.

### 9B. How `core::fmt::Debug` Display Works (`src/debugger/call/fmt.rs`, **Observed**)
1. **Supported types (`DebugFormattable`):** `Struct`, `Specialized`, `CEnum`, `RustEnum`, `Array`. Scalars, pointers, subroutines, and C-modified variables return `false`. Requires the variable to have an in-memory address (`in_memory_location()`—register-only/optimized-out values fail with `AddrNotFound`).
2. **Finding `<T as core::fmt::Debug>::fmt` (`create_fmt_calling_plan`):**
   - **Fast path:** Searches DWARF for `<{type_name} as core::fmt::Debug>::fmt` (with a special hack renaming `"String"` to `"alloc::string::String"`).
   - **Slow path (generics):** Rewrites generic parameter lists using DWARF `type_params` (with a `version_switch!` at Rust 1.97 stripping `, alloc::alloc::Global` under v0 mangling!) and searches with both linkage name and `DW_AT_name = fmt<{concrete_types}>`. Special-cases `[T; N]` via `core::array::<impl core::fmt::Debug for [T; N]>::fmt` and enums by picking the variant with the longest `type_params`.
   - **Fallback (`&T`):** Searches `<&T as core::fmt::Debug>::fmt` (currently used for `&str`), adding an extra indirection pointer in scratch memory.
   - **Hard requirement:** The monomorphized `Debug::fmt` function **must already be linked into the binary** (not dead-code-eliminated).
3. **Synthesizing `String` + `Write` vtable + `core::fmt::Formatter` in target memory (`call_debug_fmt`):**
   - Resolves 4 functions in the target binary to hand-build a 6-word `WriteStringVTable` (`[drop_in_place, size, align, write_str, write_char, write_fmt]`), using `version_switch!` across Rust versions:
     - `1.81..1.97`: `core::ptr::drop_in_place<alloc::string::String>` vs `1.97..`: `core::ptr::drop_glue::<alloc::string::String>`
     - `1.81..1.87` / `1.87..1.99` / `1.99..`: three different internal `write_fmt<...StdoutLock>>` names!
   - Transmutes an empty `Vec<u8>::new()` (24 bytes) as the `String` header, writes it + the synthesized vtable + a hand-constructed `core::fmt::Formatter` struct (with **3 separate Rust-version layouts** via `version_switch!`: `1.81..1.85`, `1.85..1.87`, `1.87..`) into the `mmap`'d scratch page.
   - Calls `fmt_fn_addr(self_ptr, [slice_len,] formatter_ptr)` via `call_fn_raw`.
   - Reads the 24-byte `String` header back (`cap, ptr, len`—hardcoded field order!), reads `len` bytes from `ptr` as UTF-8, calls `write_string_vtable.drop_in_place(string_header_ptr)` to free the heap buffer, and `munmap`s the scratch page.
4. **Async support (`src/debugger/async/`):** Separate from `call`: reads Tokio runtime memory directly (`tokio/task.rs`, `tokio/worker.rs`, `tokio/park.rs`) to produce async task backtraces and async stepping, without invoking inferior calls.

### 9C. Restrictions & Fragility Summary
- **Platform:** Linux x86-64 only (`syscall` opcode + SysV AMD64 ABI + `ptrace`).
- **Rust version coupling:** Minimum Rust 1.81; has already required **six** `version_switch!` branches across 1.81, 1.85, 1.87, 1.95, 1.97, and 1.99 for private `std::fmt::Formatter` layouts, `Vec`/`String` 24-byte field order, and internal symbol names.
- **Safety / side-effect hazards:** Executes arbitrary user `Debug::fmt` code in the target process (can panic, deadlock on locks held by stopped threads, mutate interior-mutable state, or crash the debuggee—and `expect(...)` panics in cleanup if state restoration fails).

**What this implies for Ferros:** BugStalker's `call/fmt.rs` is concrete proof that inferior-call `Debug::fmt` is high-maintenance (breaks every few Rust releases on private `Formatter` and symbol-name changes), unsafe in multithreaded/locked programs, and unavailable when `Debug::fmt` isn't linked. Ferros's passive DWARF-based pretty-printing is strictly safer and more reliable as the primary path; if inferior calls are ever added later, they should be opt-in and never replace passive value rendering.

---

## Source Table

| # | URL | Access Date | Opened OK? |
|---|---|---|---|
| 1 | https://blog.rust-lang.org/2026/09/07/rust-debugging-survey-2026-results/ | 2026-12-22 | Yes (HTTP 200) |
| 2 | https://raw.githubusercontent.com/rust-lang/surveys/main/surveys/2026/debugging/report/debugging-survey-2026-report.pdf | 2026-12-22 | Yes (HTTP 200, 31 pp.) |
| 3 | https://rustc-dev-guide.rust-lang.org/debugging-support-in-rustc.html | 2026-12-22 | Yes (HTTP 200) |
| 4 | https://raw.githubusercontent.com/rust-lang/rustc-dev-guide/main/src/debuginfo/rust-codegen.md | 2026-12-22 | Yes (HTTP 200) |
| 5 | https://raw.githubusercontent.com/rust-lang/rustc-dev-guide/main/src/debuginfo/debugger-visualizers.md | 2026-12-22 | Yes (HTTP 200) |
| 6 | https://raw.githubusercontent.com/rust-lang/rustc-dev-guide/main/src/debuginfo/testing.md | 2026-12-22 | Yes (HTTP 200) |
| 7 | https://goals.rust-lang.org/2026/rustc-public.html | 2026-12-22 | Yes (HTTP 200) |
| 8 | https://github.com/rust-lang/goals/issues/266 | 2026-12-22 | Yes (`gh api`) |
| 9 | https://goals.rust-lang.org/2026/goals.html | 2026-12-22 | Yes (HTTP 200) |
| 10 | https://goals.rust-lang.org/2026/build-std.html | 2026-12-22 | Yes (HTTP 200) |
| 11 | https://github.com/rust-lang/goals/issues/274 | 2026-12-22 | Yes (`gh api`) |
| 12 | https://goals.rust-lang.org/2026/cargo-plumbing.html | 2026-12-22 | Yes (HTTP 200) |
| 13 | https://github.com/rust-lang/goals/issues/264 | 2026-12-22 | Yes (`gh api`) |
| 14 | https://goals.rust-lang.org/2026/polonius.html | 2026-12-22 | Yes (HTTP 200) |
| 15 | https://goals.rust-lang.org/2026/improve-cg_clif-performance.html | 2026-12-22 | Yes (HTTP 200) |
| 16 | https://rust-lang.github.io/rfcs/3191-debugger-visualizer.html | 2026-12-22 | Yes (HTTP 200) |
| 17 | https://blog.rust-lang.org/inside-rust/2026/11/02/maintainer-spotlight-anthony-bolden-walnut356/ | 2026-12-22 | Yes (HTTP 200) |
| 18 | https://raw.githubusercontent.com/rust-lang/rust/main/RELEASES.md | 2026-12-22 | Yes (HTTP 200) |
| 19 | https://github.com/rust-lang/rust/blob/main/compiler/rustc_codegen_llvm/src/debuginfo/gdb.rs | 2026-12-22 | Yes (`gh api`) |
| 20 | https://github.com/rust-lang/rust/blob/main/compiler/rustc_target/src/spec/base/apple/mod.rs | 2026-12-22 | Yes (`gh api`) |
| 21 | https://github.com/rust-lang/rust/blob/main/src/doc/unstable-book/src/compiler-environment-variables/RUSTC_BOOTSTRAP.md | 2026-12-22 | Yes (`gh api`) |
| 22 | https://github.com/rust-lang/rust/pull/151994 | 2026-12-22 | Yes (via `RELEASES.md`) |
| 23 | https://github.com/rust-lang/rust/pull/163910 | 2026-12-22 | Yes (`gh api`) |
| 24 | https://github.com/rust-lang/rust/issues/33014 | 2026-12-22 | Yes (`gh api`) |
| 25 | https://github.com/rust-lang/rust/issues/60705 | 2026-12-22 | Yes (`gh api`) |
| 26 | https://github.com/rust-lang/rust/issues/76578 | 2026-12-22 | Yes (`gh api`) |
| 27 | https://github.com/rust-lang/rust/issues/85286 | 2026-12-22 | Yes (`gh search`) |
| 28 | https://github.com/rust-lang/rust/issues/95903 | 2026-12-22 | Yes (`gh search`) |
| 29 | https://github.com/rust-lang/rust/issues/95939 | 2026-12-22 | Yes (`gh api`) |
| 30 | https://github.com/rust-lang/rust/issues/100758 | 2026-12-22 | Yes (`gh api`) |
| 31 | https://github.com/rust-lang/rust/issues/107351 | 2026-12-22 | Yes (`gh search`) |
| 32 | https://github.com/rust-lang/rust/issues/148483 | 2026-12-22 | Yes (`gh search`) |
| 33 | https://github.com/rust-lang/rust/issues/159426 | 2026-12-22 | Yes (`gh search`) |
| 34 | https://github.com/rust-lang/rust/issues/159635 | 2026-12-22 | Yes (`gh search`) |
| 35 | https://github.com/rust-lang/cargo/issues/5579 | 2026-12-22 | Yes (`gh api`) |
| 36 | https://github.com/rust-lang/cargo/issues/8002 | 2026-12-22 | Yes (`gh api`) |
| 37 | https://github.com/rust-lang/cargo/pull/9298 | 2026-12-22 | Yes (`gh api`) |
| 38 | https://github.com/rust-lang/cargo/issues/17586 | 2026-12-22 | Yes (`gh api`) |
| 39 | https://github.com/rust-lang/cargo/blob/master/src/compiler/custom_build.rs | 2026-12-22 | Yes (`gh search code`) |
| 40 | https://doc.rust-lang.org/cargo/reference/external-tools.html | 2026-12-22 | Yes (HTTP 200) |
| 41 | https://github.com/rust-lang/rustc_public | 2026-12-22 | Yes (`gh api`) |
| 42 | https://crates.io/api/v1/crates/rustc_public | 2026-12-22 | HTTP 404 (confirmed unpublished) |
| 43 | https://crates.io/api/v1/crates/cargo-semver-checks | 2026-12-22 | Yes (HTTP 200) |
| 44 | https://crates.io/api/v1/crates/rustdoc-types | 2026-12-22 | Yes (HTTP 200) |
| 45 | https://crates.io/api/v1/crates/kani-verifier | 2026-12-22 | Yes (HTTP 200) |
| 46 | https://crates.io/api/v1/crates/flowistry | 2026-12-22 | Yes (HTTP 200) |
| 47 | https://github.com/model-checking/kani/blob/main/rust-toolchain.toml | 2026-12-22 | Yes (`gh api`) |
| 48 | https://github.com/willcrichton/flowistry/blob/master/rust-toolchain.toml | 2026-12-22 | Yes (`gh api`) |
| 49 | https://github.com/obi1kenobi/cargo-semver-checks/blob/main/src/data_generation/generate.rs | 2026-12-22 | Yes (`gh search code`) |
| 50 | https://github.com/rust-lang/rustc_codegen_cranelift/blob/master/Readme.md | 2026-12-22 | Yes (`gh api`) |
| 51 | https://github.com/rust-lang/rustc_codegen_cranelift/issues/166 | 2026-12-22 | Yes (`gh api`) |
| 52 | https://github.com/rust-lang/rustc_codegen_cranelift/blob/master/src/debuginfo/mod.rs | 2026-12-22 | Yes (`gh api`) |
| 53 | https://github.com/rust-lang/compiler-team/issues/936 | 2026-12-22 | Yes (`gh api`) |
| 54 | https://github.com/rust-lang/compiler-team/issues/1012 | 2026-12-22 | Yes (`gh api`) |
| 55 | https://github.com/llvm/llvm-project/pull/232927 | 2026-12-22 | Yes (`gh api`) |
| 56 | https://github.com/llvm/llvm-project/pull/239745 | 2026-12-22 | Yes (`gh api`) |
| 57 | https://github.com/rust-lang/rfcs/blob/master/text/2912-rust-analyzer.md | 2026-12-22 | Yes (`gh api`) |
| 58 | https://blog.jetbrains.com/rust/2026/11/10/debugging-rust/ | 2026-12-22 | Yes (HTTP 200 direct) |
| 59 | https://archive.org/wayback/available?url=https://blog.jetbrains.com/rust/2026/11/10/debugging-rust/ | 2026-12-22 | No (HTTP 503; direct URL succeeded) |
| 60 | https://github.com/godzie44/BugStalker | 2026-12-22 | Yes (`gh api`) |
| 61 | https://github.com/godzie44/BugStalker/blob/master/src/debugger/call/mod.rs | 2026-12-22 | Yes (`gh api`) |
| 62 | https://github.com/godzie44/BugStalker/blob/master/src/debugger/call/fmt.rs | 2026-12-22 | Yes (`gh api`) |
| 63 | https://github.com/godzie44/BugStalker/blob/master/website/docs/capabilities/call.mdx | 2026-12-22 | Yes (`gh api`) |
| 64 | https://github.com/godzie44/BugStalker/blob/master/src/debugger/async/mod.rs | 2026-12-22 | Yes (`gh api`) |
