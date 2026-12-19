# dx-walkthrough

A reusable kit for walking through ferros as a user would, before a release or after a batch of engine and front-end changes: install, REPL, `--json`, JSON-lines, `ferros rpc`, `ferros dap` in Zed, VS Code and nvim-dap, the `ferros-sdk` embedder path, and the terminal UI (`--tui`) across a terminal matrix. First used by epic [#758](https://github.com/JamalLyons/ferros/issues/758) (Phase 3.6); the TUI section serves epic [#803](https://github.com/JamalLyons/ferros/issues/803) (criteria C4 and C12). It replaces the Zed-only smoke test that lived in `tools/zed-e2e/`. It is a manual tool, not a CI gate: the editor parts take over the keyboard and need a logged-in GUI session.

The walker follows only the published docs. A failure, a confusing step, or a shipped feature the docs do not cover becomes an issue with a reproduction.

## Files

| File | What it is |
|---|---|
| [`CHECKLIST.md`](CHECKLIST.md) | Numbered checks per surface, each naming the doc it follows, the demo marker it uses and the expected result, with empty Result and Issue columns. Section 10 covers the TUI: workflows U1-U8 and a terminal matrix. Section 11 covers Phase 4 async debugging on Tokio 1.x (A1-A9). Ends with a coverage map of the epic criteria and Phase 3.5 features. |
| [`demo/`](demo/README.md) | Standalone Cargo project to debug (own `[workspace]`, no dependencies, no ferros crates): a panic path behind `--panic`, a linked shared library, a library loaded with `dlopen`, an `#[inline(always)]` helper, `std::thread::scope` workers, a struct, `Vec` and `HashMap`, a static, and a `--loop SECS` mode for attach. `// BP-<NAME>` comments mark the lines to break on. |
| [`async-demo/`](async-demo/README.md) | Standalone Tokio 1.x Cargo project (own `[workspace]`, no ferros crates) for section 11: two parked tasks in a two-deep async chain, a running task stop, a pending oneshot `.await` for await-aware `next`, and an awaited `async fn` for await-aware `finish`. `// BP-ASYNC-<NAME>` comments mark the lines to break on. |
| `drive.swift` | GUI driver for any app by bundle id: `activate`, `key <combo>`, `type <text>` (paste), `text <text>` (typed keys), `click <x> <y> [mods]`, `drag <x1> <y1> <x2> <y2> [mods]`, `scroll <x> <y> <lines>`, `resize <w> <h>`, `shot <png>`, `wid`, `running`. AppKit and CoreGraphics only. |
| [`ferros-logged`](ferros-logged) | DAP logging shim for any editor. Set it as the adapter binary with `args: ["dap"]`; it tees each session into `<stamp>-<pid>.{in,out,err}`. |
| `results/` | Per-run output: `results/<YYYY-MM-DD>-<surface>.md` summaries are tracked; screenshots, DAP logs and traces under it are git-ignored. |

## Setup

1. **Permissions** (owner task [#759](https://github.com/JamalLyons/ferros/issues/759)). Only the GUI parts need them. In System Settings → Privacy & Security, grant the terminal app that runs `dx-drive` (Terminal, iTerm, Ghostty, or the agent host app):
   - **Accessibility**, to send keystrokes and clicks (`key`, `type`, `click`).
   - **Screen & System Audio Recording**, to capture windows (`shot`). `wid` and `running` need neither.

   macOS asks for each the first time it is used, and the app may need a restart to pick the grant up. To revoke after a walkthrough, untick (or remove with `−`) the app in both lists. A rebuilt `target/dx-drive` does not need its own entry: the permission belongs to the terminal app that runs it. If `shot` writes nothing or `key` does nothing, check both lists first; `tccutil reset Accessibility <app-bundle-id>` and `tccutil reset ScreenCapture <app-bundle-id>` clear a stale grant so macOS asks again.

2. **A signed ferros.** Follow the docs being walked: `just install` puts a signed release build at `~/.cargo/bin/ferros` ([installation](../../docs/guide/installation.mdx)). A debug build needs `just sign-debugger target/debug/ferros` after every rebuild.

3. **Build the demos and the driver**, from the repository root:
   ```sh
   cargo build --manifest-path tools/dx-walkthrough/demo/Cargo.toml
   cargo build --manifest-path tools/dx-walkthrough/async-demo/Cargo.toml
   swiftc -O tools/dx-walkthrough/drive.swift -o target/dx-drive
   ```
   Both demos are outside the ferros workspace (the root `Cargo.toml` lists members explicitly), so each has its own `target/` and `Cargo.lock`, both git-ignored.

4. **DAP logs.** Point the editor's adapter binary at `tools/dx-walkthrough/ferros-logged` (absolute path) instead of `ferros`, with `args: ["dap"]`. It tees each session into `<stamp>-<pid>.{in,out,err}`. Keep this run's logs with the results:
   ```sh
   FERROS_BIN=$HOME/.cargo/bin/ferros FERROS_DAP_LOG_DIR=$PWD/tools/dx-walkthrough/results/dap-logs zed tools/dx-walkthrough/demo
   ```
   An editor starts the shim itself, so set both variables where the editor inherits them (launch the editor from that shell, e.g. `zed tools/dx-walkthrough/demo`), or leave them unset: the shim then runs `target/debug/ferros` (sign it first) and writes to `tools/dx-walkthrough/dap-logs/` (git-ignored).

5. **CLI traces.** `FERROS_RECORD_TRACE=<path>` on any `ferros` command records the backend trace as JSONL for offline replay ([cli.md](../../docs/guide/cli.md#environment-variables)). Put them under `results/`, e.g. `FERROS_RECORD_TRACE=tools/dx-walkthrough/results/r11-panic.jsonl ferros launch ...`.

## Driving an app

```sh
D=target/dx-drive
$D --app dev.zed.Zed running          # pid, or "not running" (exit 1); never launches the app
$D --app dev.zed.Zed wid              # the app's frontmost on-screen window id, or "none" (exit 1)
mkdir -p tools/dx-walkthrough/results/shots
$D --app dev.zed.Zed shot tools/dx-walkthrough/results/shots/zed-launch.png
DX_APP=com.microsoft.VSCode $D key f5
$D type "Ferros: Launch"              # pasted through the clipboard, which is then restored
$D click 120 340                      # window points: screenshot pixels / display scale
```

The target is `--app <bundle-id>`, else `$DX_APP`, else `dev.zed.Zed`. When several instances of one app run (a second Ghostty from `open -na Ghostty.app` beside one you must not type into), `DX_PID=<pid>` picks that process. `key` takes a key name, not a character: `key H` sends `h`, so send `shift+h` for `H`, and `text ":"` for `:`. `key`, `type` and `click` activate the app first; `activate` never launches it, so open the app with the right project yourself. Exit status: 0 success, 1 runtime failure (app not running, no window, capture failed), 2 usage.

| Editor | Bundle id | Notes |
|---|---|---|
| Zed | `dev.zed.Zed` | Keys and quirks in [Driving Zed](#driving-zed). Drops synthetic unicode keys, hence `type` pastes. `dx-drive` has no `palette`: use `key cmd+shift+p`, `type <command>`, `key enter`. |
| VS Code | `com.microsoft.VSCode` | Installed for #762 (W3). Default debug keys: F5 continue/start, F9 toggle breakpoint, F10 over, F11 into, Shift+F11 out, F6 pause, Shift+F5 stop, Cmd+Shift+D Run and Debug view, Cmd+Shift+Y Debug Console. |
| Neovim (nvim-dap) | n/a | Runs in a terminal: drive it with `:lua require("dap")...` commands, not `dx-drive`. |

### Driving Zed

Zed draws its UI on the GPU and exposes almost no accessibility tree, so drive it with keys and use clicks only where no key exists. There is no Zed key for the Console, Variables and Breakpoints tabs or for Detach: find their position in a screenshot and pass it to `click`. Use Zed's debugger keys for stepping, not the command palette: Zed 1.31 panicked once in `command_palette.rs:738` (index out of bounds) while a debug session was ending.

| Action | Key (Zed 1.31 default) |
|---|---|
| Start (pick a config) | `f4`, then `type "<config name>"`, then `enter` |
| Toggle breakpoint at cursor | `f9` |
| Go to line | `ctrl+g`, `type "29"`, `enter` |
| Continue | `f5` |
| Step over | `f10` |
| Step into | `ctrl+f11` |
| Step out | `shift+f11` |
| Pause | `f6` |
| Stop | `shift+f5` |
| Clear all breakpoints | `key cmd+shift+p`, `type "debugger: clear all breakpoints"`, `key enter` |

### Editor smoke checklist

The 17 checks each editor section of [`CHECKLIST.md`](CHECKLIST.md) runs (Z1-Z17, V1-V17, N1-N17), first run in Zed 1.31.0 on 2026-12-06 (epic [#362](https://github.com/JamalLyons/ferros/issues/362#issuecomment-7465750467)):

1. Launch.
2. Line breakpoint set before launch.
3. Locals.
4. Expand a `Vec`.
5. Hover a value.
6. Step into.
7. Step out.
8. Step over.
9. Continue.
10. Breakpoint added while running.
11. `Vec` length at that stop matches the loop counter.
12. Function breakpoint (Zed 1.31 has no UI to add one).
13. stdout and stderr in the Console.
14. Pause.
15. Stop leaves no process behind.
16. Attach by pid, breakpoint, detach.
17. Console evaluate.

## Walking the TUI

Section 10 of the checklist runs workflows U1-U8 from [docs/guide/tui.mdx](../../docs/guide/tui.mdx) in one terminal, then checks M1-M11 in each terminal of the matrix: Terminal.app, iTerm2, Ghostty, kitty, WezTerm, Alacritty, the VS Code integrated terminal, and tmux 3.x inside two of them. Install the ones missing with Homebrew (`brew install --cask iterm2 ghostty kitty wezterm`, `brew install tmux`). The Alacritty cask is disabled (it fails Gatekeeper, `brew info --cask alacritty`): install it from [alacritty.org](https://alacritty.org) or mark its column `n/a` with that reason. Type the keys by hand, or drive them with `dx-drive key`/`text`, which post HID-level events that the terminal encodes as it does a real keystroke (the #933 run did this; check the sequences with `cat -v` first). Never use `tmux send-keys` for M1, M2 or M10: it skips the terminal's own encoding. Set `DX_WID` to the terminal window's id (`dx-drive wid`): every event then checks that window is still in front and stops otherwise, so a closed window or a stray keypress cannot send typed text to another app. macOS binds `F11` to Show Desktop; record that, then turn it off (System Settings → Keyboard → Keyboard Shortcuts → Mission Control) for the run. `dx-drive shot` still captures a terminal window for the results, by bundle id:

| Terminal | Bundle id |
|---|---|
| Terminal.app | `com.apple.Terminal` |
| iTerm2 | `com.googlecode.iterm2` |
| Ghostty | `com.mitchellh.ghostty` |
| kitty | `net.kovidgoyal.kitty` |
| WezTerm | `com.github.wez.wezterm` |
| Alacritty | `org.alacritty` |
| VS Code terminal | `com.microsoft.VSCode` |

Record the result per terminal in the matrix grid of the run file (`results/<YYYY-MM-DD>-tui.md`), with each terminal's version, and post it on #803 for the owner's sign-off (check T1).

**Rules.** Don't use the Mac while the driver runs: synthetic input goes to whatever has focus, and a keystroke from you lands in the editor. Never run two GUI-driving tasks at once (no parallel agents driving editors); keep them serial. Check every step with a `shot` before the next key.

## Recording results

1. From the repository root, `mkdir -p tools/dx-walkthrough/results` and copy `CHECKLIST.md` to `tools/dx-walkthrough/results/<YYYY-MM-DD>-<surface>.md` (one file per surface or per run) and fill Result and Issue there; the template stays clean.
2. Save evidence next to it: `results/shots/<check>.png`, `results/dap-logs/`, `results/*.jsonl` traces. These are git-ignored; attach the ones an issue needs to that issue.
3. After every session, `pgrep -fl dx-demo` must print nothing. Kill a leftover by its pid. `just kill-fixtures` cleans this worktree's test fixtures after an interrupted `just test-integration`; never `pkill -f ferros-fixture-`, which kills other worktrees' fixtures.
4. Post the summary on the epic and link each filed issue from its row.
