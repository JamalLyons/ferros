# Zed (`ferros dap`)

> **Status:** Not yet manually smoke-tested (tracked in [#462](https://github.com/JamalLyons/ferros/issues/462)).

Zed can launch `ferros dap` directly from `.zed/debug.json` using a custom adapter command pointing to the signed `ferros` binary.

## 1. Build and Sign `ferros`

The binary must carry the macOS debugger entitlement:

```sh
cargo build -p ferros
just sign-debugger target/debug/ferros
```

## 2. Configure `.zed/debug.json`

Replace `/abs/path/to/ferros` with the path to your signed `ferros` binary:

```json
[
  {
    "label": "Ferros: Launch",
    "adapter": {
      "command": "/abs/path/to/ferros",
      "args": ["dap"]
    },
    "request": "launch",
    "program": "$ZED_WORKTREE_ROOT/target/debug/my_app",
    "args": [],
    "cwd": "$ZED_WORKTREE_ROOT",
    "stopOnEntry": false
  },
  {
    "label": "Ferros: Attach",
    "adapter": {
      "command": "/abs/path/to/ferros",
      "args": ["dap"]
    },
    "request": "attach",
    "pid": 12345
  }
]
```

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize`.
- Supported inspection scopes: `Locals`, `Statics`, and `Registers`, with paged `variables` and `evaluate` (including hovers).
- Function breakpoints are supported; conditional breakpoints, hit counts, and logpoints are not.
