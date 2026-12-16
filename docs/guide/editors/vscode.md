---
title: VS Code
description: Configure VS Code to debug Rust programs with ferros dap using a minimal local extension.
---

> **Tested** in VS Code 1.150.0 on macOS arm64 (2026-12-09). Everything in [What works](/docs/editors/#what-works) works. Known issue: attaching to a process that was started with a relative path cannot load its symbols ([#784](https://github.com/JamalLyons/ferros/issues/784)). [Test results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276).

There is no Ferros extension on the VS Code marketplace yet. VS Code only starts debug adapters that an extension registers, so `launch.json` alone cannot point at `ferros`. The workaround is a tiny local extension, just a `package.json` file, that registers `ferros dap` as a debugger.

## 1. Install a signed `ferros`

```sh
brew install jamallyons/tap/ferros
```

This puts a signed copy at `/opt/homebrew/bin/ferros`. From a clone, `just install` puts one at `~/.cargo/bin/ferros` instead; use that path below. [Editor integrations](/docs/editors/#before-you-start) explains why editors should use this copy and not `target/debug/ferros`.

## 2. Install a minimal local extension

Create a folder named `~/.vscode/extensions/ferros-dap/` (or create it elsewhere and symlink it there) and put this `package.json` in it. Use the full path; VS Code does not expand `~`:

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
        "program": "/opt/homebrew/bin/ferros",
        "args": ["dap"]
      }
    ]
  }
}
```

Reload VS Code (**Developer: Reload Window**) so it picks up the extension.

## 3. Configure `.vscode/launch.json`

Add configurations with `"type": "ferros"` to your project's `.vscode/launch.json`. Change `my_app` to your program's name, and the `pid` to the process you want to attach to:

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

## Tips

- **Trust the folder** when VS Code asks. In Restricted Mode it does not start debug adapters.
- **Stop on panics** by ticking **Rust panic** in the Breakpoints panel. The stop shows the panic message.
- **Conditions, hit counts and logpoints** are set by right-clicking a breakpoint. Logpoint messages appear in the Debug Console.
- **F11 may not step in.** macOS uses F11 for Show Desktop. Use the debug toolbar or **Debug: Step Into** from the Command Palette instead.
