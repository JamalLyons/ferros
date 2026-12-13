# TUI walkthrough, second release (epic #845 C9, issue 861)

- Date: 2026-12-13
- Ferros commit: `18dd5eff` (trunk, after #860) plus this branch's fixes (F6, F9), branch `t3/complete-issue-861`
- macOS: 27.2.1, arm64. Rust: pinned toolchain 1.100.0. `ferros --version`: `ferros 0.1.0-alpha.0` (`just install`, `~/.cargo/bin/ferros`)
- Demo: `tools/dx-walkthrough/demo`, rebuilt with this branch's additions: named scoped workers (`dx-worker-0`..`3`) for U17 and `--ansi` for U20/M13. Markers on this commit: `BP-VALUES` `main.rs:227`, `BP-STEP-CALL` `main.rs:233`, `BP-LOG` `main.rs:119`, `BP-TICK` `main.rs:180`, `BP-WORKER` `main.rs:99`, `BP-PLUGIN` `plugin.rs:8`.
- Config checks ran under `XDG_CONFIG_HOME=/tmp/dxw/xdg…`; `~/.config/ferros` was never written (it does not exist on this Mac).
- How it was driven:
  - **tmux 3.8a, detached** (agent): every U check, M5, M6, M8, M9, M10, M11 and the U1-U10 regression. Keys with `tmux send-keys`, screens with `tmux capture-pane` (`-e` for SGR).
  - **GUI terminals** (owner approved driving the Mac): `target/dx-drive` HID events and window captures, one terminal at a time, each a fresh window of its own. The owner's Ghostty window running 9router was never sent input: a second Ghostty instance (`open -na Ghostty.app`) was driven through the new `DX_PID` selector (this branch). Ghostty ran in the owner's dark theme and in Catppuccin Latte (`--theme`), the others in their defaults.

## Summary

| Surface | pass | fail | confusing | n/a |
|---|---|---|---|---|
| Second-release workflows U11-U20 (tmux) | 8 | 2 (U14, U16) | 0 | 0 |
| First-release workflows U1-U10, regression (tmux) | 10 | 0 | 0 | 0 |
| Matrix M12-M14, six GUI terminals and tmux | 18 | 3 (M12 in WezTerm, VS Code and tmux: F9, fixed) | 0 | 4 (Alacritty column, tmux M13) |

- **#845 C1-C7** met as walked, with the findings below; C8 (TUI as default) is #862, not shipped, not walked.
- **#845 C9**: walkthrough done; owner sign-off is #863, now blocked by #958-#964.

## Findings

| # | What | Fix |
|---|---|---|
| F1 | Program output written while `--tui -c` lines run is lost: `-c 'break …' -c c` stops with Output `(no output yet)`; `-c continue` to the end shows none of it. The REPL writes it to the startup lines' sink. | #958 (hard). The driver test `output_written_during_the_startup_lines_is_shown` is added `#[ignore]`d under #958 and fails today. |
| F2 | A `-c` line that runs the program to its end leaves the status bar as ` ferros    □ EXITED  code 0` (no name, pid, `launched`) and Breakpoints empty. | #959 |
| F3 | `m` / `:memory <path>` refuse `Vec` and `String` (`it is not a pointer, a reference or a slice`): matches the docs, but a user's first try. | #960 (enhancement) |
| F4 | `m` on a `Statics` row (`dx_demo::BANNER`, `&str`) does nothing and says nothing. | #961 |
| F5 | Stop history (`H`) prints absolute paths; `:line` is cut off at 120 columns (and at 160 in Ghostty). | #962 |
| F6 | `--ascii` still drew `·` in the Images footer (`84 images · 2 dbg`), the Registers caller footer (`frame 1 · hex`) and Source's `program running` / `source is newer` details. | Fixed here: those use `Glyphs::separator` (`-` in ASCII). The images test now asserts the screen is ASCII and fails without the fix. |
| F7 | Memory's address is not on screen while Memory sits in a tab group (only zoomed: `[9 Memory] 0x8 · zoomed`); tui.mdx says the title names it. | #963 |
| F8 | Closing the terminal (window closed, `tmux kill-server`) leaves ferros spinning at 100% CPU in `crossterm::event::poll`, ignoring `SIGTERM`, with the program still stopped under it. Found when a Ghostty window was closed with ferros still running. | #964 (hard) |
| F9 | Memory with 8-byte rows (a narrow pane) starting mid-row (`:memory 0x8`): after a step the bottom row kept its address and no bytes (WezTerm, VS Code; tmux at 160×44-50). `rows_on_screen` sized the 16-byte reads from the shown bytes, not from the aligned start. | Fixed here; `tui::panes::memory::tests::a_narrow_view_that_starts_mid_row_reads_every_row_on_screen` fails without it. |

Notes that are not findings:

- The `o` picker has no entry for `dx_demo::scale`: it is `#[inline(always)]` with no out-of-line copy, so it has no function symbol. Typing `scale` lists fuzzy matches from std instead.
- Once, in Ghostty, a `Ctrl-G` sent about two seconds after start (while the `-c` line was still running) left the screen at `at entry` with the pending breakpoint's hits at `1`; the next `Ctrl-G` showed the plugin stop with hits `2`. Not reproduced in three more tries (tmux and Ghostty). Watch for it in #958's work, which changes the startup path.
- `:config path` and `:mouse` answer in Console only; the message line stays empty.
- With `U` on, the Images pane's scroll position keeps the image index, so the view jumps when rows double in height. Not a defect.

## Second-release workflows (tmux 3.8a, 120×34)

`T` is `ferros launch --tui $BIN`.

| # | Result | Notes | Issue |
|---|---|---|---|
| U11 | pass | Watch section above Locals: `inventory.slots  12`, `▸ inventory` (added with `w`), `nope.x  no variable 'nope.x' in this frame` dimmed (`SGR 2`). Kept after `n` and after `r`, `y`, `c`. `:watch` in Console: `1: inventory.slots = 12`, `2: inventory = …`, `3: nope.x = no variable …`. `:unwatch 3` removes it. | |
| U12 | pass | `▾ Statics  1 static` → `dx_demo::BANNER  "dx-demo"`, type line `&str`. | |
| U13 | pass | `8`: `pc sp fp lr cpsr x0..` in hex, footer `hex`. After `n`: `•` on `pc`, `lr`, `cpsr`, `x0`, `x1`. `x`: decimal, footer `dec`. `u`: frame 1 (`call_once`), `x19`.. recovered, footer `frame 1 · dec`. | |
| U14 | fail | `:memory <sp>` and `:memory 0x8` focus Memory (16 bytes a row, `??` unmapped); `j`, `Home`, `g` (`:memory ` typed) work. `m` on `numbers`/`inventory.owner` refused (F3); `m` on `BANNER` silent (F4); address not shown in the tab group (F7). | #960, #961, #963 |
| U15 | pass | `dbg` on dx-demo and `libdx_shared.dylib`, footer `84 images · 2 dbg`; at the plugin stop `• dbg … libdx_plugin.dylib`, `85 images · 3 dbg`, message `breakpoint 2 resolved in libdx_plugin.dylib`; `U` shows UUIDs, footer `· uuid`. | |
| U16 | fail | `H` lists every stop (entry, breakpoints, steps, relaunch's entry) with time and reason; `Enter` shows the line in Source. `file:line` is cut (F5). | #962 |
| U17 | pass | Threads: `0 tid … main`, `1 … dx-worker-0  ● bp 1 main.rs…`, `2 … dx-worker-1  ● bp 1`, `3 … dx-worker-2  ● bp 1`, `4 … thread_start` (not yet named). | |
| U18 | pass | Compact layout, `mouse_any_flag` 0, hints `Ctrl-G continue  N/F10 next`; `Ctrl-G` continued, `N` stepped 227→228, `n` did nothing; current line `38;5;4` (blue), `error:` `38;5;9` (light red). `:config path` → `/tmp/dxw/xdg/ferros/tui.toml`. Conflict: `error: config …: keys: j is bound to both step_over and 'move' in Source, Variables, Stack, …`, layout unchanged; fixed file: `config: reloaded …`, medium layout, hints `N next`. Broken file at start: first error on the message line; after quit stderr lists `unknown key 'bogus'` and `theme.error: unknown color 'purple'`. Relative `XDG_CONFIG_HOME=xdg`: `:config path` → `~/.config/ferros/tui.toml`. | |
| U19 | pass | `o`, `describe`: first row `fn dx_demo::describe  src/main.rs:79`; `Enter`: Source `›  79`; `b`: `breakpoint 1 at line 79`; `c`: `breakpoint 1 … dx_demo::describe`. | |
| U20 | pass | `38;5;1/2/4/13` for red, green, blue, bright magenta; `1`, `2`, `3`, `4` for bold, dim, italic, underline; RGB/256/background/blink dropped; clear, title, link, bell stripped; `100%`; `! … stderr yellow` (the program's `33`). `:output colors off`: plain; `:output colors` → `output colors: off`. With `-c continue` the output was missing (F1, F2). | #958, #959 |

## First-release workflows, regression (tmux 3.8a)

| # | Result | Notes |
|---|---|---|
| U1 | pass | Entry stop, `:break main.rs:227`, `c`, Variables, `n` as in the 2026-12-12 run. |
| U2 | pass | `attach --tui`: `attached`; `:break main.rs:180` while running stops in `run_loop`; `q`, `y`: `detached from process <pid>`, process left `SN`. |
| U3 | pass | `P`, `c`: `panic`, `#5 dx_demo::explode`, `catch panic: on`, `panicked` strip; `u` `#6 main`, `d` back. |
| U4 | pass | 7 `◆ log` lines then `breakpoint 2` at `step` 7; `c` to exit, last `step=9 running=90`. |
| U5 | pass | See U17. |
| U6 | pass | `◌ … pending:` then resolved at the plugin stop. |
| U7 | pass | `r`, `y` relaunches; breakpoints and watches kept. |
| U8 | pass | `:print numbers[3]` `= 4`, `:globals dx_demo`, `:nope` error, `Up` recalls `:nope`, `Tab` completes `:break`; history file has the lines. |
| U9 | pass | `< /dev/null`: `error: --tui needs a terminal: …`, exit 1. |
| U10 | pass | `pgrep -fl dx-demo` empty after the tmux runs (after the #964 leftovers were killed by pid). |

tmux matrix: M5 (every captured line ≤ 120 cells with Registers, Images, history, picker and Memory zoomed on screen), M6 (no non-ASCII cell after F6), M9 (wide 160×40 puts Registers with Stack, Images with Threads, Memory with Output; compact and narrow add all three to the one group; 50×12 `terminal too small`), M10 (`Ctrl-Z`, `jobs` `suspended (signal)`, `fg` redraws) and M11 (`press q to quit`, `quit ferros?`, `killed process <pid>`) pass.

## Terminal matrix, second release

M1-M11 are the 2026-12-12 results (`2026-12-12-tui.md`, #933) except where a cell says otherwise; this run re-checked M1 (`F5`, `F10`) in Ghostty and added M12-M14. M12 and M14 ran at about 160×40 (iTerm2 at about 160×34).

| Terminal | M12 | M13 | M14 | Issue |
|---|---|---|---|---|
| Ghostty 1.4.0 (second instance; Frappé and Catppuccin Latte) | pass; F5 (history path) seen here too | pass, dark and light: program colors, dimmed watch error, `•` on changed registers and images readable | pass: `Ctrl-G` continued; click on `8 Registers` focused it; `F5`, `F10` (M1 recheck) | #962 |
| Terminal.app 2.15 (Clear Dark) | pass | pass (dark) | pass (`Ctrl-G`) | |
| iTerm2 3.7.10 (default) | pass | pass (dark) | pass (`Ctrl-G`) | |
| kitty 0.51.1 (default) | pass | pass (dark) | pass (`Ctrl-G`) | |
| WezTerm 20240203 (default) | fail, fixed: Memory's bottom row address only (F9) | pass (dark) | pass (`Ctrl-G`) | F9 |
| VS Code 1.150.0 terminal (panel maximized) | fail, fixed: as WezTerm (F9) | pass (dark) | pass: `Ctrl-G` reached ferros, not VS Code's Go to Line; `c` instead of `F5` (VS Code's) | F9 |
| Alacritty | n/a | n/a | n/a | not installed (cask disabled, as in #933) |
| tmux 3.8a, detached | pass after F9 (160×44-50 reproduced it) | n/a (no profile) | pass (`Ctrl-G` in U18) | F9 |
| Any terminal, window closed under a running TUI | fail: ferros spins, program left stopped | | | #964 |

Light profiles were walked in Ghostty only (Catppuccin Latte); the other terminals' light-mode results for the first-release roles are #933's, after #936.

## Sign-off

| # | Result | Notes | Issue |
|---|---|---|---|
| T2 | pending | Walkthrough done. Waits on #958-#964 (blocking #863), then the owner signs off on #863. | #863 |
