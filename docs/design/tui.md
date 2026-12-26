# Ferros Terminal UI Design

- **Status:** accepted by the owner on 2026-12-10. Every recommendation in [Decisions](#decisions) was taken as written.
- **Roadmap:** [#41](https://github.com/JamalLyons/ferros/issues/41) ("Next": Ratatui TUI epic), leftovers in [#196](https://github.com/JamalLyons/ferros/issues/196)
- **Inputs from the second walkthrough ([#758](https://github.com/JamalLyons/ferros/issues/758)):** [#779](https://github.com/JamalLyons/ferros/issues/779), [#781](https://github.com/JamalLyons/ferros/issues/781), [#782](https://github.com/JamalLyons/ferros/issues/782)
- **Date:** 2026-12-10
- **Trunk read:** `d466638d`

This document proposes the design of the Ferros terminal UI: who it is for, the layout, keys, architecture over `Controller`, how it is tested, how #779, #781 and #782 are settled, what ships first, and the demo it has to carry. The owner accepted it on 2026-12-10 ([Decisions](#decisions)); the work is tracked in the epics listed under [Epics](#epics).

The TUI is meant to become the main way to use Ferros interactively and its first impression (README GIF, website). The bar is "solid, fast, obvious to someone who has used lldb, gdb or an editor debugger". Polish, correct behavior and clear errors matter more than panel count, so the first release is deliberately small.

---

## Summary of recommendations

1. **A front end inside the `ferros` binary**, `crates/ferros/src/tui/`, next to `repl/`, `rpc/` and `dap/`, started with `ferros launch --tui` and `ferros attach --tui`. The parked `crates/ferros-ui` is deleted rather than revived. The TUI reuses the REPL command layer for its `:` command line, the same way `ferros rpc` does.
2. **Three threads, no tokio:** the UI thread (state, render), one terminal-input thread (crossterm), and one driver thread that owns the REPL's `Debugger` (and with it the `Controller`). All of them feed one `std::sync::mpsc` channel, and the controller's event-wake hook (#659) wakes the driver. The UI thread never calls the controller, so a slow read never freezes a keypress.
3. **Program output is always captured in TUI mode** and shown in its own pane. gdb's TUI is most criticized for the program's output overwriting the screen.
4. **lldb/gdb single keys** (`c n s f i u d r b`) with F-key alternates, `Tab` and `1`-`7` for panes, `?` for help, `:` for every REPL command, mouse on by default.
5. **Engine work first:** fix `status` after attach (#781), add a default step filter for std/core/alloc (#782), add a "resolve a location without setting a breakpoint" request, and add a structured `unavailable` reason to value-tree nodes. #779 becomes a front-end change: `expand <path>` in text mode, and handles stay a JSON detail.
6. **Testing at three levels:** pure state tests, `TestBackend` + `insta` render snapshots on any OS, and a pseudo-terminal test in `crates/ferros-tests` that drives the signed binary against fixtures and reads the screen with the `vt100` crate.
7. **A reproducible VHS tape** rebuilds the README GIF before each release. The recommended target is a small purpose-built demo crate with rayon in it, because the dx-walkthrough demo is full of `// BP-` marker comments and has no rayon.

---

## What exists today (verified on trunk)

These notes come from running a signed `target/debug/ferros` against `tools/dx-walkthrough/demo` (REPL, launch and attach), not only from the docs.

- **The REPL covers the whole engine.** 32 commands with gdb-style aliases (`b`, `c`, `n`, `s`, `fin`, `si`, `bt`, `f`, `p`, `x`, `regs`, `d`, `cond`, `q`); see `help` and `crates/ferros/src/repl/commands/`. Breakpoints by `file:line`, function and address, with `hits`, `if` and `log` clauses, pending breakpoints that resolve on `dlopen`, `catch panic`, scoped-thread and inlined-frame stops all work on the demo.
- **What a text session looks like.** Program output interleaves with Ferros's own lines (`[dx-demo] path: ...` between `stopped:` banners). Logpoints print `log 2: step=0 running=0`. Backtraces carry full absolute paths and runtime frames (`std::rt::lang_start_internal`, `start`) after `main`. The TUI's main value is organizing exactly this.
- **#782 reproduces.** `step` at `describe` (`BP-STEP-IN`) stops in `<core::fmt::rt::Argument>::new_display::<alloc::string::String>` at `.../library/core/src/fmt/rt.rs:47`, and again in `new_display::<u32>` after `finish`. A TUI demo that steps into a function would show this.
- **#781 is fixed.** `ferros attach <pid>`, then `status`, prints `stopped by attach`; `at_entry` is `true` only after a launch, and JSON `status` carries `ownership`.
- **#779 reproduces.** `expand_value 1` happened to expand `inventory`; text `locals` and `print` never show the handle.
- **Threads have no names.** `threads` prints `* 1 thread 4867`. The backend has no thread-name call. (Fixed by #846: `Backend::thread_name`; `threads` prints `* 1 thread 4867 "fixture-worker-1"`.)
- **The controller is ready for a non-blocking front end.** `ControllerOptions::event_wake` (#659), `Requester` (cloneable, `Send`), `Interrupter`, stamped reads (`*_stamped`, keyed by `stop_generation`), paged `ExpandValue`, `FrameNodes`, `StackTrace { thread, limit }`, `BreakpointChanged` and `Log` events, bounded output queue with `OutputDropped` markers, and `StepEditPolicy::Reject`. `crates/ferros/src/rpc/mod.rs` already runs a wake-driven loop over all of this.
- **The parked `ferros-ui`** (2,970 lines, ratatui 0.29, tokio) is written against the removed `Debugger` trait and `DebuggerEvent`. Its `ViewMode` switches the whole screen per number key (Overview, Registers, Threads, Memory, Output, Source, Stack, Timeline, Help). Worth keeping as ideas only: a bounded output ring buffer (`MAX_PROCESS_OUTPUT_LINES = 4096`), a panic hook that restores the terminal, a `:` palette with history. Everything else is replaced.

---

## Prior art

| Tool | What users like | What users hate | What Ferros takes |
|---|---|---|---|
| **gdb TUI** ([keys](https://sourceware.org/gdb/current/onlinedocs/gdb.html/TUI-Keys.html), [SingleKey](https://sourceware.org/gdb/current/onlinedocs/gdb.html/TUI-Single-Key-Mode.html)) | Always there; SingleKey mode (`c n s f u d v w i r q`) | Program output overwrites the screen and needs Ctrl-L ([HN](https://news.ycombinator.com/item?id=25406541), ["broken arcade game"](https://news.ycombinator.com/item?id=42893391)); arrow keys stolen from the prompt; lost echo after a crash | SingleKey letters; capture output into a pane; `Ctrl-L` redraw; restore the terminal on every exit path |
| **lldb `gui`** ([2018 status](https://lists.llvm.org/pipermail/lldb-dev/2018-April/013536.html), [D68541](https://reviews.llvm.org/D68541)) | Per-window help on `h`; `b` on a source line; Right/Left expands variables | Unfinished dialogs; F-keys swallowed by terminals ([report](https://forums.freebsd.org/threads/lldb-gui-function-keys-not-working-in-terminal-xfce.92332/)) | Tree expansion with arrows; never depend on F-keys alone |
| **gdb-dashboard** ([repo](https://github.com/cyrus-and/gdb-dashboard)) | Everything relevant redrawn on every stop; modules (source, stack, variables, threads, breakpoints, history) | Not interactive; scrolls the terminal | Redraw the whole context on each stop; stop history (later tier) |
| **pwndbg / GEF** ([pwndbg](https://pwndbg.re/stable/tutorials/splitting-the-context/), [GEF](https://hugsy.github.io/gef/commands/context/)) | Rich context per stop; sections can go to other tmux panes | Dense; users must redirect program output to another tty | Program output in its own pane by default |
| **cgdb** ([docs](https://cgdb.github.io/docs/cgdb.html)) | vim keys, Space toggles a breakpoint, `/` search, syntax colors ([HN](https://news.ycombinator.com/item?id=5492376)) | Modal confusion between source and gdb panes | Space/`b` toggles, `/` search; one explicit `:` mode instead of two panes with different key meanings |
| **lazygit** ([keys](https://github.com/jesseduffield/lazygit/blob/master/docs/keybindings/Keybindings_en.md)) | `?` key menu, number keys jump to panels, mouse on, `:` prompt | Many keys to learn | `?`, `1`-`7`, mouse, `:` |
| **gitui / bottom / yazi** ([gitui](https://github.com/gitui-org/gitui/blob/master/KEY_CONFIG.md), [bottom](https://bottom.pages.dev/stable/usage/general-usage/), [yazi](https://yazi-rs.github.io/docs/quick-start)) | Fast; zoom a widget (`e` in bottom); keymap file | | Zoom (`z`); keymap file in a later tier |
| **BugStalker** ([TUI](https://godzie44.github.io/BugStalker/docs/capabilities/tui), [keymap](https://raw.githubusercontent.com/godzie44/BugStalker/master/src/ui/tui/config/preset/keymap.toml)) | The one Rust-native debugger with a TUI; Esc switches between REPL and TUI | Linux x86-64 only; F-key heavy | Same idea of one session with both a console and panes |

The common pattern in well-liked terminal apps: `?` help, number keys for panes, `hjkl` and arrows, `/` search, a `:` prompt, a zoom toggle, mouse on, keys remappable. The common complaint about terminal debuggers: the program's output and the terminal state get corrupted. The design below is built around both.

---

## 1. Who it is for and the top workflows

**Primary user:** a Rust developer on an Apple Silicon Mac who knows `cargo` and has used lldb, gdb or the VS Code/Zed debugger, debugging their own binary from a terminal (often inside tmux). They expect Rust values to look like Rust, not like C structs, and expect the debugger not to drag them through `core::fmt`.

**Secondary:** someone evaluating Ferros from the README GIF, who will give it one run; and contributors debugging Ferros fixtures.

| # | Story | First release |
|---|---|---|
| U1 | **Launch, break, step, inspect, continue.** `ferros launch --tui target/debug/app`, see `main`, set a breakpoint in a function, `c`, step through with `n`/`s`/`f`, expand a struct and a `Vec` in Variables, `c` to the end. | **Excellent** |
| U2 | **Attach to a running process.** `ferros attach --tui <pid>`, see where it is stopped, set a breakpoint while it runs, stop there, inspect, detach and leave it running. | **Excellent** |
| U3 | **Find out why it panics.** Turn on panic catching (`P`), `c`, land on the panic with its message, walk up the stack to user code, inspect the arguments that caused it. | **Excellent** |
| U4 | **Watch a loop without stopping.** Add a logpoint and a conditional breakpoint (`:break accumulate if step == 3`); see logpoint lines stream into Output while it runs; stop only on the interesting iteration. | Good |
| U5 | **Debug threaded code.** Stop in a `std::thread::scope` or rayon worker, see all threads with their top frames, switch thread, `n` over a parallel call without hanging. | Good |
| U6 | **Break in a library that loads later.** Set a breakpoint in a `dlopen`'ed plugin (pending ◌), watch it resolve (●) when the library loads, stop in it. | Good |
| U7 | **Stay in the session across runs.** The program exits; `r` relaunches with the same breakpoints. | Good |
| U8 | **Drop to commands.** Anything without a key (`memory`, `registers`, `globals`, `images`, `print a.b[3]`) works after `:` with the REPL's syntax and output. | Good |

Later, not first release: registers and memory panes, disassembly, watch expressions, a stop history, attach by process picker, interactive program stdin.

---

## 2. Layout

### Panes

| # | Pane | Shows | Source of data |
|---|---|---|---|
| 1 | **Source** | File of the selected frame, line numbers, breakpoint gutter, current line `▶`, cursor line `›` | `StopDetails.position`, `StackFrame.location`, file read from disk |
| 2 | **Variables** | Arguments and locals of the selected frame as a lazy tree, under a Watch section (#850) | `FrameNodes` (stamped), `ExpandValue` pages |
| 3 | **Stack** | Frames of the selected thread; inlined frames marked; runtime frames folded | `StackTrace { thread, limit }` |
| 4 | **Threads** | Every thread, index, id, name, top user frame, why each one stopped | `Threads`, `StackTrace { limit: 8 }` per visible row |
| 5 | **Breakpoints** | id, glyph, location, condition or log message, hits, pending reason; catch panic state | `Breakpoints`, `BreakOnPanic`, `BreakpointChanged` |
| 6 | **Output** | Captured stdout, stderr (marked), logpoint lines (marked), dropped-output markers | `Output`, `Log`, `OutputDropped` events |
| 7 | **Console** | Transcript of `:` commands and their REPL text output; the engine's `note:` lines (#1452), each once | REPL command layer |

Plus a **status bar** (top line: program, pid, launched/attached, state word and glyph, stop reason, thread, frame) and a **message line + key hints** (bottom two lines; the message line becomes the `:` input).

### Size classes

| Class | Size | Arrangement |
|---|---|---|
| Wide | at least 160×40 | All seven panes visible (mockup below) |
| Medium | 100×30 to wide | Source left (60%); right column Variables over a Stack/Threads tab group; bottom tab group Breakpoints/Output/Console |
| Compact | 80×24 to medium | Source on top (half the height); Variables bottom-left; one tab group bottom-right for Stack, Threads, Breakpoints, Output, Console |
| Narrow | 60×16 to 80×24 | One pane at a time with a tab strip; `1`-`7` or `Tab` switch |
| Too small | under 60×16 | A centered "terminal too small (60×16 needed)" screen that still takes `q` and `Ctrl-C` |

`z` zooms the focused pane to the full body in every class, and `z` again restores it. The focused pane has a heavy border (`┏━┓`) **and** its number in brackets in the title (`[1 Source]`), so focus does not depend on color. Hidden panes keep their state; a stop that changes a hidden pane's content marks its tab with `•`.

**Extra panes (Tier 2, #853).** Registers (`8`), Memory (`9`) and Images (`0`) get no slot of their own: each is a tab of an existing group, added the first time it is focused and kept for the session, so the first-release layout is unchanged until then and `Tab` skips extra panes not yet opened. Wide: Registers with Stack, Images with Threads, Memory with Output. Medium: Registers in the Stack/Threads group, Memory and Images in the bottom group. Compact and Narrow: all three in the one tab group. A strip too narrow for short titles keeps the shown tab's short title and only the digits of the others (`[1 Src] 2 3 4 5 6 7 8 9 0`).

### Mockups

All mockups use the dx-walkthrough demo and real Ferros output from trunk. Each block is exactly the terminal size it names (checked by script). Color is described in the legend, not shown.

Legend: `●` breakpoint, `◐` conditional breakpoint, `◆` logpoint (and a logpoint's line in Output), `◌` pending, `○` disabled, `▶` current line or selected item, `›` cursor line when it differs from the current line, `▾`/`▸` expanded/collapsed, `┄` folded frames, `!` stderr line, `…` cut text. Heavy border = focused pane.

**80×24, stopped at a breakpoint (compact class).** The `BP-VALUES` line in `main`. Variables shows `inventory` expanded; Stack folds the six runtime frames between `main` and `start`.

```text
 ferros  dx-demo · pid 11350   ■ STOPPED  breakpoint 1   thread 3331   #0 main
┏━ [1 Source] src/main.rs ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓
┃   201      let mut stock: HashMap<&str, u32> = HashMap::new();               ┃
┃   202      stock.insert("bolts", 40);                                        ┃
┃   203      stock.insert("nuts", 7);                                          ┃
┃   204      stock.insert("gears", 3);                                         ┃
┃   205      let maybe: Option<Vec<&str>> = Some(vec!["a", "b"]);              ┃
┃●▶ 206      let maybe_len = maybe.as_ref().map_or(0, Vec::len);               ┃
┃   207      println!(                                                         ┃
┃   208          "[dx-demo] path: values ({} {} {maybe_len})",                 ┃
┃   209          inventory.weight, inventory.active                            ┃
┃   210      );                                                                ┃
┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ 206/245 ━┛
┌─ 2 Variables main ─────────────────────┐┌─ [3 Stack] 4 Thr 5 Bp 6 Out 7 Con ─┐
│▾ inventory  Inventory                  ││▶ 0  main          main.rs:206      │
│    owner    "ferros"                   ││  ┄  6 runtime frames  (Enter)      │
│    slots    12                         ││  7  start                          │
│    weight   3.5                        ││                                    │
│    active   true                       ││                                    │
│▸ numbers    Vec<u64> len 16            ││                                    │
│▸ stock      HashMap len 3              ││                                    │
└─────────────────────────────────── ↓2 ─┘└────────────────────────────────────┘
 ◌ breakpoint 2 pending: plugin.rs:8 resolves when a library loads
 c cont  n next  s step  f finish  b break  : command  ? help  q quit
```

**80×24, program running.** Values are not shown while running (they would be stale). Output follows the program; logpoint lines and stderr carry their own glyphs. A breakpoint added while running is confirmed on the message line.

```text
 ferros  dx-demo · pid 11350   ▶ RUNNING  0:04   Ctrl-C interrupts
┏━ [1 Source] src/main.rs · program running ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓
┃   201      let mut stock: HashMap<&str, u32> = HashMap::new();               ┃
┃   202      stock.insert("bolts", 40);                                        ┃
┃   203      stock.insert("nuts", 7);                                          ┃
┃   204      stock.insert("gears", 3);                                         ┃
┃   205      let maybe: Option<Vec<&str>> = Some(vec!["a", "b"]);              ┃
┃●  206      let maybe_len = maybe.as_ref().map_or(0, Vec::len);               ┃
┃   207      println!(                                                         ┃
┃   208          "[dx-demo] path: values ({} {} {maybe_len})",                 ┃
┃   209          inventory.weight, inventory.active                            ┃
┃   210      );                                                                ┃
┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ 206/245 ━┛
┌─ 2 Variables ──────────────────────────┐┌─ 3 Stk 4 Thr 5 Bp [6 Out] 7 Con ───┐
│                                        ││  [dx-demo] path: inline 37         │
│   (program running: values are shown   ││◆ log 3: step=0 running=0           │
│    at the next stop)                   ││◆ log 3: step=1 running=2           │
│                                        ││◆ log 3: step=2 running=6           │
│                                        ││! [dx-demo] warn: retrying (stderr) │
│                                        ││  … 12.4 KB dropped                 │
│                                        ││  [dx-demo] path: hits running=90   │
└────────────────────────────────────────┘└─────────────────────────── follow ─┘
 ● breakpoint 4 added at main.rs:95 (applied while running)
 Ctrl-C interrupt  b break  : command  ? help  q quit
```

**80×24, stopped on a panic.** `catch panic` stop: a "panicked" strip shows the message the engine already reads (`Session::read_panic_message`), and the stack starts at the user's `explode`.

```text
 ferros  dx-demo · pid 11350   ■ PANIC  thread 3331   #0 explode
┏━ [1 Source] src/main.rs ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓
┃   162                                                                        ┃
┃   163  #[inline(never)]                                                      ┃
┃   164  fn explode(reason: &str) -> !                                         ┃
┃   165  {                                                                     ┃
┃ ▶ 166      panic!("dx-demo panic: {reason}");                                ┃
┃   167  }                                                                     ┃
┃   168                                                                        ┃
┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ 166/245 ━┛
┌─ panicked ───────────────────────────────────────────────────────────────────┐
│ dx-demo panic: --panic                                                       │
│ at src/main.rs:166 · thread 3331 · c lets the panic unwind                   │
└──────────────────────────────────────────────────────────────────────────────┘
┌─ 2 Variables explode ──────────────────┐┌─ [3 Stack] 4 Thr 5 Bp 6 Out 7 Con ─┐
│  reason   &str   "--panic"             ││▶ 0  explode       main.rs:166      │
│                                        ││  1  main          main.rs:236      │
│                                        ││  ┄  6 runtime frames               │
│                                        ││                                    │
│                                        ││                                    │
│                                        ││                                    │
└────────────────────────────────────────┘└────────────────────────────────────┘
 ■ stopped: panic (catch panic is on; P turns it off)
 c cont  n next  s step  f finish  b break  : command  ? help  q quit
```

**80×24, help overlay (`?`).**

```text
 ferros  dx-demo · pid 11350   ■ STOPPED  breakpoint 1   thread 3331   #0 main
┏━ [1 Source] src/main.rs ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓
┃   201      let mut stock: HashMap<&str, u32> = HashMap::new();               ┃
┃   ┏━ Keys ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓   ┃
┃   ┃Run                  Navigate              Breakpoints                ┃   ┃
┃   ┃ c  F5  continue      Tab  next pane        b  toggle at line         ┃   ┃
┃   ┃ n  F10 next          1-7  jump to pane     B  new, prefilled :       ┃   ┃
┃●▶ ┃ s  F11 step          ↑↓ jk  move           Spc enable/disable        ┃   ┃
┃   ┃ f  ⇧F11 finish       ←→ hl  fold/unfold    x  delete (list)          ┃   ┃
┃   ┃ i  stepi             Enter open/select     P  catch panics           ┃   ┃
┃   ┃ r  run / relaunch    u d  frame up/down                              ┃   ┃
┃   ┃ ^C interrupt         .  back to stop line  Other                     ┃   ┃
┗━━━┃                      /  search  ] [ match  :  REPL command           ┃5 ━┛
┌─ 2┃                      z  zoom pane          ?  this help              ┃n ─┐
│▾ i┃                                            q  quit                   ┃   │
│   ┃All REPL commands and aliases work after ':'  (`:help`)               ┃   │
│   ┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ Esc closes ━┛   │
│    weight   3.5                        ││                                    │
│    active   true                       ││                                    │
│▸ numbers    Vec<u64> len 16            ││                                    │
│▸ stock      HashMap len 3              ││                                    │
└─────────────────────────────────── ↓2 ─┘└────────────────────────────────────┘
 ◌ breakpoint 2 pending: plugin.rs:8 resolves when a library loads
 c cont  n next  s step  f finish  b break  : command  ? help  q quit
```

**60×16, narrow class.** One pane, tab strip in its title.

```text
 dx-demo  ■ STOPPED bp 1  main.rs:206
┏━ [1 Src] 2 Var 3 Stk 4 Thr 5 Bp 6 Out 7 Con ━━━━━━━━━━━━━┓
┃   202      stock.insert("bolts", 40);                    ┃
┃   203      stock.insert("nuts", 7);                      ┃
┃   204      stock.insert("gears", 3);                     ┃
┃   205      let maybe: Option<Vec<&str>> = Some(vec!["a",…┃
┃●▶ 206      let maybe_len = maybe.as_ref().map_or(0, Vec:…┃
┃   207      println!(                                     ┃
┃   208          "[dx-demo] path: values ({} {} {maybe_len…┃
┃   209          inventory.weight, inventory.active        ┃
┃   210      );                                            ┃
┃   211                                                    ┃
┃   212      let label = describe(&inventory);             ┃
┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┛
 ◌ bp 2 pending: plugin.rs:8
 c n s f  b  :  ?  q
```

**200×50, wide class.** Stopped in a `std::thread::scope` worker (`BP-WORKER`) with five breakpoints of every kind, after a logpoint run. Thread 0 is the main thread waiting in `join`; its row shows the top system frame and the first frame with source.

```text
 ferros  dx-demo · pid 11493 · launched    ■ STOPPED  breakpoint 4 at main.rs:95    thread 4867 (2 of 5)    #0 parallel_sum::{closure#0}::{closure#0}::{closure#0}        catch panic: on
┏━ [1 Source] src/main.rs ━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━┓┌─ 2 Variables frame #0 {closure#0} ───────────────────────────────────────────┐
┃    83  /// Sums `numbers` on four scoped threads. `next` over the call, or `finish` out of this                      ┃│▾ part     &[u64]   [1, 2, 3, 4]                                              │
┃    84  /// function, has to let the workers run to return.                                                           ┃│    [0]    u64      1                                                         │
┃    85  #[inline(never)]                                                                                              ┃│    [1]    u64      2                                                         │
┃    86  fn parallel_sum(numbers: &[u64]) -> u64                                                                       ┃│    [2]    u64      3                                                         │
┃    87  {                                                                                                             ┃│    [3]    u64      4                                                         │
┃    88      let chunk = numbers.len().div_ceil(4);                                                                    ┃│  worker   usize    0                                                         │
┃    89      let total: u64 = std::thread::scope(|scope| {                                                             ┃│                                                                              │
┃    90          let handles: Vec<_> = numbers                                                                         ┃│                                                                              │
┃    91              .chunks(chunk)                                                                                    ┃│                                                                              │
┃    92              .enumerate()                                                                                      ┃│                                                                              │
┃    93              .map(|(worker, part)| {                                                                           ┃│                                                                              │
┃    94                  scope.spawn(move || {                                                                         ┃│                                                                              │
┃●▶  95                      let partial: u64 = part.iter().sum();                                                     ┃│                                                                              │
┃    96                      std::thread::sleep(Duration::from_millis(20 * worker as u64));                            ┃│                                                                              │
┃    97                      partial                                                                                   ┃│                                                                              │
┃    98                  })                                                                                            ┃│                                                                              │
┃    99              })                                                                                                ┃└──────────────────────────────────────────────────────────────────────────────┘
┃   100              .collect();                                                                                       ┃┌─ 3 Stack thread 4867 ────────────────────────────────────────────────────────┐
┃   101          handles                                                                                               ┃│▶ 0  parallel_sum::{closure#0}::{closure#0}::{closure#0}   main.rs:95         │
┃   102              .into_iter()                                                                                      ┃│  ┄  4 std frames: spawn_unchecked … thread_start         (Enter)             │
┃   103              .map(|handle| handle.join().expect("worker panicked"))                                            ┃│  5  _pthread_start                                                           │
┃   104              .sum()                                                                                            ┃│  6  thread_start                                                             │
┃   105      });                                                                                                       ┃│                                                                              │
┃   106      total                                                                                                     ┃│                                                                              │
┃   107  }                                                                                                             ┃│                                                                              │
┃   108                                                                                                                ┃└──────────────────────────────────────────────────────────────────────────────┘
┃   109  /// Loop body for hit-count conditions, value conditions and logpoints.                                       ┃┌─ 4 Threads 5 ────────────────────────────────────────────────────────────────┐
┃   110  #[inline(never)]                                                                                              ┃│  0  tid 3843   __ulock_wait  ‹ JoinInner<u64>::join  lifecycle.rs:224        │
┃   111  fn accumulate(step: u32, running: &mut u64) -> u64                                                            ┃│▶ 1  tid 4867   {closure#0}  ● bp 4         main.rs:95                        │
┃   112  {                                                                                                             ┃│  2  tid 8195   {closure#0}                 main.rs:95                        │
┃◐  113      *running += u64::from(step) * 2;                                                                          ┃│  3  tid 8707   std::thread::…::spawn_unchecked                               │
┃◆  114      let snapshot = *running;                                                                                  ┃│  4  tid 8963   _pthread_start                                                │
┗━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━ 95/245 ━┛└──────────────────────────────────────────────────────────────────────────────┘
┌─ 5 Breakpoints 5 ────────────────────────────────────────────┐┌─ 6 Output stdout+stderr ─────────────────────────────────────────┐┌─ 7 Console ──────────────────────────────────────────────────────┐
│     id  location          condition / message        hits    ││  [dx-demo] path: inline 37                                       ││(ferros) break main.rs:114 log "step={step} running={*running}"   │
│  ●   1  main.rs:206                                       1  ││◆ log 3: step=3 running=12                                        ││breakpoint 3 at 0x104d71460: dx_demo::accumulate at main.rs:114   │
│  ◐   2  main.rs:113       if step == 3                   10  ││◆ log 3: step=4 running=20                                        ││(ferros) break plugin.rs:8                                        │
│  ◆   3  main.rs:114       log "step={step} …"            10  ││◆ log 3: step=5 running=30                                        ││breakpoint 5 at plugin.rs:8 (pending: no source file matching …)  │
│  ●   4  main.rs:95                                        1  ││◆ log 3: step=6 running=42                                        ││(ferros) continue                                                 │
│  ◌   5  plugin.rs:8       pending: library not loaded     0  ││◆ log 3: step=7 running=56                                        ││stopped: breakpoint 2 at 0x104d71414 (thread 3843)                │
│  ○   6  describe          disabled                        0  ││◆ log 3: step=8 running=72                                        ││(ferros) print *running                                           │
│                                                              ││◆ log 3: step=9 running=90                                        ││*running: u64 = 6                                                 │
│  catch panic: on                                             ││  [dx-demo] path: hits running=90                                 ││(ferros) continue                                                 │
│                                                              ││                                                                  ││stopped: breakpoint 4 at 0x1002cee40 (thread 4867)                │
│                                                              ││                                                                  ││                                                                  │
└──────────────────────────────────────────────────────────────┘└───────────────────────────────────────────────────────── follow ─┘└──────────────────────────────────────────────────────────────────┘
 :print part[2]
 c continue  n next  s step  f finish  i stepi  u/d frame  b break  B new break  Space enable  P catch panic  Tab pane  1-7 jump  z zoom  / search  : command  ? help  q quit
```

### Details that make it feel solid

- **Paths.** Show paths relative to the program's working directory or the cargo workspace root when they are under it (`src/main.rs`), `std/…/rt.rs` for the standard library, full paths only in the Console and on demand. The REPL prints full absolute paths today; that is fine for a log but unreadable in a 38-column pane.
- **Runtime frames folded.** Frames after the user's `main` (`call_once`, `__rust_begin_short_backtrace`, `lang_start`, `lang_start_internal`, `main`, `start`) and thread start-up frames fold into one `┄ N runtime frames` row. `Enter` unfolds. Classification reuses the engine's existing std/dependency path checks (see #782 below).
- **Inlined frames** are marked `[inlined]` in Stack (`dx_demo::scale` inside `main` at the `BP-INLINE` stop) and the status bar names the inlined function, as the REPL banner does.
- **Long type names** are shortened in the tree (`Vec<u64>` for `alloc::vec::Vec<u64, alloc::alloc::Global>`, `HashMap<&str, u32>` without the hasher and allocator); the full name is in a detail line at the bottom of Variables for the selected row and in `:print`. The engine already renders values well; this is display only.
- **Source not found** (no file on disk, or no line info): Source shows the function name, the address and "no source for this frame; `:frame` / `u` to a frame with source". Once the frame's disassembly arrives it replaces this view (#868).
- **Stale vs current.** While the program runs, Source keeps the last stop's file dimmed with the title "program running"; Variables and Stack show a one-line placeholder instead of stale data.

---

## 3. Interaction model

### Keymap (normal mode)

Single letters follow gdb's SingleKey mode and lldb's `gui`. F-keys follow VS Code and Xcode, as alternates only, because terminals and tmux often swallow them. No binding uses `Ctrl-B` or `Ctrl-A` (tmux and screen prefixes), `Ctrl-S`/`Ctrl-Q` (flow control), `Ctrl-Z` is kept for suspend, and no binding needs key-release events or the kitty keyboard protocol (tmux does not support it; [tmux #5615](https://github.com/tmux/tmux/pull/5615)).

| Key | Alternate | Action | REPL equivalent |
|---|---|---|---|
| `c` | `F5` | continue (or run from the entry stop) | `continue` / `run` |
| `n` | `F10` | step over | `next` |
| `s` | `F11` | step into | `step` |
| `f` | `Shift-F11` | step out | `finish` |
| `i` | | one instruction | `stepi` |
| `Ctrl-C` | `F6` | interrupt while running; at a stop, a hint "press q to quit" | `interrupt` |
| `r` | | relaunch after exit (asks to confirm while the program is alive) | `run` |
| `u` / `d` | | select caller / callee frame | `up` / `down` |
| `b` | `F9` | toggle a breakpoint on the Source cursor line (or the selected frame's line) | `break file:line` / `delete` |
| `B` | | open `:break ` prefilled with the cursor's `file:line` to add a condition or log message | `break … if … / log …` |
| `Space` | | enable/disable the selected breakpoint (Breakpoints pane) or the breakpoint on the cursor line | `enable` / `disable` |
| `x` / `Delete` | | delete the selected breakpoint (Breakpoints pane) | `delete` |
| `P` | | toggle catch panic | `catch panic on|off` |
| `:` | | command line (any REPL command) | — |
| `?` | | help overlay; `?` in a pane opens that pane's keys | `help` |
| `q` | | quit (confirm when it would kill a launched program, or detach and leave an attached one running) | `quit` |
| `Ctrl-L` | | redraw | — |

`k` stays a movement key (vim up), so kill is `:kill` only: destructive actions never sit on a single letter next to movement keys.

**Navigation:** `Tab`/`Shift-Tab` cycle panes, `1`-`7` jump to a pane (and select its tab in smaller classes), `↑↓`/`jk` move, `←→`/`hl` collapse/expand in trees and fold/unfold in Stack, `PgUp/PgDn`, `g`/`G` top/bottom, `Enter` acts on the selection (select frame, select thread, jump to breakpoint's source, expand a value), `.` jumps Source back to the current stop line, `/` searches in the focused pane, and `]`/`[` go to the next/previous match (`n` is taken by step over). `z` zooms the focused pane.

**Escape** always means "back out": close an overlay, cancel the `:` line, clear a search, leave zoom.

### Focus and selection rules

- A **stop** selects the stopped thread and the frame the engine selected (`Status::selected_frame`), moves Source to that line, and refreshes everything. It does **not** steal focus from the pane the user is in.
- Selecting a **frame** in Stack updates Source and Variables to that frame (`SelectFrame`). Selecting a **thread** in Threads updates Stack, Source and Variables (`SelectThread`). These are the same requests `frame`/`thread` use, so `:locals` and the panes always agree.
- **Expansion state** in Variables is kept by path (`inventory.owner`, `numbers[3]`) across steps: after `n`, the same paths are re-expanded with the new stop's handles. This is what makes stepping through a loop with a struct open feel right, and it is why handles stay internal (see #779).

### Mouse

On by default (`--no-mouse` and a config key turn it off). Click focuses a pane and selects a row; click in the Source gutter toggles a breakpoint; wheel scrolls the pane under the pointer; click on a `▸` expands. Mouse capture blocks the terminal's own text selection, so `Shift`-drag (which most terminals pass through) is mentioned in the help overlay, and `:mouse off` toggles at runtime.

### Command line and Console

`:` opens a one-line editor on the message line with history (shared with `~/.ferros_history`, the REPL's file) and completion of command names. Enter runs the line through the **same command registry as the REPL** (`crate::repl::commands::find`, `run_line`), and the REPL's text output goes to the Console pane. Consequences:

- Every REPL command and alias works, with the same syntax, errors and help text (`:help break` shows the same page). Nothing in the REPL is lost, and nothing has to be documented twice.
- Resuming commands typed at `:` (`:c`, `:next`) behave exactly like their keys: they return at once and the stop arrives as an event (the `resume_mode` path `ferros rpc` uses).
- Commands the TUI owns get TUI-native behavior: `:quit`, `:detach`, `:frame N`, `:thread N` update the panes; `:help` with no argument opens the help overlay plus the command list.
- New TUI-only commands are few and listed in `:help`: `:mouse on|off`, `:layout wide|compact|narrow|auto`, `:expand <path>` (#779), `:display <path>` and `:undisplay <n>` (#850; renamed from `:watch`/`:unwatch` in #1147 so those reach the REPL's hardware watchpoints).

A command palette (`Ctrl-P`, fuzzy over commands and actions) is not in the first release; `:` with completion covers the same need with less surface.

### States, pending work and errors

| Situation | How it is shown |
|---|---|
| Running | Status bar `▶ RUNNING 0:04` (elapsed) and hint "Ctrl-C interrupts"; panes show placeholders; Output follows |
| Stopped | `■ STOPPED` plus the reason in words (`breakpoint 3`, `step`, `signal SIGSEGV`, `panic`, `interrupted`, `attached`) |
| Exited | `□ EXITED code 0` (or `killed by SIGKILL`); panes keep the last stop's data dimmed with "program exited"; hint `r relaunch · q quit` |
| Pending breakpoint | `◌` in gutter and list, the engine's reason in the list ("pending: no source file matching `plugin.rs` …"), and a message when it resolves (`BreakpointChanged`): "breakpoint 5 resolved in libdx_plugin.dylib" |
| Request in flight | A spinner in the status bar after 150 ms (never for fast requests); input stays live |
| Command error | The message line shows `error: <message>` in the error role (red **and** bold **and** the word `error:`), for 5 s or until the next key; the full text is also in the Console, with the REPL's `hint: <remedy>` line when the error code has one (the message line then ends `; hint in Console (7)`), wrapped to the pane's width |
| Engine wait failure | `WaitFailed`: a modal "the debugger lost the program: <error>" with `r relaunch`, `q quit`; the terminal is never left broken |
| Output dropped | `… 12.4 KB dropped` row in Output (from `OutputDropped`) |
| Value unavailable | `<optimized out>` / `<unavailable: …>` in the dim role with the reason text |

---

## 4. Architecture

### Where the code lives

**Recommendation: a fourth front end in the `ferros` binary, `crates/ferros/src/tui/`, and delete `crates/ferros-ui`.**

| Option | For | Against |
|---|---|---|
| **A. `crates/ferros/src/tui/` (recommended)** | Reuses the REPL command registry, text renderer, `Debugger` wrapper, history and Ctrl-C handling directly, as `rpc/` and `dap/` do; one signed binary; `platform.rs` stays the only `cfg` switch; no new crate in the boundary lints | ratatui and crossterm become dependencies of `ferros` (about 0.5-1 MB in a release build; to measure) |
| B. Revive `crates/ferros-ui` as a library over `ferros-sdk` | Separate compile unit; an embedder could reuse the TUI | The `:` command line needs the REPL command layer, which lives in the `ferros` binary crate; moving it into a library is a large refactor with no second user. A host-specific library crate means a second `cfg(target_os)` site or a dependency on `ferros-sdk`, which ADR 0002 scoped to embedders |
| C. `ferros-ui` library, platform-neutral like `ferros-controller`, given a `Controller` by `ferros` | Clean boundary, testable on Linux CI | Same command-layer problem as B; two crates to keep in step for one feature |

With option A, the TUI is platform-neutral by construction: it only sees `Controller` and the REPL layer, never names a platform crate, and its rendering tests run on any OS. If an embedder ever wants the TUI as a library, splitting `tui/` and `repl/commands/` into a crate is a mechanical move later. The workspace `exclude` entry, the generated crate table row and the README for `ferros-ui` are removed in the same PR that adds `tui/`, which also clears the dead `Debugger`/`DebuggerEvent` references #196 lists.

### How the binary starts it

**Recommendation: a `--tui` flag on `ferros launch` and `ferros attach`.** Not a default: the line REPL stays the default for one release so scripts, pipes and existing muscle memory are unaffected, and the TUI becomes the default for an interactive terminal later (decision 2). `--tui` conflicts with `--batch`, `--json` and `--terminal`, and implies `--capture-output`. `--command` lines are a startup script: the driver runs them before the first stop is shown (`-c 'break main.rs:206' -c continue`), the first that fails is shown on the message line, and the session stays open. When stdout or stdin is not a terminal, `--tui` fails with a clear error instead of drawing garbage. A `FERROS_TUI=1` environment variable is not added; the config file (later tier) can make the TUI the default.

A `ferros tui` subcommand with no program (open a binary from inside) is a later tier; it needs a launch dialog that lldb's `gui` never finished.

### Threads and the event loop

No tokio. The controller is synchronous and already exposes a wake hook; an async runtime would add a dependency and a second concurrency model for nothing (ratatui's async recipes exist only because `EventStream` is async; [event handling](https://ratatui.rs/concepts/event-handling/)).

```text
 ┌──────────────────┐  Input(Event)   ┌──────────────────────────────────────┐
 │ input thread     │ ──────────────▶ │                                      │
 │ crossterm::read  │                 │ UI thread (main)                     │
 └──────────────────┘                 │  owns: AppState, Terminal            │
                                      │  loop { msg = rx.recv();             │
 ┌──────────────────┐  Engine(Update) │         state.update(msg);           │
 │ driver thread    │ ──────────────▶ │         draw if dirty (≤ 60 fps) }   │
 │ owns Debugger    │ ◀────────────── │                                      │
 │ (Controller,     │   Cmd           └──────────────────────────────────────┘
 │  REPL Ctx)       │
 │  wakes on:       │◀── event_wake (controller worker / stdio readers)
 │  Cmd or event    │◀── SIGINT flag (ctrlc), as the REPL does today
 └──────────────────┘
          │ typed Requests
          ▼
   controller worker thread ── owns Session ── Backend
```

- **UI thread** owns all display state and the terminal. It never calls the controller. It turns keys into `Cmd`s (`Resume(StepOver)`, `ToggleBreakpoint{file, line}`, `Expand{path}`, `RunCommand(String)`, `SelectFrame(3)` …), sends them to the driver, and applies `Update`s from the driver. It redraws only when state changed: at once for a key or a stop, otherwise at most every 16 ms (coalescing a burst of output events into one frame).
- **Input thread** is the only caller of `crossterm::event::read` (crossterm forbids mixing readers; [docs](https://docs.rs/crossterm/0.29.0/crossterm/event/index.html)). It forwards key, mouse, paste and resize events. It ignores key-release events.
- **Driver thread** owns the REPL's `Debugger` (and so the `Controller`), built with `StepEditPolicy::Reject` exactly as `ferros rpc` does. It serves `Cmd`s one at a time, drains `ControllerEvent`s when the wake hook fires, and after each stop fetches a **stop snapshot** (status, stop details, the selected thread's stack, the selected frame's nodes, breakpoints, threads) with stamped reads, then sends one `Update::Stopped(snapshot)`. Expanding a value, selecting a frame or thread, and paging children are each one `Cmd` → one stamped read → one `Update`, discarded by the UI if its `stop_generation` is not current.
- **Why a driver thread and not calls from the UI thread:** a request is served between wait slices (50 ms default) and some requests are slow (a resume that first steps over breakpoints, a `next` over a long call, a large `FrameNodes`). Keeping them off the UI thread is what guarantees that scrolling, help, `:` editing and `Ctrl-C` never freeze. The rpc loop proves the driver pattern; the TUI reuses its structure.
- **Interrupt** uses an `Interrupter` held by the UI thread, so `Ctrl-C` reaches the program even while the driver is blocked in a long request.

### Program output

TUI mode always launches with output capture (`Controller::spawn_capturing` via `platform::stdio_capture`), so nothing the program writes can touch the alternate screen. `Output` events go to a ring buffer (bounded by lines and bytes, default 10,000 lines), stderr lines are marked `!` (not only red), logpoint messages from `Log` events are marked `◆`, and `OutputDropped` becomes a `… N KB dropped` row. The controller's own queue bound (`max_queued_output_bytes`) protects memory if the UI falls behind.

Program **stdin** is `/dev/null` by default, or `--stdin FILE`. A program that reads the terminal cannot get it while the TUI owns it; interactive stdin (a pty for the program, typed into a focused Output pane) is a later tier. `--terminal` is rejected with `--tui` and the error says why.

**ANSI in program output:** stripped to plain text in the first release (a program's colors are not worth a terminal-injection risk). Tier 2 (#859) keeps only SGR sequences and renders them with `ansi-to-tui` (named colors, bold, dim, italic, underline); every other escape is still stripped. `:output colors off` or `output_colors = false` turns it off.

### Terminal restore

The terminal must be restored on every exit path, or the first impression is a broken shell.

| Path | Handling |
|---|---|
| Normal quit | Leave alternate screen, disable raw mode, mouse capture and bracketed paste, show the cursor; then release the process (kill a launch, detach an attach), then print a one-line summary on the normal screen (`killed process 11350`) |
| Panic in ferros | `ratatui::init` installs a panic hook that restores the terminal before the default hook prints ([docs](https://docs.rs/ratatui/0.30.2/ratatui/fn.init.html)); install it after any other hook. `Controller`'s drop then kills or detaches the target as it does today |
| `Ctrl-C` | Never kills ferros (same `ctrlc` flag as the REPL). Running: interrupt. Stopped: hint. Two `Ctrl-C` within 1 s while stopped: offer quit |
| `SIGTERM` / `SIGHUP` | Set a flag that the UI loop turns into a normal quit, so restore runs. (The ferros-dev reaper and terminals closing send these). `ferros tui` hands one signal watch and message queue from the launcher to the debugger screen, so a signal between the two is kept |
| Terminal closed | The input thread waits on the terminal itself before asking crossterm for events (crossterm's `poll` loops forever on a hung-up terminal, #964); a hang-up is an input failure, so the UI loop ends and the process is released. Writes to the gone terminal fail quietly, and quitting does not wait on an input thread stuck past a short grace |
| `Ctrl-Z` | Restore the terminal, stop ferros with `SIGTSTP` (interrupting a running program first, as the REPL's job control does), and redraw fully on `SIGCONT` |
| Target crash or exit | Not an exit path for the TUI: shown as `□ EXITED` or a `signal`/`fault` stop |
| Engine failure | `WaitFailed` or `ControllerStopped`: modal message, terminal stays usable, `q` quits cleanly |

A real-process test covers the panic and SIGTERM paths (below).

### Gaps in the controller and protocol (engine work that lands first)

Each gap is a separate PR with its own integration test, before or alongside the TUI tasks that need it.

| # | Gap | Why the TUI needs it | Proposed change |
|---|---|---|---|
| E1 | **`status` after attach says "at entry" (#781)** | Status bar and help hints must say "attached", and `c`/`r` semantics differ | Fixed: see decision #781 below |
| E2 | **No step filter for std/core/alloc (#782)** | `s` on any `format!` line lands in `core::fmt`; the demo and every first session hit it | See decision #782 below |
| E3 | **No way to ask "what would a breakpoint here resolve to" without setting one** | Gutter click on a line without code should show where it will land (the REPL slides to the next line with code and says so) before committing; also to mark lines that can take a breakpoint | `Request::ResolveLocation(BreakpointLocation)` answering the sites (address, position, image) or the pending reason, with no side effect. Small: reuses `session::location` |
| E4 | **Value-tree nodes carry no structured "unavailable" reason** | `RenderedValue` has `unavailable: Option<String>`; `ValueNode` only has the summary text, so the tree cannot style `<optimized out>` or the 1 MiB limit differently from a real string | Add `unavailable: Option<String>` to `ValueNode` (additive; DAP can use it for `presentationHint`) |
| E5 | **No thread names** | Threads pane shows only ids; rayon and named `std::thread::Builder` threads would be much clearer | `Backend::thread_name(ThreadId) -> Option<String>` (the macOS call to use is to be confirmed in the task), surfaced in `Response::Threads`. **Not required for the MVP**; the pane works with ids and top frames |
| E6 | **Per-thread stop reason** | When several threads stop at once (`BP-WORKER` hit by two workers), the pane should mark which thread hit which breakpoint | Optional; the queued simultaneous stops are already serialized by the engine, so the MVP shows only the selected thread's reason. (Done by #847: `Backend::pending_stops` lets `Session::thread_stop_reasons` see the queued stops; `Requester::thread_infos` gives each thread its `ThreadStopReason`.) |

Everything else the TUI needs exists today: `FrameNodes`, `ExpandValue`, `EvaluateNode` (for watch later), stamped reads, `StackTrace { thread, limit }`, `Threads`, `Breakpoints`, `BreakpointChanged`, `Log`, `Output`/`OutputDropped`, `SetBreakOnPanic`, `EditBreakpoints`, `Interrupter`, `event_wake`. No change to `ferros-protocol` is required for the MVP; E1 and E4 add fields that the JSON contract and DAP may also expose (additive, with golden tests updated).

---

## 5. Quality bar and testing

### Test levels

| Level | What | Where | Runs on |
|---|---|---|---|
| T1 state | Pure `AppState::update(msg)` tests: a key in a given state produces the right `Cmd`; an `Update` produces the right state (selection kept across steps, expansion by path, stale generations dropped, pending→resolved breakpoint) | `crates/ferros/src/tui/` unit tests | any OS, `just test` |
| T2 render | Draw a state into ratatui's `TestBackend` at fixed sizes (60×16, 80×24, 120×34, 160×40, 200×50) and compare with `insta` snapshots ([recipe](https://ratatui.rs/recipes/testing/snapshots/)); style checks (focus border, error role, glyphs) by reading `Buffer` cell styles, because snapshots do not capture color ([ratatui #1402](https://github.com/ratatui/ratatui/issues/1402)) | `crates/ferros/src/tui/` unit tests, `snapshots/` next to them | any OS, `just test` |
| T3 driver | The driver thread over a `MockBackend` controller (`ferros-controller` `test-util`): resume, stop, expand, edit-while-running, `WaitFailed`, output burst; asserts the `Update` sequence | `crates/ferros/src/tui/` unit tests | any OS |
| T4 real process | The signed `ferros launch --tui <fixture>` under a pseudo-terminal (`portable-pty`), keys written to the master, the screen parsed with the `vt100` crate into a grid, assertions on text at positions (status word, `▶` line, a variable's row) with timeouts | `crates/ferros-tests/tests/native/tui/` (driver: `ferros_tests::tui_screen`), `#![cfg(target_os = "macos")]`, inside `harness::run` | macOS, `just test-integration` |

T4 is the repo rule's integration test for each TUI behavior that depends on the engine: launch → break → continue shows the stop line; `n` moves `▶`; expanding a struct shows its fields; a pending breakpoint turns `●` after `dlopen` (existing `dlopen_lib` fixture); `P` + continue on the `panics` fixture shows the panic strip; attach to `loop_counter` shows "attached"; `q` leaves the terminal restored (check `stty -a` on the pty after exit); a forced panic (a hidden `FERROS_TUI_TEST_PANIC` variable honored only in debug builds) restores the terminal; SIGTERM restores the terminal, also while the launcher hands over to the debugger screen (`FERROS_TUI_TEST_HANDOFF` names a file that holds that moment open in a debug build). The harness also sets `FERROS_TUI_TEST_MARKS`, with which a debug build marks each time its loop goes to sleep with everything drawn (`crates/ferros/src/tui/marks.rs`), so a wait ends on that event and not after a pause in the output. Snapshots never contain pids, thread ids, addresses or elapsed times: T2 uses fixed fake values and T4 asserts on regions, not whole screens.

`insta` (1.49) is added as a dev-dependency of `ferros`; `cargo-insta` is installed with `brew install cargo-insta`. Snapshot changes are reviewed like code. New snapshots fail CI (`INSTA_UPDATE=no` in `just test`).

### Latency and scale targets

Measured in T3 with timestamps and in a manual check on the demo; a regression past these is a bug.

| Target | Budget |
|---|---|
| Key to redraw for local actions (move, scroll, fold, focus, help) | under 16 ms (one frame), independent of the engine |
| Stop event to fully drawn stop (status, source, stack, locals of frame 0) on the demo | under 100 ms after the controller publishes the stop |
| Expand a node | first page drawn under 50 ms for up to 200 children; pages of 200 load as the user scrolls (never one `ExpandValue` of `MAX_PAGE` 4096) |
| Large locals (a `Vec` of 1,000,000 elements, a 10,000-entry `HashMap`) | top-level summary only until expanded; the tree is virtualized (only visible rows are built) |
| Many threads (500) | Threads pane fetches top frames only for visible rows (`StackTrace { limit: 8 }`); scrolling fetches more |
| Fast output (`stdio_burst` fixture, MB/s) | UI stays responsive; frames coalesce; ring buffer bounded; `OutputDropped` shown |
| Memory | bounded by the output ring and visible tree; no growth across 1,000 steps (checked in T3) |

### Accessibility and themes

- **Named ANSI colors only** (the 16 the user's theme maps), plus bold, dim, reverse and underline. No RGB values, no background fills except reverse video for the selection, so light, dark, solarized and high-contrast themes all work ([guidance](https://tech-couch.com/post/styling-terminal-output)).
- **Roles, not colors:** current line, breakpoint, pending, disabled, error, warning, stderr, logpoint, focus, dim. Each role has a glyph or word; color is redundant. The UI must be fully usable in monochrome: T2 renders every snapshot with colors stripped and the glyph/word must still carry the meaning.
- **`NO_COLOR`** set and non-empty turns off color ([no-color.org](https://no-color.org/)); bold, reverse and glyphs remain. `--color never|auto|always` matches it.
- **Glyph fallback:** `FERROS_ASCII=1` or `--ascii` switches `●◐◆◌○▶▾▸┄` to `* ? @ o - > v > :` and borders to `+-|`, for fonts and terminals without them.
- **No blinking, no animation** beyond a status-bar spinner after 150 ms.
- **Keyboard-complete:** every action has a key or a `:` command; the mouse is optional.

---

## 6. Decisions on the deferred issues

### #781: `status` after attach reports "at entry"

**Status: fixed** as recommended below (`cli_rpc::status_after_attach_is_not_at_entry`).

**Cause.** `Worker::start` set `at_entry = true` for both `Target::Launch` and `Target::Attach` (`crates/ferros-controller/src/worker.rs`), and the text renderer printed `at entry` when there was no last stop (`crates/ferros/src/repl/output.rs`, `status`).

**Recommendation: fix in the controller, before the TUI.**

- `Status::at_entry` means what its doc says, "at its initial stop and has never run", and is **true only for a launch**. After attach it is `false`.
- The text renderer prints `stopped by attach` when the process is attached and has no last stop yet. The TUI status bar shows `■ STOPPED attached`.
- JSON contract v1 `status` gains `"ownership": "launched" | "attached"` (additive; golden tests updated), so a client can tell the two apart without guessing from `at_entry`.
- `run` on an attached process at its first stop already fails as "already started (use 'continue')" once `at_entry` is false, which is the right message.
- Integration test: attach to `loop_counter`, `status` says `stopped by attach` and JSON `at_entry` is `false`; launch still says `at entry`.

Alternative considered: a new `StopEvent::Attached` as the session's first `last_stop`. Rejected: it would add a variant every front end and the protocol must handle for one status line.

### #782: `step` enters core/std functions

**Cause.** The standard library's sources have line information (`.../rustlib/src/rust/library/core/src/fmt/rt.rs:47`), so a source step into any call that `format!`, `?`, iterators or `Option::as_ref` expand to stops there.

**Recommendation: a step filter in `ferros-core`, on by default, before the TUI.** This is the single biggest "feels like a real Rust debugger" fix, and the demo cannot avoid it.

- When `step` (step into) arrives in a function whose source file is the standard library's (`/rustc/<hash>/library/…`, `…/rustlib/src/rust/library/…`) or whose symbol starts with `core::`, `std::`, `alloc::` (including `<core::… as …>`), the engine steps back out to the caller and continues the step from there, so the step ends on the user's next line. lldb does this with `target.process.thread.step-avoid-regexp` defaulting to `^std::`; gdb has `skip`. The engine already has both classifiers: `is_std_source_path`/`is_std_symbol` in `session/panics.rs` and `is_dependency_source` in `symbols/lines.rs`; they move to one shared place.
- **Dependencies are not filtered by default** (stepping into `serde` or `rayon` code can be what the user wants). A second level, "std and dependencies", is an option.
- **Control:** a session setting (`Session::set_step_filter`, `ControllerOptions::step_filter`, a controller request), a REPL command `step-filter [off | std | deps]`, the TUI's `:step-filter`, and DAP's `stepIn` uses it too. `stepi` is never filtered.
- **Known limit:** a user closure called *from* std code on the same line (`iter().map(|x| …)`) is skipped together with the std frame. Setting a breakpoint in the closure still works. Stepping "through" std into user callbacks is a later improvement. *Update ([#875](https://github.com/JamalLyons/ferros/issues/875)):* `step` now stops in a closure of the starting function that a skipped call invokes; a named function passed as a callback is still skipped.
- Integration test: `step_targets` (or a new fixture line with `format!`): `step` on a `format!` line lands on the next user line with the filter on, and in `core::fmt` with it off.

### #779: text `expand_value` needs a handle text output never shows

**Recommendation: handles stay a wire detail; add path-based expansion for people.**

- The **TUI never shows handles.** Its tree expands by path internally and re-expands the same paths after every stop (handles expire on resume). This is the main design reason handles must not leak into the human interface.
- The **REPL gains `expand <path> [start [count]]`**: it evaluates the path to a node (`EvaluateNode`, which exists) and prints one page of its children with the same lines `expand_value` prints. `expand numbers` after `locals` works on any stop, with no handle. Front-end only, no engine change.
- `expand_value <handle>` stays for JSON-lines and `ferros rpc` clients, where `children_handle` is in every value. Its `help` text and `cli.md` say that the handle comes from the JSON output and point text users to `expand <path>`.
- Integration test: `expand inventory` prints its four fields; `expand numbers 4 4` prints `[4]`…`[7]`.

---

## 7. Scope tiers

Readiness: **ready** = the controller has what is needed today; **engine** = needs engine or controller work first (with the gap id from section 4).

### Tier 1: first release (MVP, the demo)

| Feature | Readiness |
|---|---|
| `--tui` on `launch` and `attach`, terminal checks, restore on every exit path | ready |
| Driver/UI/input threads, wake-driven redraw, stamped stop snapshot | ready |
| Layout classes (wide, medium, compact, narrow, too small), zoom | ready |
| Source pane: gutter glyphs, current line, cursor, `.` back to stop, minimal in-house Rust token coloring (comments, strings, keywords, numbers, lifetimes; no syntect) | ready |
| Stack pane: inlined marks, folded runtime frames, select frame | ready |
| Threads pane: index, id, top user frame, select thread | ready |
| Variables tree: lazy, paged (200), virtualized, expansion kept by path across stops | ready (E4 improves unavailable styling) |
| Breakpoints pane and gutter: toggle, enable/disable, delete, conditions and logpoints via `B`/`:`, pending→resolved, catch panic `P` | ready (E3 adds a slide preview) |
| Output pane: stdout, stderr `!`, logpoint `◆`, dropped markers, follow/scroll | ready |
| `:` command line with history and completion; Console pane with REPL output | ready |
| Help overlay, per-pane help, key hints line | ready |
| Status bar with accurate state after attach | **engine (E1, #781)** |
| Step into skips std/core/alloc | **engine (E2, #782)** |
| `expand <path>` in the REPL | ready (front end, #779) |
| Mouse, `NO_COLOR`, `--color`, `--ascii` | ready |
| Unit, snapshot, driver and pty tests (T1-T4) | ready |
| User docs: `docs/guide/tui.mdx`, `cli.md` flags, README section | ready |
| VHS tape, demo target, `just demo` | ready |

### Tier 2: next release

| Feature | Readiness |
|---|---|
| Watch expressions (a Watch section in Variables, `:display <path>`, kept across stops) | done (#850) |
| Registers pane (frame registers for caller frames) | done (#854: pane `8` over `ThreadRegisters`/`FrameRegisters`, changed values marked `•`, `x` hex/decimal) |
| Memory pane (hex view at an address or a value's pointer) | done (#855: pane `9`, `:memory <address or path>`, `m` in Variables, reads of the rows on screen, `??` for unreadable rows) |
| Statics/globals section | ready (#851: a `Statics` section in Variables over `StaticNodes`) |
| Images pane | done (#856: pane `0` over `Images` and `ImagesWithDebugInfo`, `dbg` marker, new images marked `•`, `U` shows UUIDs) |
| Stop history (a list of past stops with location and reason; read-only) | done (#852: `H` overlay, front-end memory of at most 1,000 stops) |
| Thread names | ready (#846: `Requester::named_threads`) |
| Per-thread stop reasons when several threads stop together | ready (#847) |
| Config file: the `[tui]` tables of `~/.config/ferros/config.toml` (#974): keymap, theme roles, default layout; top-level `default_ui` | done |
| Open file / go to function (`o`, fuzzy) to set breakpoints before running | done (#858: `o` overlay over `Request::SourceFiles` and `Request::Functions` read at a stop, fuzzy matching of 50,000 entries within a frame, `Enter` shows the choice in Source) |
| Program output ANSI colors | ready (`ansi-to-tui`) |
| TUI as the default for an interactive terminal (`--no-tui` to opt out) | decision (decision 2) |

### Tier 3: later

| Feature | Readiness |
|---|---|
| Disassembly pane and instruction stepping view | **engine done**: `Request::Disassemble` (#866, decoder per ADR 0003); REPL/JSON `disassemble` done (#867); TUI done (#868): Source shows the disassembly for a frame without source and on `D`, `i` moves `▶`, `b` sets an address breakpoint |
| Interactive program stdin through a pty | **done**: `launch --tui --stdin tty`, typed from the Output pane's input mode (#870) over `ferros_macos::PtyCapture` and `Requester::write_input` (#869); the pty is the program's controlling terminal (#978) |
| `ferros tui` with a launch dialog and process picker for attach | **platform**: process listing |
| Watchpoints | done (#874: `W` on a Variables row sets a write watchpoint over `Request::SetWatchpoint` (#873); the Breakpoints pane lists it with `◉` and `x` deletes it; the status bar shows `watchpoint N: <path> old -> new`) |
| Async task view | **Phase 4** |
| Step through std into user closures | **engine** (follow-up to E2) |

---

## 8. The demo

### Target

**Recommendation: a small purpose-built program, `tools/demo/` ("shipyard": price a batch of orders), not the dx-walkthrough demo.** The dx-walkthrough demo is a test kit: every interesting line carries a visible `// BP-…: …` comment that would sit in the middle of the GIF, its names (`dx_demo::Mode`, `accumulate`) explain nothing, and it has no rayon. A demo program written to be read on screen does better, and the walkthrough kit stays as it is.

Shipyard (about 200 lines, plus a plugin dylib):

- `Order { id: u32, customer: Customer, items: Vec<Item>, notes: Option<String> }`, `Item { sku: String, qty: i32, unit: Money }`, `enum Customer { Retail, Wholesale { tier: u8 } }`, a `HashMap<String, Money>` price table.
- `price_all` uses rayon `par_iter().map(price_order).sum()` (rayon is the one dependency; the demo builds with network once, then offline).
- `apply_discount` is `#[inline(always)]`, so a stop in it is an inlined frame.
- A tax-rules plugin loaded with `dlopen` (`libshipyard_tax.dylib`).
- Order 1042 has a negative quantity and `assert!(qty > 0, …)` panics on it.
- Lines worth breaking on are found by function name in the tape (`price_order`, `apply_discount`, `shipyard_tax::rate_for`), plus at most two `file:line` breakpoints whose line numbers a small script fills into the tape from short comment markers, so nothing in the tape hard-codes a line.

### Storyboard (about 45 seconds, 120×34 terminal)

| Time | On screen | Shows |
|---|---|---|
| 0-3 s | `$ ferros launch --tui target/debug/shipyard -- orders.csv`; the TUI opens: `■ STOPPED at entry`, Source on `main` | It starts instantly, looks finished |
| 3-9 s | `:b price_order` ⏎ (● appears in gutter and list), `c`; stops in a rayon worker; Threads lists 8 workers, the stopped one marked | Breakpoints, threads |
| 9-15 s | Variables: `▸ order` ⏎ → `customer: Wholesale { tier: 2 }`, `items: Vec<Item> len 3`, ⏎ on `items[0]` → `sku: "BOLT-M6"`, `notes: None` | **Rust-aware values** (enums with data, `Option`, `String`, `Vec`) |
| 15-21 s | `n`, `n`, `s` onto a `format!`-heavy line goes straight into `apply_discount`, Stack shows `[inlined]`; `f` back | **Step filter**, **inlined frames** |
| 21-29 s | `B` on the total line → `:break pricing.rs:31 if total > 5000` and a logpoint `log "order {order.id} total={total}"`; `x` the first breakpoint, `c`; Output streams `◆ order 1001 total=420` lines, stops at the first big order with `◐` hit count shown | **Conditional breakpoints and logpoints**, editing while running |
| 29-34 s | `n` over `par_iter().sum()` returns without hanging | **Stepping over rayon code** |
| 34-39 s | Breakpoints list shows `◌ shipyard_tax::rate_for pending`; `c`; message `breakpoint 4 resolved in libshipyard_tax.dylib`; stops in the plugin | **Breakpoints in a dlopen'ed library** |
| 39-45 s | `P` (catch panic on), `c`; `■ PANIC` strip: `order 1042: quantity must be positive, got -3`; `u` to `price_order`; `items[2].qty = -3` highlighted; `q`; shell prompt, clean | **Break on panic**, clean exit |

### Recording

**VHS** ([repo](https://github.com/charmbracelet/vhs)): v2.0.0 (2026-12-04) renders the terminal itself and needs only `ffmpeg` (`brew install vhs`), so the old ttyd/Chrome problems on macOS are gone ([release](https://github.com/charmbracelet/vhs/releases/tag/v2.0.0)). The tape lives at `tools/demo/demo.tape` and uses `Require ferros`, fixed `Set Width/Height/FontSize/Theme`, `Hide`/`Show` around the build and signing, and `Wait /STOPPED/` (screen regex) between steps instead of sleeps, so timing does not depend on machine speed. It writes `demo.gif` (README), `demo.webm` (website) and a `.txt` golden of the final screen. `just demo` builds shipyard, signs ferros, renders the tape, and checks that `pgrep -fl shipyard` is empty afterwards. It runs on a Mac before each release (the debugger entitlement makes headless CI recording possible only on a macOS runner; `vhs-action` v3 exists if wanted later). asciinema 3 + agg is the fallback for ad-hoc recordings, but a recording is not reproducible, so it is not the release path.

---

## 9. Risks and open questions

Ordered by how much the answer changes the plan.

| # | Risk or question | Recommended answer |
|---|---|---|
| R1 | **Placement:** inside `ferros` vs a revived `ferros-ui` crate (changes the boundary lints, ADR 0002 scope, every task's paths) | Inside `crates/ferros/src/tui/`; delete `crates/ferros-ui` (decision 1) |
| R2 | **Engine work ahead of the TUI** (#781, #782, E3, E4) delays the first visible TUI PR | Land E1 (#781) and E2 (#782) first, in parallel with the TUI skeleton, which needs neither; E3 and E4 are small and can land any time before the panes that use them |
| R3 | **Step filter semantics** might surprise users who want to see std code, and skips user closures called from std | Default on for std/core/alloc only; `step-filter off` and `stepi` are the escape hatches; document the closure limit (decision 4) |
| R4 | **pty tests flake** (timing, terminal size, glyph widths) | `vt100` screen grid, fixed 120×34, region assertions with generous timeouts, no whole-screen snapshots in T4; whole-screen snapshots only in T2 with fake data |
| R5 | **Breakpoint edits during a long step** are refused under `StepEditPolicy::Reject` | Keep Reject (same as `ferros rpc`); the message line says "a step is running: Ctrl-C to stop it, then edit". `Hold` would block the driver and queue every other command behind the edit |
| R6 | **Terminal and tmux differences** (F-keys, Shift-F11, mouse, Unicode width) | Letter keys primary, F-keys optional; `--ascii` fallback; a manual matrix (Terminal.app, iTerm2, Ghostty, kitty, WezTerm, Alacritty, VS Code terminal, tmux 3.x) in a TUI section of the dx-walkthrough checklist |
| R7 | **Stop snapshot cost** on large programs (huge locals, hundreds of threads) makes stepping feel slow | Snapshot only what is visible: frame 0 nodes (top level), visible thread rows, stack limit 64 with "more" row; budgets in section 5 checked in T3 |
| R8 | **Source newer than the binary** shows wrong lines | Compare the file's mtime with the image that holds the frame (main executable or library); show "source is newer than the binary" on the Source bottom border, which a tab strip keeps |
| R9 | **Dependency weight** in the `ferros` binary (ratatui 0.30.2, crossterm 0.29.0, vt100 dev-only, insta dev-only) | Accept; measure release size in the skeleton PR; `cargo deny` must pass |
| R10 | **Default UI** (`--tui` flag vs default on a terminal) | Flag in the first release; default in the next, after a TUI walkthrough (decision 2) |

---

## Proposed epic outline

The outline the epics were planned from; the epics under [Epics](#epics) are the source of truth for tasks and order.

1. **E1 #781** controller `at_entry` for attach, text `stopped by attach`, protocol `ownership` (engine; integration test).
2. **E2 #782** step filter in `ferros-core` + controller option + REPL `step-filter` + DAP (engine; integration test).
3. **#779** REPL `expand <path>`; `expand_value` help and `cli.md` (front end; integration test).
4. **E4** `ValueNode::unavailable` (engine; integration test).
5. **E3** `Request::ResolveLocation` (engine; integration test).
6. **TUI skeleton:** delete `crates/ferros-ui`, add `crates/ferros/src/tui/`, `--tui` flag, three-thread loop, terminal restore paths, too-small screen, help overlay; T4 harness with `vt100` and the restore tests.
7. **Stop snapshot and Source/Stack/Threads panes** (blocked by 6).
8. **Variables tree** (blocked by 7; uses 4 when present).
9. **Breakpoints pane and gutter, catch panic** (blocked by 7; uses 5 when present).
10. **Output and Console panes, `:` command line** (blocked by 6).
11. **Layout classes, zoom, mouse, color/ASCII options** (blocked by 7-10).
12. **Docs:** `docs/guide/tui.mdx`, `cli.md`, README, architecture.md crate table (blocked by 11; docs last).
13. **Demo:** `tools/demo/` shipyard, `demo.tape`, `just demo`, README GIF (#15, #364) (blocked by 11, 2).
14. **TUI walkthrough:** a TUI section in `tools/dx-walkthrough/CHECKLIST.md`, run on the terminal matrix (blocked by 12, 13).

---

## Decisions

Accepted by the owner on 2026-12-10, each as recommended:


1. **Where the TUI lives:** `crates/ferros/src/tui/` inside the `ferros` binary, reusing the REPL command layer; delete the parked `crates/ferros-ui`.
2. **How it starts:** `ferros launch --tui` / `ferros attach --tui` in the first release; make it the default on an interactive terminal (with `--no-tui`) in the next release, after a TUI walkthrough.
3. **#781 and #782 land before the TUI:** yes, both, in parallel with the TUI skeleton (which needs neither).
4. **Step filter default and scope (#782):** on by default for std/core/alloc only, not dependencies; `step-filter off|std|deps` to change it; `stepi` never filtered.
5. **#779:** handles stay a JSON detail; add REPL `expand <path>`; the TUI expands by path and never shows handles.
6. **Demo target:** a new purpose-built `tools/demo/` program ("shipyard", with rayon and a dlopen'ed plugin) for the GIF; keep the dx-walkthrough demo as the test kit.
7. **First-release scope:** Tier 1 as listed (seven panes, `:` line, help, mouse, tests, docs, demo); registers, memory, watch, stop history, thread names and config wait for Tier 2.
8. **Mouse on by default:** yes, with `--no-mouse` and `:mouse off`.
9. **The TUI MVP unblocks the Homebrew tap (#756):** yes, the tap ships with the first release that has `--tui`.

## Epics

Filed on 2026-12-10 with blocked-by dependencies giving the unlock order. Each task carries an `easy` or `hard` label for model routing.

- [#803](https://github.com/JamalLyons/ferros/issues/803) **First release** (Tier 1): 41 tasks plus prerequisites #779, #781 and #782. Ends with owner sign-off #844, which unblocks the Homebrew tap #756.
- [#845](https://github.com/JamalLyons/ferros/issues/845) **Second release** (Tier 2): 18 tasks, starting after #844. Includes making the TUI the default UI.
- [#864](https://github.com/JamalLyons/ferros/issues/864) **Third release** (Tier 3): 13 tasks, starting after the second-release sign-off #863.
