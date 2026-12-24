---
title: Zed
description: Configure Zed to debug Rust programs with ferros dap using the CodeLLDB adapter override.
---

> **Tested** in Zed 1.31.0 on macOS arm64 (2026-12-09). Everything in [What works](/docs/editors/#what-works) works, with two Zed limitations: there is no way to add a function breakpoint, and a panic stop does not show the panic message (see [Tips](#tips)). [Test results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276).

Zed only runs debug adapters it already knows about, and there is no Ferros extension for Zed yet. The workaround is to borrow Zed's built-in **CodeLLDB** adapter and tell Zed to run `ferros dap` in its place.

The catch: while this setting is in place, every CodeLLDB debug configuration in Zed runs Ferros. Remove it to use CodeLLDB again.

## 1. Install a signed `ferros`

Follow [Installation](/docs/installation/). The examples below use the Homebrew path, `/opt/homebrew/bin/ferros`; if `command -v ferros` prints a different path, use that one. [Before you start](/docs/editors/#before-you-start) explains why.

## 2. Override the CodeLLDB binary in `settings.json`

Add this to `~/.config/zed/settings.json`. Use the full path; Zed does not expand `~`:

```json
{
  "dap": {
    "CodeLLDB": {
      "binary": "/opt/homebrew/bin/ferros",
      "args": ["dap"]
    }
  }
}
```

## 3. Add debug configurations

In your project's `.zed/debug.json`, use `"adapter": "CodeLLDB"`. Change `my_app` to your program's name, and the `pid` to the process you want to attach to:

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

### How the workaround works

The `args` setting replaces the arguments Zed would pass to CodeLLDB, so Zed runs `/opt/homebrew/bin/ferros dap` and talks to it over stdio.

Zed still adjusts the request before sending it. It adds `name` from the label, may fill in `cwd` with the project root, and adds `sourceLanguages` for programs under `target/debug` or `target/release`.

Ferros ignores keys it does not know. From a launch configuration it reads `program`, `args`, `cwd`, `env`, `stopOnEntry` and `signals`; from an attach configuration it reads `pid` and `signals`.

Zed's `tcp_connection` option does not work for connecting to `ferros dap --port`, because Zed's CodeLLDB adapter ignores it and always starts its binary on stdio.

## Tips

- **Conditions, hit counts and logpoints** are set from the breakpoint's row in the Breakpoints tab. Logpoint messages appear in the Debug Console.
- **Stop on panics** by enabling the **Rust panic** exception breakpoint. Zed 1.31 does not show the panic message, because it never asks the adapter for exception details. Run `print` in the Debug Console or check the program's output instead.
- **Function breakpoints** work in `ferros dap`, but Zed 1.31 has no UI to add one. Use a line breakpoint instead.

To repeat the smoke test, see [`tools/dx-walkthrough`](https://github.com/JamalLyons/ferros/blob/trunk/tools/dx-walkthrough/README.md#editor-smoke-checklist).
