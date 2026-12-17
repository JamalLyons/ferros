# Changelog

All notable changes to Ferros are recorded here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

Every crate in the workspace shares one version, set in `[workspace.package]` in the root `Cargo.toml` ([#650](https://github.com/JamalLyons/ferros/issues/650)). Versions follow [Semantic Versioning](https://semver.org/spec/v2.0.0.html); before 1.0.0, a minor release may break the CLI, the JSON contract or the library API. Release tags are the bare version, such as `0.1.0-beta.1`. No crate is published to crates.io yet.

## [Unreleased]

### Added

- Homebrew tap: `brew install jamallyons/tap/ferros` builds Ferros from source and signs it with the debugger entitlement ([#756](https://github.com/JamalLyons/ferros/issues/756)). The editor guides now use `/opt/homebrew/bin/ferros`.
- `ferros clean` removes Ferros's logs, caches and command history (`--include-config` also removes `config.toml`, `--dry-run` previews); `just uninstall` removes a `just install` copy; `ferros report` flags more than one `ferros` on `PATH`.
- `ferros-debug` agent skill (`skills/ferros-debug/SKILL.md`) and an AGENTS.md snippet for your own project, on the new [Coding agents](docs/guide/agents.md) page ([#1056](https://github.com/JamalLyons/ferros/issues/1056)).

### Changed

- The walkthrough runs the installed `ferros` from any directory instead of `cargo run -p ferros` from a clone ([#1052](https://github.com/JamalLyons/ferros/issues/1052)).

## [0.1.0-beta.1] - 2026-12-16

The first public release, a pre-release. Ferros is a standalone source-level debugger for Rust programs on macOS on Apple Silicon. It does not wrap LLDB or GDB. Everything listed under "Works" is covered by automated tests that debug real processes; the [roadmap](docs/guide/roadmap.md) maps each area to its tests.

### Works

- **Platform:** macOS on Apple Silicon (arm64) only.
- **Process control:** launch a program or attach to a running one by pid; resume, interrupt, detach or kill it.
- **Breakpoints:** by `file:line`, function name or address, with conditions, hit counts and logpoints; `catch panic` stops when the program panics. Breakpoints in libraries that load later stay pending until they load.
- **Watchpoints:** hardware data watchpoints with `watch <path> [read|write|access]`, up to 4 at once.
- **Stepping:** by source line (`next`, `step`, `finish`) and by instruction (`stepi`).
- **Backtraces:** demangled names, source lines and inlined frames, unwound by Ferros itself (compact unwind, DWARF CFI, prologue analysis, signal frames).
- **Values:** `locals`, `print` with paths such as `point.x`, `numbers[1]` or `ages["ada"]`, and `globals` for statics. Built-in pretty-printers for standard library types, including `Vec`, `String`, `HashMap`, `Option`, `Rc` and the cell types.
- **Front ends:**
  - a full-screen terminal UI, the default on a terminal (`--no-tui` for the line prompt);
  - an interactive `(ferros)` prompt, batch scripts (`--command`, `--batch`);
  - one JSON object per line (`--json`) and JSON-RPC 2.0 (`ferros rpc`) for scripts and agents;
  - a Debug Adapter Protocol server (`ferros dap`) with tested setups for VS Code, Zed and nvim-dap.
- **Configuration:** one file, `~/.config/ferros/config.toml`; flags override it.
- **Diagnostics:** `ferros report` gathers system and signing checks for bug reports; logs go to a file (`ferros find-logs`), never the terminal.
- **Embedding:** `ferros-sdk` sets up a debugging session in your own Rust tool in one call. Build it from this repository; it is not on crates.io.

### Not yet

- Hardware breakpoints.
- Expression evaluation: `print` reads paths but cannot call functions or do arithmetic.
- Async-aware debugging (planned for Phase 4).
- Intel Macs, Linux and Windows.
- Ownership, lifetimes and MIR awareness, the project's longer-term goal.

### Install

Build from source: clone the repository, check out the `0.1.0-beta.1` tag and run `just install`, which builds a release binary signed with the debugger entitlement macOS requires. [Install and build](docs/guide/installation.mdx) has the requirements. There are no prebuilt or notarized binaries yet.

### Credits

Ferros is written and maintained by Jamal Lyons ([@JamalLyons](https://github.com/JamalLyons)), with AI coding agents (Claude, Cursor, Grok and Gemini) credited as co-authors on their commits. Dependency updates come from Dependabot and Renovate. Ferros draws on ideas from `gdb`, `lldb`, `rr`, `probe-rs` and `miri`.

[Unreleased]: https://github.com/JamalLyons/ferros/compare/0.1.0-beta.1...HEAD
[0.1.0-beta.1]: https://github.com/JamalLyons/ferros/releases/tag/0.1.0-beta.1
