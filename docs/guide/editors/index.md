---
title: Editor integrations
description: Configure VS Code, Zed, and Neovim (nvim-dap) to debug Rust programs with ferros dap.
---

> **Status:** Smoke-tested on 2026-12-09 in Zed 1.31.0, VS Code 1.150.0 and Neovim 0.12.7 with `nvim-dap` ([results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276)). Each editor guide lists what its editor cannot do.

Ferros ships a built-in Debug Adapter Protocol (DAP) server via `ferros dap` over stdio (or `--port <PORT>` for TCP adapter debugging).

## Prerequisites

1. **Install a signed `ferros`.** Editors start the binary directly, so the file they run needs `com.apple.security.cs.debugger`. `just install` builds a release binary, signs it with [`crates/ferros-macos/ferros.entitlements`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/ferros.entitlements), and copies it to `~/.cargo/bin/ferros` (no sudo). A debug rebuild does not replace that file.

   ```sh
   just install
   # override the path: just install /other/path/ferros
   # or: FERROS_INSTALL_PATH=/other/path/ferros just install
   ```

   Point the editor at the absolute path of that binary (`echo ~/.cargo/bin/ferros`). Editor settings do not expand `~`.

   `target/debug/ferros` is a different file. `cargo build` and `cargo run` replace it with a binary that has no debugger entitlement (`cargo run` still works, because it executes a signed private copy). To run the debug build directly, sign it again after every rebuild: `just sign-debugger target/debug/ferros`. See [Signing and permissions](/docs/signing/).

2. **Build your Rust target with debug info** (for example `split-debuginfo = "packed"` or `debug = 2` in `[profile.dev]`).

## Supported capabilities and requests

- **Lifecycle & threads:** `initialize`, `launch` (`program`, `args`, `cwd`, `env`, `stopOnEntry`), `attach` (`pid`), `configurationDone`, `threads`, `disconnect`, `terminate` (`SIGKILL`).
- **Breakpoints:**
  - Source line breakpoints (`setBreakpoints`) and function breakpoints (`setFunctionBreakpoints`, `supportsFunctionBreakpoints: true`).
  - Exception breakpoints: one filter, `rust-panic` ("Rust panic"), stops the program when a panic begins, caught by `catch_unwind` or not. The stop is `stopped` with `reason: "exception"` and `text: "panic: <message>"`; `exceptionInfo` (`supportsExceptionInfoRequest: true`) describes it. `filters: []` turns it off; any other filter is rejected. The choice persists across launches.
  - Conditional breakpoints (`supportsConditionalBreakpoints: true`, `<path> <op> <literal>`), hit counts (`supportsHitConditionalBreakpoints: true`, `<n>`, `== <n>`, `>= <n>`, or `% <n>`), and logpoints (`supportsLogPoints: true`, `text {path} text`, emitted as console `output` events) are supported on source breakpoints (and `condition` / `hitCondition` on function breakpoints). An unparsable condition is reported unverified with the parser's message.
- **Execution control:** `continue`, `next`, `stepIn`, `stepOut`, `pause`.
- **Inspection:**
  - `stackTrace` (sliced by `startFrame` / `levels`, including `[inlined]` frames).
  - `scopes`: `Locals`, `Statics`, and `Registers`.
  - `variables`: stop-scoped lazy expansion with `start` / `count` paging.
  - `evaluate`: `values::path` lookup (locals, then statics) for `"hover"` (`supportsEvaluateForHovers: true`), `"watch"`, and `"repl"` contexts.
- **Indexing:** `linesStartAt1` and `columnsStartAt1` must both be `true`.

## Editor guides

- [VS Code](/docs/editors/vscode/) — minimal local `contributes.debuggers` extension and `.vscode/launch.json`
- [Zed](/docs/editors/zed/) — `.zed/debug.json` with the `dap.CodeLLDB.binary` workaround
- [Neovim (`nvim-dap`)](/docs/editors/nvim-dap/) — `dap.adapters.ferros` and `dap.configurations.rust`
