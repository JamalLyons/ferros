---
title: Neovim (nvim-dap)
description: Configure Neovim and nvim-dap to debug Rust programs with ferros dap.
---

> **Tested** in Neovim 0.12.7 with nvim-dap `cfa2d58` on macOS arm64 (2026-12-09). Everything in [What works](/docs/editors/#what-works) works except function breakpoints, because nvim-dap has no way to send them. [Test results](https://github.com/JamalLyons/ferros/issues/758#issuecomment-7566561276).

nvim-dap can start `ferros dap` directly, so no extra plugin is needed.

## 1. Install a signed `ferros`

```sh
brew install jamallyons/tap/ferros
```

This puts a signed copy at `/opt/homebrew/bin/ferros`. From a clone, `just install` puts one at `~/.cargo/bin/ferros` instead; use that path below. [Editor integrations](/docs/editors/#before-you-start) explains why editors should use this copy and not `target/debug/ferros`.

## 2. Configure `nvim-dap`

Add this to your Neovim configuration. Use the full path; a `~` in `command` is not expanded:

```lua
local dap = require("dap")

dap.adapters.ferros = {
  type = "executable",
  command = "/opt/homebrew/bin/ferros",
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

The launch configuration asks for the path to the executable each time, starting in your project's `target/debug/`. The attach configuration asks for a PID.

## Tips

- **Conditions, hit counts and logpoints** go through `set_breakpoint`:

  ```lua
  require("dap").set_breakpoint("step == 7")            -- condition
  require("dap").set_breakpoint(nil, "% 3")             -- every 3rd hit
  require("dap").set_breakpoint(nil, nil, "step={step}") -- logpoint, printed in the REPL
  ```

- **Stop on panics** with the `rust-panic` exception filter. To turn it on for every session, set it before starting one:

  ```lua
  require("dap").defaults.ferros.exception_breakpoints = { "rust-panic" }
  ```

  During a session, call `require("dap").set_exception_breakpoints({ "rust-panic" })`, or call it with no arguments and pick "Rust panic". Without an active session both print "No active session".

- **Hover** over a variable with `require("dap.ui.widgets").hover()`.
- **Function breakpoints** work in `ferros dap`, but nvim-dap has no command or API that sends them. Use a line breakpoint instead.
- **Program output** appears in the REPL. A launched program's stdin is `/dev/null`.
