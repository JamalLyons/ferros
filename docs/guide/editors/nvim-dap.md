---
title: Neovim (nvim-dap)
description: Configure Neovim and nvim-dap to debug Rust programs with ferros dap.
---

> **Status:** Not yet manually smoke-tested (tracked in [#579](https://github.com/JamalLyons/ferros/issues/579)).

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
- Function breakpoints, conditional breakpoints (`<path> <op> <literal>`), hit counts (`<n>`, `== <n>`, `>= <n>`, `% <n>`), logpoints (`text {path} text`, written to the Debug Console), and hover `evaluate` (`values::path` expressions) are supported.
- Stop when the program panics with the `rust-panic` exception filter: `require("dap").set_exception_breakpoints({ "rust-panic" })`, or choose "Rust panic" from `set_exception_breakpoints()` with no arguments. `exceptionInfo` gives the panic message.
- Debuggee stdout/stderr are captured and sent to the DAP Debug Console as `output` events; stdin for launched programs is `/dev/null`.
