# Zed (`ferros dap`)

> **Status:** Smoke-tested in Zed 1.31.0 on 2026-12-06: every checklist item passed ([results](https://github.com/JamalLyons/ferros/issues/362#issuecomment-7465750467)). Rerun it with [`tools/zed-e2e`](../../tools/zed-e2e/README.md).

In Zed's `.zed/debug.json`, `adapter` must be a string naming a registered adapter (an object does not deserialize, and Zed never spawns an arbitrary command from `.zed/debug.json`). Until a dedicated Ferros Zed extension exists, the workaround below borrows the registered `"CodeLLDB"` adapter and points its binary at `ferros`. Connecting to `ferros dap --port` with `tcp_connection` does not work with CodeLLDB: Zed's CodeLLDB adapter ignores `tcp_connection` and always spawns its binary on stdio.

## 1. Build and Sign `ferros`

The binary must carry the macOS debugger entitlement:

```sh
cargo build -p ferros
just sign-debugger target/debug/ferros
```

## 2. Override the CodeLLDB Binary in `settings.json`

Point Zed's `dap.CodeLLDB` setting at your signed `ferros` binary in `~/.config/zed/settings.json` (this borrows `"CodeLLDB"` and overrides its binary for Zed until a Ferros extension exists):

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

`args` replaces the arguments Zed would pass to CodeLLDB, so Zed runs `/abs/path/to/ferros dap` on stdio. This setting applies to every CodeLLDB scenario in Zed, so remove it to debug with CodeLLDB again.

Zed's CodeLLDB adapter still edits the request before sending it: it adds `name` from the label, may fill in `cwd` with the worktree root, and adds `sourceLanguages` for programs under `target/debug` or `target/release`. Ferros ignores keys it does not know and reads `program`, `args`, `cwd` and `stopOnEntry` on `launch`, and `pid` on `attach`.

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize`.
- Supported inspection scopes: `Locals`, `Statics`, and `Registers`, with paged `variables` and `evaluate` (including hovers).
- Function breakpoints are supported; conditional breakpoints, hit counts, and logpoints are not.
