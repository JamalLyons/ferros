---
title: Platform support
description: Which operating systems and architectures Ferros supports, and what is planned.
---

| Platform | Status |
| --- | --- |
| macOS, Apple Silicon (arm64) | Supported. The only backend, `ferros-macos`. CI runs the integration suite here. |
| macOS, Intel (x86-64) | Not supported. x86-64 register code is carried in `ferros-macos` but untested. |
| Linux | Planned. No crate yet. |
| Windows | Planned. No crate yet. |

## What CI runs

- **macOS:** format, clippy, unit tests, and the arm64 integration suite, which launches and attaches to real fixture processes.
- **Ubuntu:** builds the workspace, tests `ferros-core` against the in-memory `MockBackend`, and checks the platform boundary. On Linux, `ferros-macos` compiles as an empty crate, so passing tests there prove nothing about macOS behavior.

Attach and launch are not run on Linux or Windows.

## Debuggee requirements

- Built for arm64 macOS, as a Mach-O executable or a universal binary with an arm64 slice.
- Built with debug information for source lines, stepping, and values. Ferros finds DWARF embedded in the executable, in an adjacent `<executable>.dSYM` bundle with a matching UUID, in its own cache, or by running `dsymutil`. Packed debug information (`split-debuginfo = "packed"`) keeps the dSYM next to the executable.
- System libraries in the shared cache are listed and named from their symbol tables. Their debug symbols are out of scope.

Value pretty-printers for standard library types support code compiled by Rust releases from about one year before the newest stable. Older code still prints, as raw fields with a note.

## Adding a platform

A new platform is a new crate, for example `crates/ferros-linux`, that implements three traits from `ferros-core`:

- `Backend` for process control,
- `ObjectFormat` for its object-file format (ELF for Linux, PE/COFF for Windows),
- `TargetRuntime` for its system libraries and signal frames.

Breakpoints, stepping, unwinding, DWARF, and value formatting are reused unchanged. [Architecture](/docs/architecture/) and [Object files and DWARF](/docs/object-files/) describe those boundaries. See [How to Add a Platform](/docs/architecture/#how-to-add-a-platform) for the step-by-step checklist.
