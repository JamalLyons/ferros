# Track B spikes (throwaway; never to be merged)

Built on Ferros commit 7128e489, macOS 27.2.1, Apple M4. The debuggees were compiled by Homebrew rustc 1.100.1.

| Path | What it is |
|---|---|
| `ferros-spike.patch` | Everything changed in the Ferros worktree. `crates/ferros-macos/examples/spike_call.rs` is the driver (injected calls, `Debug`, object loader); `crates/ferros-core/src/session/expr.rs` plus two helpers in `values/path/eval.rs` is the native evaluator. |
| `debuggee/`, `async/`, `rel/` | Programs under test (`rel` is `debuggee` in release with `debug = 2`). `rustc-cmd.txt` in each is the rustc line Cargo used. |
| `logs/` | Output of the last run of every scenario. |

## Run

1. `git apply ferros-spike.patch` in a Ferros worktree at 7128e489; from its root run `<this dir>/build.sh` (builds and signs `bin/spike_call`).
2. Rebuild debuggees if needed: `cargo build` in `debuggee/` and `async/`, `cargo build --release` in `rel/`. If the output paths change, refresh `rustc-cmd.txt` from `cargo build -v`.
3. S1, calls: `./run.sh debuggee/target/debug/calltarget basic debug2 panic-raw panic-abandon panic-catch deadlock deadlock-noabort threads threads-abort threads-restart malloc prologue breakpoint jit` (4 at a time, 40 s guard each). `HARDABORT=1` uses `thread_abort` instead of `thread_abort_safely`.
   `debug` is an older scenario that picks functions by loose substring; its first entry calls the wrong function (kept as evidence). Use `debug2`.
4. S2, naive dylib: compile `s2/naive/wrapper.rs` as a `cdylib` with `--extern applib=<rlib from rustc-cmd.txt>`, then `DYLIB=<it> ./run.sh <debuggee> dlopen`. Hardened runtime: sign a copy of the debuggee with `codesign -f -s - -o runtime --entitlements s2/ent.plist` and run `jit` and `dlopen` on it.
5. S2, compile in the user's crate and load the object: `s2/eval.sh p,v 'p.x + v.len() as i32'` or `s2/batch.sh < s2/batch.txt`. Generic function: `SHIM=4workfE D=$PWD/async BIN=$PWD/async/target/debug/asynct MODFN=4work s2/eval.sh items 'items.clone()'` (`SHIM=4workReE` shows the wrong-instantiation answer).
6. Native evaluator: `EXPRS=$PWD/exprs.txt ./run.sh <debuggee> native`. Against rustc: `oracle/run.sh 900 <seed>`.
7. `layouts/run.sh <toolchain>`: `Formatter` and `Arguments` layouts from DWARF. `latency/run.py <worktree> [link]`: rustc time on ferros-core. `syn/`: size of `syn`.
