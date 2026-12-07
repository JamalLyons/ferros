# zed-e2e

Manual end-to-end smoke test of `ferros dap` in Zed's own debugger UI. A script drives Zed with synthetic keystrokes and screenshots, and a shim records every DAP message. This is not a CI gate: it takes over the keyboard, needs a logged-in GUI session, and depends on Zed's keybindings. The deterministic part, Zed's request shapes, is pinned by `crates/ferros-tests/tests/native/dap_zed.rs`.

First run: 2026-12-06, Zed 1.31.0. Results are on epic [#362](https://github.com/JamalLyons/ferros/issues/362#issuecomment-7465750467).

## Files

| File | What it is |
|---|---|
| `zedctl.swift` | Driver: `activate`, `key <combo>`, `type <text>`, `palette <command>`, `click <x> <y>`, `shot <png>`, `wid`. AppKit and CoreGraphics only. |
| `snap` | `snap <name>` saves the Zed window to `shots/<name>.png`, plus a 1400 px copy at `/tmp/snap.png` for reading. |
| `ferros-logged` | DAP logging shim. Set it as the adapter binary; it tees traffic into `dap-logs/<stamp>-<pid>.{in,out,err}`. Works with any editor. |
| `smoke/` | Standalone Cargo project to debug: locals, a `Vec`, a struct, a call to step into, and a 60 s loop printing to stdout and stderr. `BP-*` comments mark the lines to break on. `.zed/debug.json` has launch and attach configs. |

## Setup

1. Build and sign ferros from the repository root. A rebuild drops the entitlement from `target/debug/ferros`, so sign it again before this smoke test. `FERROS_BIN` can point the shim at the stable binary from `just install` (`~/.cargo/bin/ferros`) instead.
   ```sh
   cargo build -p ferros && just sign-debugger target/debug/ferros
   ```
2. Build the smoke program and the driver:
   ```sh
   cd tools/zed-e2e
   (cd smoke && cargo build)
   mkdir -p .build && swiftc -O zedctl.swift -o .build/zedctl
   ```
3. Point Zed's CodeLLDB adapter at the shim for this project only. Create `smoke/.zed/settings.json`, which is git-ignored, with the absolute path:
   ```json
   { "dap": { "CodeLLDB": { "binary": "/abs/path/to/tools/zed-e2e/ferros-logged", "args": ["dap"] } } }
   ```
4. Grant the terminal app that runs `zedctl` these two permissions under System Settings → Privacy & Security:
   - **Accessibility**, to send keystrokes.
   - **Screen & System Audio Recording**, to take screenshots.
5. Open the project with `zed tools/zed-e2e/smoke`. Don't use the Mac while the driver runs.

## Driving Zed

Zed draws its UI on the GPU and exposes almost no accessibility tree, so drive it with keys and use clicks only where no key exists.

- **Typing.** Zed drops synthetic unicode key events, so `type` pastes through the clipboard and then restores what was there.
- **Step commands.** Use Zed's debugger keys, not the command palette. Zed 1.31 panicked once in `command_palette.rs:738` (index out of bounds) while a debug session was ending.

| Action | Key (Zed 1.31 default) |
|---|---|
| Start (pick a config) | `f4`, then `type "Ferros: Launch smoke"`, then `enter` |
| Toggle breakpoint at cursor | `f9` |
| Go to line | `ctrl+g`, `type "29"`, `enter` |
| Continue | `f5` |
| Step over | `f10` |
| Step into | `ctrl+f11` |
| Step out | `shift+f11` |
| Pause | `f6` |
| Stop | `shift+f5` |
| Clear all breakpoints | `palette "debugger: clear all breakpoints"` |

Example, from `tools/zed-e2e`:

```sh
Z=.build/zedctl
$Z key ctrl+g; $Z type 29; $Z key enter; $Z key f9    # breakpoint at BP-START
$Z key f4; sleep 1; $Z type "Ferros: Launch smoke"; $Z key enter
sleep 5; ./snap launch                                # read /tmp/snap.png
$Z key ctrl+f11; sleep 3; ./snap step-in
```

There is no Zed key for the Console, Variables and Breakpoints tabs or for Detach. Find their position in a screenshot and pass it to `click` in window points: the screenshot pixel divided by the display's scale factor.

## Checklist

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

## Attach

```sh
(cd smoke && ./target/debug/smoke &)
```

Put the printed pid in `smoke/.zed/debug.json`, then start **Ferros: Attach smoke**. Reset the pid to `0` before committing.
