# VS Code (`ferros dap`)

> **Status:** Not yet manually smoke-tested (tracked in [#462](https://github.com/JamalLyons/ferros/issues/462)).

No Ferros VS Code extension is published yet, and `.vscode/launch.json` cannot launch an arbitrary debug adapter binary directly. VS Code starts an adapter from an extension's `contributes.debuggers[]` manifest, so you can use a minimal local extension until an official extension is published.

## 1. Build and Sign `ferros`

The binary must carry the macOS debugger entitlement:

```sh
cargo build -p ferros
just sign-debugger target/debug/ferros
```

## 2. Install a Minimal Local Extension

Create a folder (for example `~/.vscode/extensions/ferros-dap/`, or symlink a local folder into `~/.vscode/extensions/`) containing a `package.json` with `engines.vscode` and `contributes.debuggers[]`, replacing `/abs/path/to/ferros` with the path to your signed `ferros` binary:

```json
{
  "name": "ferros-dap",
  "version": "0.1.0",
  "engines": {
    "vscode": "^1.85.0"
  },
  "contributes": {
    "debuggers": [
      {
        "type": "ferros",
        "label": "Ferros",
        "program": "/abs/path/to/ferros",
        "args": ["dap"]
      }
    ]
  }
}
```

Reload VS Code after adding or symlinking the extension folder so it registers `"type": "ferros"`.

## 3. Configure `.vscode/launch.json`

Use `"type": "ferros"` in `.vscode/launch.json`:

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

### Notes

- `ferros dap` requires `linesStartAt1: true` and `columnsStartAt1: true` in `initialize` (VS Code's default).
- Function breakpoints and hover `evaluate` (`values::path` expressions) are supported; conditional breakpoints, hit counts, and logpoints are not.
- For adapter debugging, `ferros dap --port <PORT>` listens on `127.0.0.1:<PORT>` instead of stdio.
