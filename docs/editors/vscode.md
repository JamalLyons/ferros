# VS Code (`ferros dap`)

> **Status:** Not yet manually smoke-tested (tracked in [#462](https://github.com/JamalLyons/ferros/issues/462)).

No Ferros VS Code extension is published yet (publishing an extension is out of scope for Phase 3). To use `ferros dap` in VS Code today, point a generic DAP-executable extension (one that launches an arbitrary adapter binary over stdio) at your signed `ferros` binary with the `dap` subcommand.

## 1. Build and Sign `ferros`

The binary must carry the macOS debugger entitlement:

```sh
cargo build -p ferros
just sign-debugger target/debug/ferros
```

## 2. Configure `.vscode/launch.json`

Replace `/abs/path/to/ferros` with the path to your signed `ferros` binary and `"<generic-dap-type>"` with the `type` registered by your generic DAP adapter extension (or use `debugAdapter` / `adapterPath` depending on the extension's schema):

```json
{
  "version": "0.2.0",
  "configurations": [
    {
      "name": "Ferros: Launch",
      "type": "<generic-dap-type>",
      "request": "launch",
      "debugAdapter": {
        "command": "/abs/path/to/ferros",
        "args": ["dap"]
      },
      "program": "${workspaceFolder}/target/debug/my_app",
      "args": [],
      "cwd": "${workspaceFolder}",
      "stopOnEntry": false
    },
    {
      "name": "Ferros: Attach",
      "type": "<generic-dap-type>",
      "request": "attach",
      "debugAdapter": {
        "command": "/abs/path/to/ferros",
        "args": ["dap"]
      },
      "pid": 12345
    }
  ]
}
```

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize` (VS Code's default).
- Function breakpoints and hover `evaluate` (`values::path` expressions) are supported; conditional breakpoints, hit counts, and logpoints are not.
- For adapter debugging, `ferros dap --port <PORT>` listens on `127.0.0.1:<PORT>` instead of stdio.
