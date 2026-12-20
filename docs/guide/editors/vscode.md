---
title: VS Code
description: Configure VS Code to debug Rust programs with ferros dap using a minimal local extension.
---

> **Tested** in VS Code 1.151.1 on macOS arm64 (2026-12-19). Everything in [What works](/docs/editors/#what-works) works. Known issue: attaching to a process that was started with a relative path cannot load its symbols ([#784](https://github.com/JamalLyons/ferros/issues/784)). [Test results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276).

There is no Ferros extension on the VS Code marketplace yet. VS Code only starts debug adapters that an extension registers, so `launch.json` alone cannot point at `ferros`. The workaround is a tiny local extension, just a `package.json` file, packaged as a `.vsix` and installed with `code --install-extension`.

## 1. Install a signed `ferros`

Follow [Installation](/docs/installation/). The examples below use the Homebrew path, `/opt/homebrew/bin/ferros`; if `command -v ferros` prints a different path, use that one. [Before you start](/docs/editors/#before-you-start) explains why.

## 2. Install a minimal local extension

Create a temporary folder (for example `/tmp/ferros-dap`) and put this `package.json` in it. Use the full path to `ferros`; VS Code does not expand `~`:

```json
{
  "name": "ferros-dap",
  "publisher": "ferros",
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

Package it as a `.vsix` and install it so VS Code registers it in `~/.vscode/extensions/extensions.json` (dropping an unpacked folder directly into `~/.vscode/extensions/` is ignored once `extensions.json` exists, even after a full restart):

```sh
cd /tmp/ferros-dap
npx --yes @vscode/vsce package --allow-missing-repository --skip-license --no-dependencies
code --install-extension ferros-dap-0.1.0.vsix
```

Reload VS Code (**Developer: Reload Window**) or restart it so it picks up the extension. You can confirm it is registered with `code --list-extensions` (it prints `ferros.ferros-dap`) and delete `/tmp/ferros-dap` afterward. If `ferros` moves to a different path, update `program` and re-run the commands above. To remove the extension, run `code --uninstall-extension ferros.ferros-dap`.

> **Without Node.js:** keep the `ferros-dap` folder anywhere on disk and launch VS Code with `code --extensionDevelopmentPath=/path/to/ferros-dap <your-project>`.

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
