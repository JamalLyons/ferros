# Editor Configurations (`ferros dap`)

> **Status:** Zed is smoke-tested (see [Zed](zed.md)). VS Code and nvim-dap are not yet (tracked in [#579](https://github.com/JamalLyons/ferros/issues/579)).

Ferros ships a built-in Debug Adapter Protocol (DAP) server via `ferros dap` over stdio (or `--port <PORT>` for TCP adapter debugging).

## Prerequisites

1. **Build `ferros`:**
   ```sh
   cargo build -p ferros
   ```
2. **Sign the binary with the debugger entitlement (macOS):**
   Debugging external processes on macOS requires `com.apple.security.cs.debugger`. Without this entitlement, `launch` and `attach` fail with permission denied:
   ```sh
   just sign-debugger target/debug/ferros
   # or directly:
   codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - target/debug/ferros
   ```
3. **Build your Rust target with debug info** (for example `split-debuginfo = "packed"` or `debug = 2` in `[profile.dev]`).

## Supported Capabilities and Requests

- **Lifecycle & threads:** `initialize`, `launch` (`program`, `args`, `cwd`, `env`, `stopOnEntry`), `attach` (`pid`), `configurationDone`, `threads`, `disconnect`, `terminate` (`SIGKILL`).
- **Breakpoints:**
  - Source line breakpoints (`setBreakpoints`) and function breakpoints (`setFunctionBreakpoints`, `supportsFunctionBreakpoints: true`).
  - `setExceptionBreakpoints` accepts `filters: []` (no-op); non-empty filters are rejected.
  - Conditional breakpoints, hit counts, and logpoints are **not** supported (`supportsConditionalBreakpoints: false`, `supportsHitConditionalBreakpoints: false`, `supportsLogPoints: false`); breakpoints carrying `condition`, `hitCondition`, or `logMessage` are reported unverified.
- **Execution control:** `continue`, `next`, `stepIn`, `stepOut`, `pause`.
- **Inspection:**
  - `stackTrace` (sliced by `startFrame` / `levels`, including `[inlined]` frames).
  - `scopes`: `Locals`, `Statics`, and `Registers`.
  - `variables`: stop-scoped lazy expansion with `start` / `count` paging.
  - `evaluate`: `values::path` lookup (locals, then statics) for `"hover"` (`supportsEvaluateForHovers: true`), `"watch"`, and `"repl"` contexts.
- **Indexing:** `linesStartAt1` and `columnsStartAt1` must both be `true`.

## Editor Guides

- [VS Code](vscode.md) — minimal local `contributes.debuggers` extension and `.vscode/launch.json`
- [Zed](zed.md) — `.zed/debug.json` with the `dap.CodeLLDB.binary` workaround
- [Neovim (`nvim-dap`)](nvim-dap.md) — `dap.adapters.ferros` and `dap.configurations.rust`
