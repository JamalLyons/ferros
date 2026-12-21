<div align="center">

<img src="https://raw.githubusercontent.com/JamalLyons/ferros/refs/heads/trunk/assets/Ferros_Logo_v3.png" alt="Ferros Logo" width="120" style="border-radius: 50%;">

# Ferros

**A debugger for Rust, written in Rust: breakpoints, stepping, backtraces and Rust-aware values on macOS (Apple Silicon), without LLDB or GDB.**

[![GitHub stars](https://img.shields.io/github/stars/jamallyons/ferros.svg?style=social&label=Star)](https://github.com/jamallyons/ferros)
[![Discord](https://img.shields.io/badge/chat-Discord-5865F2.svg)](https://discord.gg/THJnqmUSuC)
[![Lines of Code](https://img.shields.io/endpoint?url=https%3A%2F%2Ftokei.kojix2.net%2Fbadge%2Fgithub%2Fjamallyons%2Fferros%2Flines)](https://tokei.kojix2.net/github/jamallyons/ferros)
[![X (formerly Twitter) Follow](https://img.shields.io/twitter/follow/ferros_rs)](https://x.com/ferros_rs)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](./LICENSE)

</div>

<p align="center">
  <img src="./assets/demo.gif" width="900" alt="The Ferros terminal UI debugging a multithreaded Rust program: it stops at entry, sets a line breakpoint, a logpoint and a pending breakpoint in a library that loads later, steps into an inlined function and back out, stops in a rayon worker on a conditional breakpoint, expands order.items[2].qty to -3 in the variables tree, and catches the panic that bad quantity causes.">
</p>

```bash
brew install jamallyons/tap/ferros
ferros report    # every check should say "pass"; run any fix it prints
```

[Install guide](./docs/guide/installation.mdx) · [Known issues](./docs/guide/known-issues.md) · [Discord](https://discord.gg/THJnqmUSuC) · [Coding agents](./docs/guide/agents.md) · [Docs](https://ferros.jamallyons.com/docs/)

Ferros (from *ferrum*, Latin for iron) is a standalone debugger for Rust programs on macOS (Apple Silicon). It does not wrap LLDB or GDB. It talks to the macOS kernel directly, reads the debug information Rust emits, unwinds the stack itself, and formats Rust values such as `Vec`, `HashMap`, `Option` and `Rc` with built-in pretty-printers instead of external scripts.

You can use it from the terminal (a line prompt or a full-screen terminal UI), from scripts and AI agents through a JSON interface, or from VS Code, Zed and Neovim through the Debug Adapter Protocol.

The longer-term goal is a debugger that understands Rust itself: ownership, lifetimes and the compiler's mid-level IR (MIR), on Linux and Windows as well as macOS. None of that exists yet. Today Ferros is a working source-level debugger for one platform.

## What a session looks like

```text
$ ferros launch --no-tui target/debug/my_app
launched process 71927
The program is stopped at its entry point, before main. Try 'break main', then 'continue'.
Type 'help' for the commands; 'quit' or Ctrl-D ends the session.
(ferros) break my_app::main
breakpoint 1 at 0x10044cc50: my_app::main at src/main.rs:8
(ferros) continue
stopped: breakpoint 1 at 0x10044cc50 (thread 3331)
  my_app::main at src/main.rs:8
  8      let seed = std::hint::black_box(40);
(ferros) next
stopped: step at 0x10044cc6c (thread 3331)
  my_app::main at src/main.rs:9
  9      let result = add_one(seed);
...
(ferros) locals
seed: u64 = 40
result: u64 = 41
point: my_app::Point = my_app::Point { x: 3, y: -4 } #1
numbers: alloc::vec::Vec<i32, alloc::alloc::Global> = [10, 20, 30] (len: 3, capacity: 3) #2
ages: std::collections::hash::map::HashMap<&str, i32, ...> = {"ada": 36} #3
(ferros) print ages["ada"]
ages["ada"]: i32 = 36
```

The [walkthrough](./docs/guide/walkthrough.md) builds this program and runs the whole session.

## Quick start

Install with Homebrew on macOS on Apple Silicon (the commands at the top of this page):

```bash
brew install jamallyons/tap/ferros
ferros report    # every check should say "pass"; run any fix it prints
```

Prove it works by debugging a fresh project:

```bash
cargo new hello && cd hello && cargo build
ferros launch --no-tui -c 'break main' -c continue -c bt -c quit target/debug/hello
```

It stops at `hello::main at .../hello/src/main.rs:2` and prints the call stack. Leave out `--no-tui` and the `-c` commands to debug interactively in the [terminal UI](#terminal-ui).

The formula builds Ferros from source with Homebrew's Rust, ad-hoc signs it with the `com.apple.security.cs.debugger` entitlement so it can debug your programs without `sudo`, and installs it to `/opt/homebrew/bin/ferros`. What to expect on a new Mac:

- **Trust the tap.** Homebrew may ask you to trust `jamallyons/tap`; answer `y`.
- **Turn on Developer Mode.** `ferros report` checks the signature, the entitlement and Developer Mode, which is off on a new Mac; run the fix it prints: `sudo DevToolsSecurity -enable`.
- **Approve Developer Tools Access.** Your first debug session shows this macOS prompt once; approve it.

Upgrade with `brew upgrade ferros`; uninstall with `brew uninstall ferros` (optionally `brew untap jamallyons/tap`). Ferros is not on crates.io yet. Troubleshooting: [Install and build](./docs/guide/installation.mdx) and [Signing and permissions](./docs/guide/signing.md).

### From a clone

You need the Xcode command-line tools. The repository pins Rust 1.100.0 in [`rust-toolchain.toml`](./rust-toolchain.toml), so `cargo` picks the right version for you. Try it on one of the test programs that ship with the repository:

```bash
git clone https://github.com/JamalLyons/ferros.git
cd ferros
cargo build -p ferros-fixtures --bin ferros-fixture-nested_calls
cargo run -p ferros -- launch target/debug/ferros-fixture-nested_calls
```

On a terminal that opens the [terminal UI](#terminal-ui) with the program stopped at its first instruction. `--no-tui` opens the line REPL's `(ferros)` prompt instead. Type `help` to see the commands, or start with `break level_a`, `continue`, `bt`, `next`, `step` and `finish`.

Without Homebrew, install a signed copy from the clone to use Ferros outside the repository or from an editor:

```bash
just install    # builds a release binary and installs it to ~/.cargo/bin/ferros
just uninstall  # removes that installed binary (run `ferros clean` to also clear logs and caches)
```

macOS only lets a program debug another one if it is signed with a debugger entitlement. Homebrew, `cargo run` and `just install` take care of that for you. If you run `target/debug/ferros` directly, sign it first with `just sign-debugger target/debug/ferros`; [Signing and permissions](./docs/guide/signing.md) explains why.

## Terminal UI

`ferros launch` and `ferros attach` open a full-screen debugger when stdin and stdout are a terminal (`--no-tui`, or `default_ui = "repl"` in the config file, keeps the line REPL; pipes, `--batch`, `--command` and `--json` are unchanged): source with breakpoint marks, variables as a tree with watch expressions and statics, the stack, named threads, breakpoints, the program's output in its own colors and a console, laid out to fit the terminal from 60×16 up. Registers, memory and loaded images are one key away (`8`, `9`, `0`).

```bash
cargo run -p ferros -- launch target/debug/ferros-fixture-nested_calls
```

`c` continues, `n` `s` `f` step over, into and out, `b` toggles a breakpoint on the cursor line, `o` finds a file or function, `H` lists past stops, `?` lists every key, and `:` runs any prompt command (`:break level_a`, `:print x`). The mouse works too; `NO_COLOR`, `--color` and `--ascii` adapt it to your terminal, and the `[tui]` tables of `~/.config/ferros/config.toml` rebind keys and recolor it. The [Terminal UI guide](./docs/guide/tui.mdx) covers every key and command, and [Configuration](./docs/guide/configuration.md) every setting of the config file.

## Using Ferros from editors and scripts

**Editors.** `ferros dap` speaks the Debug Adapter Protocol. Point your editor at the absolute path of the installed binary (editors do not expand `~`) with the argument `dap`. There are tested setups for [VS Code, Zed and nvim-dap](./docs/guide/editors/index.md).

**Scripts and agents.** Add `--json` to get one JSON object per line instead of text, or run `ferros rpc` for JSON-RPC 2.0 over stdin and stdout:

```bash
ferros launch --json -c 'break main' -c continue -c locals -c quit ./my_app
```

The [command reference](./docs/guide/cli.md) covers both. To have a coding agent reach for Ferros on its own, give it the [ferros-debug skill or the AGENTS.md snippet](./docs/guide/agents.md).

## Status

Ferros is early and under active development. Everything listed as working below is covered by automated tests that debug real processes; the [roadmap](./docs/guide/roadmap.md) lists which test covers what.

**Works today on macOS arm64:**

- Launching a program or attaching to a running one, then resuming, interrupting, detaching or killing it.
- Breakpoints by `file:line`, function name or address, with conditions, hit counts, logpoints and a `catch panic` breakpoint.
- Stepping by source line (`next`, `step`, `finish`) and by instruction (`stepi`).
- Hardware watchpoints on a value (`watch <path> [read|write|access]`), up to 4 at once.
- Backtraces with demangled names, source lines and inlined frames.
- Reading values: `locals`, `print` with paths like `point.x`, `numbers[1]` or `ages["ada"]`, and `globals` for statics.
- A full-screen terminal UI (the default on a terminal; `--no-tui` for the line prompt), batch scripts, JSON output, JSON-RPC, and a DAP server for editors.
- Async debugging for Tokio 1.x: inspecting future state machines, listing live tasks (`tasks`, `task <id>`, `bt --async`), await-aware stepping across `.await`, parked tasks as DAP threads, and the TUI's Async Tasks view ([Async debugging](./docs/guide/async.mdx)).
- Launching a copy of a hardened or system program re-signed for debugging (`launch --resign`), and `ferros report` for bug-report diagnostics.

**Not yet:** expression evaluation (`print` cannot call functions or do arithmetic), async runtimes other than Tokio 1.x (`async-std`, `smol`), Intel Macs, Linux and Windows. See [Known issues and limitations](./docs/guide/known-issues.md) for the full list and how to report problems.

**Milestones:**

| Phase | What it delivered | State |
| --- | --- | --- |
| 1 | Process control, breakpoints, stepping, backtraces, symbols, the CLI | Done (Nov 2026) |
| 1.5 | Reliability fixes across the engine before value inspection | Done (Nov 2026) |
| 2 | Inspecting values: frames, locals, `print`, statics, pretty-printers | Done |
| 3 | A shared session controller, JSON and JSON-RPC output, the DAP server, conditional and panic breakpoints | Done |
| 3.6 | A second round of real-world use to find rough edges before the TUI | Done ([#758](https://github.com/JamalLyons/ferros/issues/758)) |
| TUI 1 | The terminal UI: panes, single-key run control, mouse, size classes | Done ([#803](https://github.com/JamalLyons/ferros/issues/803)) |
| TUI 2 | Watch expressions, registers, memory, stop history, thread names, the config file; the TUI becomes the default on a terminal | Done ([#845](https://github.com/JamalLyons/ferros/issues/845)) |
| TUI 3 | Disassembly, program stdin, `ferros tui` with a launcher and process picker, hardware watchpoints | Done ([#864](https://github.com/JamalLyons/ferros/issues/864)) |
| Perf | Runtime performance: faster DWARF indexing, image loading and stepping | Done ([#982](https://github.com/JamalLyons/ferros/issues/982)) |
| 0.1 beta | `ferros report` diagnostics, `launch --resign`, the Homebrew tap; `0.1.0-beta.1` released 2026-12-16 | Done |
| 4 | [Async debugging](./docs/guide/async.mdx): futures, Tokio 1.x tasks, await-aware backtraces and stepping, DAP and TUI | Shipped on `trunk`, epic sign-off pending ([#1074](https://github.com/JamalLyons/ferros/issues/1074)) |

Progress across all phases is tracked in [#41](https://github.com/JamalLyons/ferros/issues/41).

## How it is built

Ferros is a Cargo workspace. The engine, `ferros-core`, holds breakpoints, stepping, symbols, unwinding and value formatting. It contains no `unsafe` code and no operating-system code, so a Linux or Windows backend can be added later without touching it. Everything macOS-specific lives in `ferros-macos`.

```
crates/
├── ferros/             command-line interface: the prompt, the terminal UI, --json, rpc, dap
├── ferros-controller/  runs a debugging session on a worker thread for front ends
├── ferros-core/        portable debugging engine (no OS code, no unsafe)
├── ferros-macos/       macOS backend: Mach APIs and the Mach-O file format
├── ferros-mcp/         MCP server for coding agents, over ferros rpc
├── ferros-protocol/    JSON and DAP message types
├── ferros-sdk/         one-call setup for embedding Ferros in your own tool
├── ferros-tests/       integration tests and the small programs they debug
├── ferros-lints/       checks that keep the engine free of OS code
├── ferros-utils/       shared logging
└── ferros-mir/         empty, reserved for future compiler integration
```

The [architecture guide](./docs/guide/architecture.md) explains how the pieces fit together.

## Documentation

The full documentation is published at [ferros.jamallyons.com/docs](https://ferros.jamallyons.com/docs/). Its source is in [`docs/guide/`](./docs/guide/). Good places to start:

- [Install and build](./docs/guide/installation.mdx)
- [Walkthrough](./docs/guide/walkthrough.md), a complete session from start to finish
- [Async debugging](./docs/guide/async.mdx), Tokio 1.x tasks, await-aware stepping, DAP, and TUI
- [Command reference](./docs/guide/cli.md)
- [Known issues and limitations](./docs/guide/known-issues.md)
- [Editor setup](./docs/guide/editors/index.md)
- [Coding agents](./docs/guide/agents.md), the ferros-debug skill and an AGENTS.md snippet
- [Roadmap](./docs/guide/roadmap.md)

## Community

Ask questions and follow releases on [Discord](https://discord.gg/THJnqmUSuC). Report bugs on [GitHub Issues](https://github.com/JamalLyons/ferros/issues) and paste the output of `ferros report`. Using Ferros on a real project? [Add your testimonial](https://github.com/JamalLyons/ferros/issues/new?template=testimonial.yml).

## Contributing

Contributions are welcome. [CONTRIBUTING.md](./CONTRIBUTING.md) covers setup, running the tests and opening a pull request. Bug reports go to [GitHub Issues](https://github.com/JamalLyons/ferros/issues).

## Acknowledgments

Ferros draws on ideas from `gdb`, `lldb` and `rr`, from projects like `probe-rs` and `miri`, and from the Rust compiler's MIR.

## License

Apache License 2.0. See [LICENSE](./LICENSE).
