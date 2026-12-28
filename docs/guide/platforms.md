---
title: Platform support
description: Which operating systems and architectures Ferros supports, what the program you debug needs, and what is planned.
---

Ferros runs on **macOS on Apple Silicon (arm64)**. Linux and Windows are planned.

| Platform | Status |
| --- | --- |
| macOS, Apple Silicon (arm64) | Supported. |
| macOS, Intel (x86-64) | Not supported. |
| Linux | Planned. No work has started. |
| Windows | Planned. No work has started. |

## What the program you debug needs

- **Built for arm64 macOS.** A universal binary works if it includes an arm64 slice.
- **Built with debug information**, for source lines, stepping and values. Cargo's default `dev` profile has it. Adding `split-debuginfo = "packed"` keeps it in a `.dSYM` bundle next to the executable, which is the most reliable setup. Ferros can also find debug information embedded in the executable, in its own cache, or by running `dsymutil`; [Object files and DWARF](/docs/object-files/#where-ferros-finds-debug-information) explains the search order and how to fix a `no_debug_info` error.
- **No special signing.** Only Ferros itself needs to be signed.

System libraries are listed and their functions are named in backtraces, but Ferros does not load their debug information.

Pretty-printing of standard library types such as `Vec` and `HashMap` supports code built with Rust releases from roughly the last year. Values from code built with an older compiler still print, as raw fields with a note. A compiler newer than the last verified release gets a note once per run, with the start, the first stop or the first `locals`.

## For contributors

The rest of this page describes how platform support is tested and extended.

### Backends

`ferros-macos` is the only backend. Some x86-64 register code exists in it, but nothing tests it, which is why Intel Macs are listed as unsupported.

### What CI runs

- **macOS:** format, clippy, unit tests, and the arm64 integration suite, which launches and attaches to real fixture processes.
- **Ubuntu:** builds the workspace, tests `ferros-core` against the in-memory `MockBackend`, and checks the platform boundary. On Linux, `ferros-macos` compiles as an empty crate, so passing tests there prove nothing about macOS behavior.

Attach and launch are not run on Linux or Windows.

### Adding a platform

A new platform is a new crate, for example `crates/ferros-linux`, that implements three traits from `ferros-core`:

- `Backend` for process control,
- `ObjectFormat` for its object-file format (ELF for Linux, PE/COFF for Windows),
- `TargetRuntime` for its system libraries and signal frames.

Breakpoints, stepping, unwinding, DWARF and value formatting are reused unchanged. [How to Add a Platform](/docs/architecture/#how-to-add-a-platform) has the step-by-step checklist.
