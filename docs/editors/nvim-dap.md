# Neovim / `nvim-dap` (`ferros dap`)

> **Status:** Not yet manually smoke-tested (tracked in [#462](https://github.com/JamalLyons/ferros/issues/462)).

`nvim-dap` can run `ferros dap` directly as an `executable` adapter over stdio.

## 1. Build and Sign `ferros`

The binary must carry the macOS debugger entitlement:

```sh
cargo build -p ferros
just sign-debugger target/debug/ferros
```

## 2. Configure `nvim-dap`

Add the adapter and Rust configurations to your Neovim configuration, replacing `/path/to/ferros` with the path to your signed `ferros` binary:

```lua
local dap = require("dap")

dap.adapters.ferros = {
  type = "executable",
  command = "/path/to/ferros",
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
- Function breakpoints and hover `evaluate` (`values::path` expressions) are supported; conditional breakpoints, hit counts, and logpoints are not.
- Debuggee stdout/stderr are captured and sent to the DAP Debug Console as `output` events; stdin for launched programs is `/dev/null`.
