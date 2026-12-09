<div align="center">

# Ferros

**A Rust-native debugger built from the same element as Rust itself.**

[![GitHub stars](https://img.shields.io/github/stars/jamallyons/ferros.svg?style=social&label=Star)](https://github.com/jamallyons/ferros)
![Crates.io Downloads (recent)](https://img.shields.io/crates/dr/ferros)
[![Lines of Code](https://img.shields.io/endpoint?url=https%3A%2F%2Ftokei.kojix2.net%2Fbadge%2Fgithub%2Fjamallyons%2Fferros%2Flines)](https://tokei.kojix2.net/github/jamallyons/ferros)
![X (formerly Twitter) Follow](https://img.shields.io/twitter/follow/ferros_rs)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](./LICENSE)

<img src="https://raw.githubusercontent.com/JamalLyons/ferros/refs/heads/trunk/assets/Ferros_Logo_v3.png" alt="Ferros Logo" width="300" style="border-radius: 50%;">

**Ferros** (from *ferrum* — Latin for iron) is a next-generation debugger designed specifically for the Rust programming language.

Unlike traditional debuggers that retrofit C-style semantics onto Rust programs, Ferros is built from the ground up to understand Rust's unique memory model, lifetimes, ownership system, and mid-level intermediate representation (MIR).

</div>

---

## Mission

To give Rust developers a **first-class, language-native debugging experience** — fast, intuitive, and designed for Rust's safety guarantees.

Ferros aims to become the Rust ecosystem's standard debugging platform, complementing `cargo` and integrating cleanly with editors, IDEs, and build tools.

---

## Goals

Ferros aims to be a Rust-aware debugger: ownership, lifetimes, and MIR-level understanding, starting on macOS with Linux and Windows planned. These are goals, not current features.

---

## Current Status

Ferros is **early and actively developed**. What is verified today:

- The workspace targets Rust 1.100.0 (Edition 2024); formatting uses nightly rustfmt.
- **Process lifecycle & control**: On macOS arm64, launching suspended, attaching by PID, task port acquisition, thread and memory-region enumeration, resuming, detaching, timed wait, process exit detection and reaping, signal pass-through/suppression, interrupt and kill (verified by `tests/native/lifecycle/` and `tests/native/smoke.rs`).
- **Mach exception loop**: Queueing simultaneous stops, exception port rights lifecycle, port restoration on detach, and signal delivery (verified by `tests/exceptions.rs`).
- **Single-stepping**: Hardware single-step (`MDSCR_EL1.SS`) and per-thread single-stepping while other threads remain suspended (verified by `tests/native/single_step/`). Source-level step over, into, and out (verified by `tests/native/stepping.rs`).
- **Software breakpoints**: Trap insertion, hit counting, transparent trap-hiding in memory reads, automatic serial step-over on resume, and trap restoration on detach and drop (verified by `tests/native/breakpoints.rs`). Source breakpoints by file:line and function name (verified by `tests/native/source_breakpoints.rs`).
- **Stack unwinding**: Call stacks with demangled names, source locations, and inlined frames (verified by `tests/native/backtrace.rs` and `tests/unwind_eh_frame.rs`).
- **Symbols, DWARF, and images**: Line tables, function lookup, dSYM loading, and loader-reported images (verified by `tests/native/symbols.rs`, `tests/native/debuginfo.rs`, `tests/images.rs`, and `tests/native/universal_images.rs`).
- **Platform boundary**: Zero unsafe code and zero OS dependencies in `ferros-core`, strictly enforced by `just check-boundary` and `tests/platform_boundary.rs`.

- **Command line & DAP**: `ferros launch` and `attach` open a line-oriented session (interactive, piped or batch with `--batch`/`--command`, with `--json` for contract v1 JSON-lines output, batch or interactive, and `ferros rpc` for JSON-RPC 2.0 on stdio) with run control, breakpoints, stepping, backtrace, registers, memory, threads and images (verified by `tests/native/cli.rs`, `tests/native/cli_json.rs` and `tests/native/cli_rpc.rs`), and value inspection: `frame`/`up`/`down`, `locals`, `print <path>` and `globals` (verified by `tests/native/frames.rs` and `tests/native/values*.rs`; see [docs/guide/walkthrough.md](docs/guide/walkthrough.md)). `ferros dap` serves the Debug Adapter Protocol (lifecycle, breakpoints, stepping, `stackTrace`, `scopes` for Locals/Statics/Registers, paged `variables`, and `evaluate` including hovers) over stdio or `--port` TCP, backed by the shared `Controller` in `ferros-controller` with stdio capture and live breakpoint edits. The interactive TUI is being rebuilt. Still open: hardware breakpoints and watchpoints, x86-64 macOS, and Linux support. The owner walkthrough [#40](https://github.com/JamalLyons/ferros/issues/40) is unblocked now that Phase 1.5 ([#210](https://github.com/JamalLyons/ferros/issues/210)) closed on 2026-11-26. It does not block Phase 2.

Phase 1 ([#26](https://github.com/JamalLyons/ferros/issues/26)) closed on 2026-11-24. Phase 1.5 ([#210](https://github.com/JamalLyons/ferros/issues/210)) closed on 2026-11-26. Phase 2, inspecting values ([#380](https://github.com/JamalLyons/ferros/issues/380)), has shipped value inspection (`frame`/`up`/`down`, `locals`, `print <path>`, `globals`). Phase 3 ([#362](https://github.com/JamalLyons/ferros/issues/362)) delivers the shared `Controller`, `--json` / `ferros rpc` machine interface, and `ferros dap` server. The owner walkthrough ([#40](https://github.com/JamalLyons/ferros/issues/40)) is unblocked and does not block Phase 2. See [ROADMAP.md](./ROADMAP.md) for milestone tracking.

---

## Architecture

Ferros is structured as a **workspace of multiple crates**, each with a specific responsibility:

```
ferros/
├── crates/
│   ├── ferros/            # Command-line interface (REPL, --json, rpc, dap)
│   ├── ferros-controller/ # Controller: worker thread owning Session for front ends
│   ├── ferros-core/       # Portable debugging engine (no OS-specific code)
│   ├── ferros-lints/      # Workspace boundary and layering lints
│   ├── ferros-macos/      # macOS implementation (Mach APIs, Mach-O)
│   ├── ferros-tests/      # Integration test suite, harness, and fixture programs
│   ├── ferros-utils/      # Shared utilities & structured logging
│   ├── ferros-mir/        # MIR integration & analysis (reserved)
│   ├── ferros-protocol/   # JSON contract v1 and DAP serde types
│   ├── ferros-sdk/        # Host-native embedder facade (one-call Controller)
│   └── ferros-ui/         # TUI (excluded from workspace while being rebuilt)
```

📖 **Learn more:** See [Architecture](./docs/guide/architecture.md) for detailed architecture documentation.

---

## Quick Start

Not published to crates.io yet. Build from source:

```bash
cargo build -p ferros-tests --bin ferros-fixture-nested_calls
cargo run -p ferros -- launch \
  --command 'break level_a' --command continue --command bt \
  --command next --command step --command finish --command quit \
  target/debug/ferros-fixture-nested_calls
```

`next` (`n`) steps over calls, `step` (`s`) enters a callee after its prologue,
`finish` returns to the caller, and `stepi` (`si`) executes one instruction.
Other threads stay suspended during stepping. Any user breakpoint ends the step.

See the [complete walkthrough](./docs/guide/walkthrough.md) to build a small standalone
example and run a full session, interactively or through a batch file.

`cargo run` works because the repository runner signs a private copy. That copy is
not `target/debug/ferros`: any rebuild leaves that file without the debugger
entitlement, and starting it directly fails with `task_for_pid`. Install a signed
binary that rebuilds do not replace:

```bash
just install
# ~/.cargo/bin/ferros
# override: just install /other/path
# or: FERROS_INSTALL_PATH=/other/path just install
```

### Requirements

- **Rust**: 1.100.0 or newer, Edition 2024; version 1.100.0 is selected automatically by [`rust-toolchain.toml`](./rust-toolchain.toml)
- **macOS** (Apple Silicon is what CI and development use): the only supported platform today
- **Linux / Windows**: not implemented

> **Note**: On macOS, debugging other processes needs the binary to be code-signed with the debugger entitlement. `just install` ad-hoc signs a release build with `crates/ferros-macos/ferros.entitlements` and installs it to `~/.cargo/bin/ferros`. To run `target/debug/ferros` itself, sign it after each build with `just sign-debugger target/debug/ferros`.

---

### Agent & Editor Integration

- **Agents & scripts (`--json` and `ferros rpc`):** Run `ferros launch --json -c 'break main' -c continue -c locals -c quit <prog>` for batch JSON-lines, `ferros launch --json <prog>` for interactive JSON-lines, or `ferros rpc launch <prog>` for JSON-RPC 2.0 on stdio. See [Command reference](./docs/guide/cli.md) and [docs/design/interface-layer.md](./docs/design/interface-layer.md).
- **Editors (`ferros dap`):** Run `just install` and point the editor at `~/.cargo/bin/ferros` (the absolute path; editor configs do not expand `~`) with argument `dap`. See [Editor Configurations](./docs/guide/editors/index.md) for VS Code, Zed, and `nvim-dap` configs (Zed is smoke-tested; VS Code and `nvim-dap` are tracked in [#579](https://github.com/JamalLyons/ferros/issues/579)).

---

## Documentation

- **[User & Architecture Guide](./docs/guide/)** — Canonical documentation published at [ferros.jamallyons.com/docs/](https://ferros.jamallyons.com/docs/)
- **[Architecture](./docs/guide/architecture.md)** — Deep dive into Ferros' design and structure
- **[Command Reference](./docs/guide/cli.md)** — CLI subcommands, flags, REPL commands, `--json`, `rpc`, and `dap`
- **[Editor Configurations](./docs/guide/editors/index.md)** — VS Code, Zed, and `nvim-dap` setup for `ferros dap`
- **[Interface Layer Design](./docs/design/interface-layer.md)** — Controller, JSON contract v1, and DAP wire spec
- **[Roadmap](./docs/guide/roadmap.md)** — Development milestones and planned features
- **[Contributing](./CONTRIBUTING.md)** — Guidelines for contributing to Ferros
- **[Website](./website/README.md)** — Landing page and the docs site in `website/`

---

## Contributing

We welcome contributions! Ferros is built with ❤️ by the Rust community.

Check out [CONTRIBUTING.md](./CONTRIBUTING.md).

---

## License

Licensed under the [Apache License](./LICENSE).

---

## Acknowledgments

Ferros draws inspiration from:
- The Rust compiler's MIR representation
- Existing debuggers like `gdb`, `lldb`, and `rr`
- Projects like `probe-rs` and `miri`

---

<div align="center">

**Ferros** — built from the same element as Rust.

[⭐ Star us on GitHub](https://github.com/jamallyons/ferros) • [Read the Docs](./docs) • [Report Issues](https://github.com/jamallyons/ferros/issues)

</div>
