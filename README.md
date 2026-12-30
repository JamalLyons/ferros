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

Ferros talks to the macOS kernel directly, reads the debug information Rust emits, and prints `Vec`, `HashMap`, `Option` and other Rust values readably, with no scripts to install. Use it from a full-screen terminal UI, a line prompt, your editor (VS Code, Zed, Neovim), or scripts and coding agents.

## Install

```bash
brew install jamallyons/tap/ferros
ferros report    # every check should say "pass"; run any fix it prints
```

Then debug any Rust program you have built:

```bash
ferros launch target/debug/my_app
```

To build from source, or if a check fails, see the [install guide](https://ferros.jamallyons.com/docs/installation/).

## Documentation

Everything else is at **[ferros.jamallyons.com/docs](https://ferros.jamallyons.com/docs/)**:

- [Walkthrough](https://ferros.jamallyons.com/docs/walkthrough/): a complete session from start to finish
- [Terminal UI](https://ferros.jamallyons.com/docs/tui/) and [command reference](https://ferros.jamallyons.com/docs/cli/)
- [Editor setup](https://ferros.jamallyons.com/docs/editors/) and [coding agents](https://ferros.jamallyons.com/docs/agents/)

## Status

Ferros 0.1 is the first release that is not a beta. It is still a young debugger, and it runs on macOS on Apple Silicon only: Linux, Windows and Intel Macs are not supported yet. [What v0.1 promises](https://ferros.jamallyons.com/docs/contract/) says what you can rely on, the [known issues](https://ferros.jamallyons.com/docs/known-issues/) list what it leaves out or can get wrong, and the [roadmap](https://ferros.jamallyons.com/docs/roadmap/) says what comes next.

## Community

Ask questions and follow releases on [Discord](https://discord.gg/THJnqmUSuC). Report bugs on [GitHub Issues](https://github.com/JamalLyons/ferros/issues) with the output of `ferros report`. Using Ferros on a real project? [Add your testimonial](https://github.com/JamalLyons/ferros/issues/new?template=testimonial.yml).

Contributions are welcome: start with [CONTRIBUTING.md](./CONTRIBUTING.md) and the [architecture guide](https://ferros.jamallyons.com/docs/architecture/).

## License

Apache License 2.0. See [LICENSE](./LICENSE).
