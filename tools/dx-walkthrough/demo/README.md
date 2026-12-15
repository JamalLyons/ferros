# dx-demo

The program the DX walkthrough debugs ([`../CHECKLIST.md`](../CHECKLIST.md)). It is a standalone Cargo project with its own `[workspace]` and no dependencies (no ferros crates), so it builds offline and debugs like a user's project. The ferros workspace does not pick it up: the root `Cargo.toml` lists its members explicitly and `tools/` is not under any of them.

```sh
cargo build --manifest-path tools/dx-walkthrough/demo/Cargo.toml
tools/dx-walkthrough/demo/target/debug/dx-demo          # or: cargo run --manifest-path tools/dx-walkthrough/demo/Cargo.toml
```

The dev profile is unoptimized with `debug = 2` and `split-debuginfo = "packed"`: the binary and both libraries each get a `.dSYM` next to them.

## What it builds

| File | Built as | How it is loaded |
|---|---|---|
| `src/main.rs` | `target/debug/dx-demo` | the executable |
| `libs/shared.rs` | `libdx_shared.dylib` (cdylib, by `build.rs`) | linked at build time: `otool -L target/debug/dx-demo` shows `@rpath/libdx_shared.dylib`; the binary's rpath points at the build directory, so it loads from `cargo run` and from `target/debug` directly. In `images` from the first stop. |
| `libs/plugin.rs` | `libdx_plugin.dylib` (cdylib, by `build.rs`) | not linked: `main` calls `dlopen` partway through. Looked up in order at `$DX_PLUGIN`, next to the executable, then the absolute build path `build.rs` baked in. The path it used is printed as `[dx-demo] dlopen <path>`. |

Both libraries live in `out/libs/` under the build script output directory (`find target/debug/build -name "libdx_*.dylib" -not -path "*.dSYM/*"`; the directory layout differs between Cargo versions).

## Flags and exit codes

| Invocation | What runs | Exit |
|---|---|---|
| `dx-demo` | every path below, in order, then `[dx-demo] done ...` | `0` |
| `dx-demo --panic` | every path, then `panic!` in `explode` (uncaught) | `101` (Rust's panic exit) |
| `dx-demo --caught-panic` | every path, then a panic inside `catch_unwind`, then `done` | `0` |
| `dx-demo --loop <SECS>` | prints `[dx-demo] pid=<pid>`, then one stdout and one stderr line per second for SECS seconds; skips the other paths | `0` (or the signal's status if killed) |
| `dx-demo --ansi` | prints colored and styled lines, escapes the TUI's Output pane must strip (RGB, 256-color, background, blink, clear screen, window title, link, bell), a `10%\r50%\r100%` progress line and one yellow stderr line; skips the other paths | `0` |
| `dx-demo --echo` | prints `[dx-demo] echo stdin tty=<true\|false>`, then echoes each stdin line as `[dx-demo] echo <n>: <line>` until end of file, then `echo done lines=<n>`; skips the other paths | `0` |
| anything else | usage on stderr | `2` |
| plugin not found or `dlopen`/`dlsym` fails | message on stderr | `3` |

Default-mode output (paths, in order):

```text
[dx-demo] start mode=Default
[dx-demo] path: values (3.5 true 2)
[dx-demo] path: step ferros (12 slots)
[dx-demo] path: inline 37
[dx-demo] path: hits running=90
[dx-demo] path: closure counter=12
[dx-demo] path: scope total=136
[dx-demo] path: shared checksum=2347
[dx-demo] dlopen /…/target/debug/build/dx-demo/<hash>/out/libs/libdx_plugin.dylib
[dx-demo] path: plugin transformed=43
[dx-demo] done stock=3 numbers=16
```

## Markers

Find a line with `rg -n 'BP-<NAME>' tools/dx-walkthrough/demo`; never hard-code line numbers.

| Marker | File | What is there |
|---|---|---|
| `BP-MAIN` | `src/main.rs` | first statement of `main` (`dx_demo::main`) |
| `BP-VALUES` | `src/main.rs` | `inventory: Inventory` (String, u32, f64, bool), `numbers: Vec<u64>` (1..=16), `stock: HashMap<&str, u32>` (`bolts` 40, `nuts` 7, `gears` 3), `maybe: Option<Vec<&str>>` are live |
| `BP-STEP-CALL` | `src/main.rs` | call to `describe`: `step` enters it, `next` steps over |
| `BP-STEP-IN` | `src/main.rs` | first line inside `describe` |
| `BP-INLINE-CALL` | `src/main.rs` | call site of the `#[inline(always)]` helper `scale` |
| `BP-INLINE` | `src/main.rs` | inside `scale` (no out-of-line copy: a stop here is an inlined frame inside `main`) |
| `BP-HITS` | `src/main.rs` | `accumulate`, hit 10 times with `step` 0..=9; a stop here is before the add, so `*running` reads 0, 0, 2, 6, 12, … 72 |
| `BP-LOG` | `src/main.rs` | the next line of `accumulate`, for a logpoint (`snapshot` not yet assigned there); `*running` reads 0, 2, 6, 12, … 90 |
| `BP-CLOSURE-CALL` | `src/main.rs` | `numbers.iter().map(\|v\| {`: builds the iterator; the closure body is two lines down, `}).collect();` (this line + 2) calls it, and `step` there enters the closure |
| `BP-CLOSURE-BODY` | `src/main.rs` | the body of that closure (`v` = `&1` on the first call) |
| `BP-COUNTER-INIT` | `src/main.rs` | `let mut counter = 0_u64;` |
| `BP-COUNTER` | `src/main.rs` | `counter += value`, three times (`counter` 0, 2, 6, 12): the write a watchpoint on `counter` stops after |
| `BP-SCOPE-CALL` | `src/main.rs` | call to `parallel_sum`, which joins four `std::thread::scope` workers |
| `BP-SCOPE-ENTER` | `src/main.rs` | first line of `parallel_sum` (`finish` from here returns over the joins) |
| `BP-WORKER` | `src/main.rs` | inside each scoped worker thread (four hits, four threads); the workers are named `dx-worker-0`..`dx-worker-3` |
| `BP-AFTER-SCOPE` | `src/main.rs` | the line after `parallel_sum` returns (`total` = 136) |
| `BP-SHARED-CALL` | `src/main.rs` | call into the linked library |
| `BP-SHARED` | `libs/shared.rs` | loop body of `dx_shared_checksum` in `libdx_shared.dylib` |
| `BP-PLUGIN-LOAD` | `src/main.rs` | just before `dlopen`: plugin breakpoints are still pending |
| `BP-PLUGIN-CALL` | `src/main.rs` | call through the `dlsym` pointer: plugin breakpoints have resolved |
| `BP-PLUGIN` | `libs/plugin.rs` | inside `dx_plugin_transform` in the dlopen'ed `libdx_plugin.dylib` (`value` = 14) |
| `BP-PANIC` | `src/main.rs` | the `panic!` in `explode` (`--panic`, `--caught-panic`) |
| `BP-ANSI` | `src/main.rs` | the last line `--ansi` prints (`[dx-demo] ansi done`) |
| `BP-ECHO` | `src/main.rs` | `--echo`: after each line read (`lines`, `line`) |
| `BP-TICK` | `src/main.rs` | loop body of `--loop` mode (`tick`, `history`) |
| `BP-END` | `src/main.rs` | last line of `main` |
