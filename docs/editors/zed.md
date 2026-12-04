# Zed (`ferros dap`)

> **Status:** Not yet manually smoke-tested (tracked in [#462](https://github.com/JamalLyons/ferros/issues/462)).

In Zed's `.zed/debug.json`, `adapter` must be a string naming a registered adapter (an object does not deserialize, and Zed never spawns an arbitrary command from `.zed/debug.json`). Until a dedicated Ferros Zed extension exists, use one of the two workarounds below by borrowing a registered adapter name such as `"CodeLLDB"`.

## 1. Build and Sign `ferros`

The binary must carry the macOS debugger entitlement:

```sh
cargo build -p ferros
just sign-debugger target/debug/ferros
```

## 2. Option A: Connect over TCP (`tcp_connection`)

Start `ferros dap` yourself on `127.0.0.1`:

```sh
/abs/path/to/ferros dap --port 5678
```

Then configure `.zed/debug.json` to connect to that socket (borrowing `"CodeLLDB"` as the registered `adapter` name; `timeout` in milliseconds is optional):

```json
[
  {
    "label": "Ferros: Launch",
    "adapter": "CodeLLDB",
    "request": "launch",
    "program": "$ZED_WORKTREE_ROOT/target/debug/my_app",
    "args": [],
    "cwd": "$ZED_WORKTREE_ROOT",
    "stopOnEntry": false,
    "tcp_connection": {
      "host": "127.0.0.1",
      "port": 5678,
      "timeout": 2000
    }
  },
  {
    "label": "Ferros: Attach",
    "adapter": "CodeLLDB",
    "request": "attach",
    "pid": 12345,
    "tcp_connection": {
      "host": "127.0.0.1",
      "port": 5678,
      "timeout": 2000
    }
  }
]
```

## 3. Option B: Override an Adapter Binary in `settings.json`

Alternatively, point Zed's `dap.CodeLLDB` setting at your signed `ferros` binary in `~/.config/zed/settings.json` (this borrows `"CodeLLDB"` and overrides its binary for Zed until a Ferros extension exists):

```json
{
  "dap": {
    "CodeLLDB": {
      "binary": "/abs/path/to/ferros",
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

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize`.
- Supported inspection scopes: `Locals`, `Statics`, and `Registers`, with paged `variables` and `evaluate` (including hovers).
- Function breakpoints are supported; conditional breakpoints, hit counts, and logpoints are not.
