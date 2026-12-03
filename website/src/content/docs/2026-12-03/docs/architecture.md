---
title: Architecture
description: How the CLI, the portable engine, the macOS backend, and the JSON
  contract fit together.
sidebar:
  order: 5
slug: 2026-12-03/docs/architecture
---

The full guide is [`docs/architecture.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/architecture.md). This page is the map. The accepted object-file decision is [ADR 0001](https://github.com/JamalLyons/ferros/blob/trunk/docs/adr/0001-object-file-boundary.md).

The verified engine launches a macOS arm64 process, stops, steps, prints a backtrace, and reads and formats the values in a selected frame. Ownership, lifetimes, and MIR are goals, not current behavior. `ferros-mir` is an empty crate, and the engine does not track borrows or lifetimes.

## Layers

1. **User interface.** The `ferros` CLI and its line-oriented REPL. `ferros-ui`, the terminal UI, is parked and excluded from the workspace. `ferros-mir` is empty.
2. **Engine.** `ferros-core` owns `Session` (breakpoints, stepping, symbols, values) and the `Backend` trait (launch, attach, registers, memory, threads, stops). It forbids `unsafe` and has no operating-system dependency. DWARF is read with gimli. Rust names are demangled with rustc-demangle.
3. **Platform.** `ferros-macos` is the only crate that uses `unsafe`, for Mach. It implements `Backend`, reads Mach-O with the `object` crate, and reports dyld's image list. There is no `ferros-linux` or `ferros-windows` crate.

```text
ferros  →  ferros-core  →  ferros-macos  →  XNU / Mach
```

`ferros-utils` is shared logging. Logs go to a file under `~/.ferros`, not the terminal.

## JSON contract

`ferros-protocol` holds JSON contract v1: serde types for request, response, event, and error envelopes (each tagged `"version": 1`), plus stop, error, breakpoint, frame, and variable payloads. It depends only on `ferros-core`, `serde`, and `serde_json`, and it does no I/O. The CLI does not emit these messages yet. A JSON-lines mode, a JSON-RPC mode, and a Debug Adapter Protocol adapter are later tasks of epic [#362](https://github.com/JamalLyons/ferros/issues/362). The design is [`docs/design/interface-layer.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/design/interface-layer.md).

The engine can also expand a value into a paged tree (`Session::variable_node`). The CLI does not have a tree command. `locals`, `print`, and `globals` are the reads a session exposes today.

## What a stop is

`Session::wait` returns a `StopEvent`: breakpoint, single-step, signal, fault, interrupted, exited, killed, or other. The macOS backend produces that event from a Mach exception-port loop. The controller publishes it to a front end. `ferros-protocol` can turn the same event into a JSON `stop` object, which no front end sends yet.

## Crates

| Crate | Role |
| --- | --- |
| `ferros` | CLI and REPL |
| `ferros-core` | Portable engine. No OS API, no `unsafe`. |
| `ferros-macos` | Mach backend and Mach-O. The only crate that uses `unsafe`. |
| `ferros-tests` | Integration harness and fixture programs |
| `ferros-utils` | Logging |
| `ferros-protocol` | JSON contract v1 types. No I/O. |
| `ferros-mir` | Reserved. Empty. |
| `ferros-ui` | Terminal UI. Parked, excluded from the workspace. |
