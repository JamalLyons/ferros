---
title: Neovim (nvim-dap)
description: Configure Neovim and nvim-dap to debug Rust programs with ferros dap.
---

> **Status:** Smoke-tested in Neovim 0.12.7 with `nvim-dap` `cfa2d58` on macOS 27.2 arm64 on 2026-12-09, driven headless through the `dap` Lua API with the configuration below: the 17 base checks and the Phase 3.5 checks pass, except that `nvim-dap` has no function-breakpoint API ([results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276)).

`nvim-dap` can run `ferros dap` directly as an `executable` adapter over stdio.

## 1. Install a signed `ferros`

Editors start the binary directly, so it needs the macOS debugger entitlement on that file. `just install` builds a release binary, signs it, and installs it to `~/.cargo/bin/ferros` (override with `just install /other/path` or `FERROS_INSTALL_PATH`). A later `cargo build` does not replace that copy. `target/debug/ferros` loses the entitlement on every rebuild; sign it with `just sign-debugger target/debug/ferros` only if you point Neovim at the debug build.

```sh
just install
```

## 2. Configure `nvim-dap`

Add the adapter and Rust configurations to your Neovim configuration. Set `command` to the absolute path `just install` wrote (`echo ~/.cargo/bin/ferros`); a `~` in this string is not expanded:

```lua
local dap = require("dap")

dap.adapters.ferros = {
  type = "executable",
  command = "/Users/you/.cargo/bin/ferros",
  args = { "dap" },
}

dap.configurations.rust = {
  {
    name = "Ferros: Launch",
    type = "ferros",
    request = "launch",
    program = function()
      return vim.fn.input("Path to executable: ", vim.fn.getcwd() .. "/target/debug/", "file")
    end,
    cwd = "${workspaceFolder}",
    stopOnEntry = false,
    args = {},
  },
  {
    name = "Ferros: Attach",
    type = "ferros",
    request = "attach",
    pid = function()
      return tonumber(vim.fn.input("PID: "))
    end,
  },
}
```

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize` (`nvim-dap`'s default).
- Conditional breakpoints (`<path> <op> <literal>`, `require("dap").set_breakpoint("step == 7")`), hit counts (`<n>`, `== <n>`, `>= <n>`, `% <n>`, `set_breakpoint(nil, "% 3")`), logpoints (`text {path} text`, `set_breakpoint(nil, nil, "step={step}")`, written to the REPL), and hover `evaluate` (`values::path` expressions, `require("dap.ui.widgets").hover()`) are supported. `ferros dap` supports function breakpoints, but `nvim-dap` has no command or API that sends `setFunctionBreakpoints`.
- Stop when the program panics with the `rust-panic` exception filter. Before a session starts, set `require("dap").defaults.ferros.exception_breakpoints = { "rust-panic" }`; during a session, `require("dap").set_exception_breakpoints({ "rust-panic" })` or choose "Rust panic" from `set_exception_breakpoints()` with no arguments (both print "No active session" without one). `exceptionInfo` gives the panic message.
- Debuggee stdout/stderr are captured and sent to the DAP Debug Console as `output` events; stdin for launched programs is `/dev/null`.
