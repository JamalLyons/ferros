# TUI walkthrough, third release (epic #864 C6, issue 877)

- Date: 2026-12-14
- Ferros commit: `9208877c` (trunk, after #1018) plus this branch's fix (F3), branch `t3/complete-issue-877`
- macOS: 27.2.1, arm64. Rust: pinned toolchain 1.100.0. `ferros`: `target/debug/ferros` signed with `just sign-debugger`
- Demo: `tools/dx-walkthrough/demo`, rebuilt with this branch's additions: a closure passed to `Iterator::map` and a `counter` written in a loop for U24/U25 (`BP-CLOSURE-CALL`, `BP-CLOSURE-BODY`, `BP-COUNTER-INIT`, `BP-COUNTER`), and `--echo` for U22 (`BP-ECHO`). Markers on this commit: `BP-MAIN` `main.rs:222`, `BP-ECHO` `main.rs:215`, `BP-CLOSURE-CALL` `main.rs:270`, `BP-COUNTER` `main.rs:275`, `BP-TICK` `main.rs:180`.
- `ferros tui` ran under `XDG_CONFIG_HOME=/tmp/dxw877/xdg`; `~/.config/ferros` was not written.
- How it was driven:
  - **tmux 3.8a, detached, 120×34** (agent): every U check. Keys with `tmux send-keys`, screens with `tmux capture-pane`.
  - **Ghostty 1.4.0, 163×44** (owner approved driving the Mac): a fresh instance (`open -na Ghostty.app`), driven by `target/dx-drive` with `DX_PID` and `DX_WID`, running `bash --noprofile --norc`. HID keys, clicks and window shots for U21-U23 (gutter click, `F5`, `F9`, `F6`, `i`, typing with `Backspace`, the launcher's tab click, `F1`, a Recent row click). The owner's 9router runs as a tray process, with no terminal window. Ghostty was closed after the run.

## Summary

| Surface | pass | fail | confusing | n/a |
|---|---|---|---|---|
| Third-release workflows U21-U25 (tmux) | 3 (U21, U22, U24) | 2 (U23, fixed; U25) | 0 | 0 |
| U21-U23 again in Ghostty | 2 (U21, U23) | 1 (U22: F2 again, F5 fixed) | 0 | 0 |

- **#864 C1-C4** met as walked; C2 with a display defect (F2). **C5**: `step` enters the closure, but a line breakpoint on the closure's first line shows bad values (F1) and stepping on leaves the user in std (F4).
- **#864 C6**: walkthrough done; owner sign-off is #877, blocked by #1019-#1021.

## Findings

| # | What | Fix |
|---|---|---|
| F1 | A line breakpoint on a function's first line (`main.rs:270`, the closure's `\|v\| {` line, or `fn describe(…)`) resolves to the function's entry address, before the prologue. Stopped there, `v` prints `0x…460 -> 4371525997` instead of `-> 1`, and `inventory` in `describe` prints `slots: 3698510232`. In the TUI, `s` into the closure stopped on that site (reason `breakpoint 3`) with the bad `v` in Variables. | #1019 (hard) |
| F2 | With `--stdin tty`, typing `abx`, `Backspace`, `c` shows `abx c` in Output; the program reads `abc`. The ring drops the echoed `\b` and keeps the space of `\b \b`. | #1020 (easy) |
| F3 | `ferros tui`'s Recent stored the Program as typed (`tools/dx-walkthrough/demo/target/debug/dx-demo`) with an empty Cwd; started from `/tmp`, `Enter` on that row fails with `Program '/private/tmp/tools/…' does not exist`. | Fixed here: a relative Program or Cwd is stored joined to ferros's working directory. `tui::launcher::tests::a_relative_program_and_cwd_are_recorded_against_the_working_directory` fails without the fix. |
| F5 | With `--stdin tty`, after the program ends (`Ctrl-D`), Output stays in input mode: `q` goes to the closed terminal and the message line says `cannot write input: Invalid argument: the program's stdin is not a terminal ferros holds; launch it with its input captured`; the user must find `Esc` first. Found in Ghostty. | Fixed here: the Output pane leaves input mode on the program's exit. `tui::panes::output::tests::the_programs_exit_leaves_input_mode` fails without it. |
| F4 | `next` off the closure's last line stops in `core::iter::adapters::map::map_fold::…::{closure#0}` at `map.rs:88`, then `slice/iter/macros.rs:274`: the step filter keeps the user out of std on the way in, not on the way out. | #1021 (hard) |

Notes that are not findings:

- The `_dyld_start` listing names the next function as the raw C++ symbol (`; _ZN5dyld422restartWithDyldInCa…`); ferros demangles Rust names only.
- `:dis` in the REPL repeats the full function name on every row (`<<core::slice::iter::Iter<u64> as …>::fold::<…>+296>`), which runs to several hundred columns inside std generics. It is the documented gdb-style format (cli.md "disassemble").
- Ghostty: the launcher's Attach list marks `zsh`, `bash`, `ghostty` and `claude` (the user's own, hardened-runtime binaries) `[system protected]`, the reason macOS gives; `dx-drive`, `git` and `node` are attachable.
- Output shows the terminal's echo of `Ctrl-D` as `^D` before the next line (`^D[dx-demo] echo done`): the echo is `^D` and two backspaces, so it goes with F2 (#1020).
- Stderr and stdout are separate pipes, so their order in Output can differ from the program's (`! tick 0 (stderr)` above `start mode=Loop(30)`).
- `mode` (`dx_demo::Mode`, an enum with a `u64` payload) is 16 bytes, so `W` refuses it.
- The watchpoint stop lands in `<u64 as core::ops::arith::AddAssign>::add_assign` (`internal_macros.rs:66`), where the store is in a debug build; frame 1 is `main.rs:275`.
- Error prefixes differ in case: `unsupported: cannot watch 24 bytes …` and `Resource exhausted: all 4 hardware watchpoint slots are in use …` (`DebuggerError`'s messages).

## Third-release workflows (tmux 3.8a, 120×34)

`T` is `ferros launch --tui $BIN`.

| # | Result | Notes | Issue |
|---|---|---|---|
| U21 | pass | Entry stop: `[1 Source] _dyld_start (disassembly)`, `▶ 0x…bf0 +0 mov x0, sp`, footer `1/192`. `i`: `step`, `▶` on `+4`. `j j j b`: `breakpoint 1 at 0x1006a8c00`, `●›` in the gutter, Breakpoints `*0x1006a8c00`; `c` stopped there (`breakpoint 1`). In `main`, `D`: `dx_demo::main (disassembly)` from `+0`, `●▶` on `+20`, footer `main.rs:222 · 6/192`; `i` moved `▶` to `+24`; `D` back to the source. | |
| U22 | pass | `[dx-demo] echo stdin tty=true`; `INPUT (Esc leaves)`; `hello ferros` echoed, then `echo 1: hello ferros`. At `BP-ECHO` after `abc` (shown `abx c`, F2). `Ctrl-D` on an empty line: `echo done`, `□ EXITED code 0`. `--no-tui --stdin tty`: `error: --stdin tty needs --tui`, exit 1. `--stdin FILE` in the REPL: `echo stdin tty=false`, `echo 1: hi`. | #1020 |
| U23 | fail, fixed | `Tab` completed `tools/dx-walkthrough/`, then listed `Completions (3)` (`dx-demo`, `dx-demo.d`, `dx-demo.dSYM/`); `Enter` launched (`at entry`); `recent.json` held the entry. From `/tmp`, Recent's `Enter` failed (F3, fixed). Attach: filter `dx-demo` → `Filter (3/848)`, `Processes (1 attachable)`, dx-demo first; `Enter`: `attached`; `c`, `:break main.rs:180`: `breakpoint 1` in `run_loop`; `q`: `detach and leave it running?`, `y`: `detached from process 59237`, state `SN`. `coreaudiod`: `error: cannot attach to coreaudiod (pid 552): system protected`, dialog stays. `ferros tui -c 'break dx_demo::describe' -c continue`: `breakpoint 1` in `describe`. | F3 |
| U24 | pass | `W` on `counter`: `watchpoint 1: counter (8 bytes, write)`; `c`: status bar `watchpoint 1: counter 0 -> 2`; Breakpoints `◉ 1 counter write u64 1`; `x`: `watchpoint 1 deleted`. `numbers`: `cannot watch 24 bytes at 0x…`; `boosted`, `running`, `counter`, `maybe_len` watched; `inventory.slots`: `all 4 hardware watchpoint slots are in use; delete a watchpoint before …`. | |
| U25 | fail | `step` from `}).collect();` (no breakpoint on line 270): `dx_demo::main::{closure#1}` at `main.rs:271`, `v` = `&1`. With the breakpoint on 270, `s` stopped at the closure's entry with bad `v` (F1). `next` off the closure went into std (F4). | #1019, #1021 |

## Ghostty 1.4.0 (163×44, the owner's dark theme)

| # | Result | Notes |
|---|---|---|
| U21 | pass | Wide layout. A click in the disassembly gutter at `+16`: `breakpoint 1 at 0x1006b8c00`, `●›`; `F5` stopped there; `i` stepped into dyld's `start`; `F9`: `breakpoint 2 at 0x1006e4380`. |
| U22 | fail (F2), F5 fixed | Typed `hi` and `abx` `Backspace` `c` with real keys: `echo 2: abc`, shown `abx c` (F2). `Ctrl-C` in input mode interrupted (`interrupted` in `read`, Stack down to `run_echo main.rs:212`). After `Ctrl-D` the input mode stayed (F5); after the fix the border shows `follow` at exit. |
| U23 | pass | Clicking `2 Attach` opened Attach (`Filter (833/833)`, `Processes (4 attachable)`); `F1` back; Program pasted, Args `--loop 30`, `Enter` launched; `c`, `F6`: `interrupted` in `__semwait_signal`, Stack down to `run_loop main.rs:187`. From `/tmp`, `recent.json` held the absolute path; clicking the Recent row and `Enter` launched it (`at entry`). |

## Sign-off

| # | Result | Notes | Issue |
|---|---|---|---|
| T3 | pending | Walkthrough done in tmux and Ghostty. Waits on #1019-#1021 (blocking #877), then the owner signs off on #877. | #877 |
