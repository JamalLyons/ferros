---
title: VS Code
description: Configure VS Code to debug Rust programs with ferros dap using a minimal local extension.
---

> **Status:** Smoke-tested in VS Code 1.150.0 on macOS 27.2 arm64 on 2026-12-09 with the extension and `launch.json` below: the 17 base checks and the Phase 3.5 checks pass, except attaching to a process started with a relative path ([results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276)).

No Ferros VS Code extension is published yet, and `.vscode/launch.json` cannot launch an arbitrary debug adapter binary directly. VS Code starts an adapter from an extension's `contributes.debuggers[]` manifest, so you can use a minimal local extension until an official extension is published.

## 1. Install a signed `ferros`

Editors start the binary directly, so it needs the macOS debugger entitlement on that file. `just install` builds a release binary, signs it, and installs it to `~/.cargo/bin/ferros` (override with `just install /other/path` or `FERROS_INSTALL_PATH`). A later `cargo build` does not replace that copy. `target/debug/ferros` loses the entitlement on every rebuild; sign it with `just sign-debugger target/debug/ferros` only if you point VS Code at the debug build.

```sh
just install
```

## 2. Install a minimal local extension

Create a folder (for example `~/.vscode/extensions/ferros-dap/`, or symlink a local folder into `~/.vscode/extensions/`) containing a `package.json` with `engines.vscode` and `contributes.debuggers[]`. Set `program` to the absolute path `just install` wrote (`echo ~/.cargo/bin/ferros`); VS Code does not expand `~`:

```json
{
  "name": "ferros-dap",
  "version": "0.1.0",
  "engines": {
    "vscode": "^1.85.0"
  },
  "contributes": {
    "debuggers": [
      {
        "type": "ferros",
        "label": "Ferros",
        "program": "/Users/you/.cargo/bin/ferros",
        "args": ["dap"]
      }
    ]
  }
}
```

Reload VS Code after adding or symlinking the extension folder so it registers `"type": "ferros"`.

## 3. Configure `.vscode/launch.json`

Use `"type": "ferros"` in `.vscode/launch.json`:

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "name": "Ferros: Launch",
      "type": "ferros",
      "request": "launch",
      "program": "${workspaceFolder}/target/debug/my_app",
      "args": [],
      "cwd": "${workspaceFolder}",
      "stopOnEntry": false
    },
    {
      "name": "Ferros: Attach",
      "type": "ferros",
      "request": "attach",
      "pid": 12345
    }
  ]
}
```

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize` (VS Code's default).
- Function breakpoints, conditional breakpoints (`<path> <op> <literal>`), hit counts (`<n>`, `== <n>`, `>= <n>`, `% <n>`), logpoints (`text {path} text`, written to the Debug Console), and hover `evaluate` (`values::path` expressions) are supported.
- Tick **Rust panic** under Breakpoints to stop when the program panics (the `rust-panic` exception filter); the stop shows the panic message.
- Trust the folder when VS Code asks: Restricted Mode does not start debug adapters.
- On macOS, F11 (Step Into) may be taken by Mission Control's Show Desktop shortcut; use the debug toolbar or **Debug: Step Into** from the Command Palette.
- For adapter debugging, `ferros dap --port <PORT>` listens on `127.0.0.1:<PORT>` instead of stdio.
