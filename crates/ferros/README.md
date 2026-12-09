# ferros

The `ferros` command-line debugger. It parses arguments (`src/main.rs`), sets up file-only logging through `ferros-utils`, creates the platform session in `src/platform.rs`, and hands it to a `ferros-controller::Controller`, which one of three front ends drives:

- **REPL** (`src/repl/`): interactive, piped, and `--batch`/`--command` sessions (`ferros launch`, `ferros attach`).
- **JSON-lines & JSON-RPC 2.0** (`src/rpc/`): `--json` and `ferros rpc` over contract v1 (`ferros-protocol`).
- **Debug Adapter Protocol** (`src/dap/`): `ferros dap [--port PORT]` for editors.

## Documentation

The user documentation lives in [`docs/guide/`](../../docs/guide/) and is published at [ferros.jamallyons.com/docs](https://ferros.jamallyons.com/docs/):

- **CLI flags, subcommands, REPL commands, `--json`, `rpc`, and `dap`:** [`docs/guide/cli.md`](../../docs/guide/cli.md)
- **Install, build, and signing:** [`docs/guide/installation.mdx`](../../docs/guide/installation.mdx) and [`docs/guide/signing.md`](../../docs/guide/signing.md)
- **Input modes, Ctrl-C/Ctrl-Z, and `--terminal`:** [`docs/guide/processes.mdx`](../../docs/guide/processes.mdx)
- **Editor configurations (`ferros dap`):** [`docs/guide/editors/index.md`](../../docs/guide/editors/index.md)
- **Protocol wire design:** [`docs/design/interface-layer.md`](../../docs/design/interface-layer.md)

## Adding a REPL command

Commands live in `src/repl/commands/`, one module per area (`breakpoints.rs`, `frame.rs`, `globals.rs`, `help.rs`, `images.rs`, `inspect.rs`, `process.rs`, `stack.rs`, `step.rs`, `threads.rs`, `values.rs`). A command is a unit struct implementing `ReplCommand` (`names`, `summary`, `help`, `run`). To add one, add it in the area's module and register it in `registry!` in `src/repl/commands/mod.rs`.

## License

Licensed under the Apache License, Version 2.0. See the [repository](https://github.com/JamalLyons/ferros) for details.
