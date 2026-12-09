---
title: Zed
description: Configure Zed to debug Rust programs with ferros dap using the CodeLLDB adapter override.
---

> **Status:** Smoke-tested in Zed 1.31.0 on macOS 27.2 arm64 on 2026-12-09: the 17 base checks and the Phase 3.5 checks pass except where noted, and Zed 1.31 has no UI to add a function breakpoint ([results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276)). Rerun it with [`tools/zed-e2e`](https://github.com/JamalLyons/ferros/blob/trunk/tools/zed-e2e/README.md) or [`tools/dx-walkthrough`](https://github.com/JamalLyons/ferros/blob/trunk/tools/dx-walkthrough/README.md).

In Zed's `.zed/debug.json`, `adapter` must be a string naming a registered adapter (an object does not deserialize, and Zed never spawns an arbitrary command from `.zed/debug.json`). Until a dedicated Ferros Zed extension exists, the workaround below borrows the registered `"CodeLLDB"` adapter and points its binary at `ferros`. Connecting to `ferros dap --port` with `tcp_connection` does not work with CodeLLDB: Zed's CodeLLDB adapter ignores `tcp_connection` and always spawns its binary on stdio.

## 1. Install a signed `ferros`

Editors start the binary directly, so it needs the macOS debugger entitlement on that file. `just install` builds a release binary, signs it, and installs it to `~/.cargo/bin/ferros` (override with `just install /other/path` or `FERROS_INSTALL_PATH`). A later `cargo build` does not replace that copy. `target/debug/ferros` loses the entitlement on every rebuild; sign it with `just sign-debugger target/debug/ferros` only if you point Zed at the debug build.

```sh
just install
```

## 2. Override the CodeLLDB binary in `settings.json`

Point Zed's `dap.CodeLLDB` setting at the installed `ferros` in `~/.config/zed/settings.json` (this borrows `"CodeLLDB"` and overrides its binary for Zed until a Ferros extension exists). Use the absolute path from `echo ~/.cargo/bin/ferros`; Zed does not expand `~`:

```json
{
  "dap": {
    "CodeLLDB": {
      "binary": "/Users/you/.cargo/bin/ferros",
      "args": ["dap"]
    }
  }
}
```

Then use `"adapter": "CodeLLDB"` in `.zed/debug.json`:

```json
[
  {
    "label": "Ferros: Launch",
    "adapter": "CodeLLDB",
    "request": "launch",
    "program": "$ZED_WORKTREE_ROOT/target/debug/my_app",
    "args": [],
    "cwd": "$ZED_WORKTREE_ROOT",
    "stopOnEntry": false
  },
  {
    "label": "Ferros: Attach",
    "adapter": "CodeLLDB",
    "request": "attach",
    "pid": 12345
  }
]
```

`args` replaces the arguments Zed would pass to CodeLLDB, so Zed runs `/Users/you/.cargo/bin/ferros dap` on stdio. This setting applies to every CodeLLDB scenario in Zed, so remove it to debug with CodeLLDB again.

Zed's CodeLLDB adapter still edits the request before sending it: it adds `name` from the label, may fill in `cwd` with the worktree root, and adds `sourceLanguages` for programs under `target/debug` or `target/release`. Ferros ignores keys it does not know and reads `program`, `args`, `cwd` and `stopOnEntry` on `launch`, and `pid` on `attach`.

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize`.
- Supported inspection scopes: `Locals`, `Statics`, and `Registers`, with paged `variables` and `evaluate` (including hovers).
- Conditional breakpoints (`<path> <op> <literal>`), hit counts (`<n>`, `== <n>`, `>= <n>`, `% <n>`), and logpoints (`text {path} text`, written to the Debug Console) are supported; set them from the breakpoint's row in the Breakpoints tab. `ferros dap` supports function breakpoints, but Zed 1.31 has no UI to add one.
- Zed 1.31 can miss a `stopped` event that arrives a few milliseconds after `continue`, as when one line has two breakpoint sites ([#766](https://github.com/JamalLyons/ferros/issues/766)): the session keeps showing as running. Stop the session and start it again.
- Enable the **Rust panic** exception breakpoint (the `rust-panic` filter) to stop when the program panics. The `stopped` event's text carries the panic message, but Zed 1.31 does not display it (it never requests `exceptionInfo`).
