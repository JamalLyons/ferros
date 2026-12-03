---
title: Getting started
description: Build Ferros from source on macOS Apple Silicon and open a first session.
sidebar:
  order: 1
slug: 2026-12-03/docs
---

This is the `2026-12-03` snapshot, taken when the docs site was added. It is not a release. **Latest** tracks the `trunk` branch. Ferros is pre-1.0 and is not published to crates.io.

Ferros is a debugger for Rust on macOS Apple Silicon, written in Rust. It is early. Linux and Windows are not implemented.

## Requirements

* Rust 1.100.0 or newer, Edition 2024. [`rust-toolchain.toml`](https://github.com/JamalLyons/ferros/blob/trunk/rust-toolchain.toml) selects 1.100.0.
* macOS on Apple Silicon. That is the platform CI and development use.
* Xcode command-line tools, so a program can be signed and spawned.

Debugging another process needs the debugger entitlement. On Apple Silicon, Cargo's runner signs executables it launches. A binary you start yourself needs the steps in [Signing and permissions](/2026-12-03/docs/signing/).

## Build a session

From a clone of the repository:

```bash
cargo build -p ferros-tests --bin ferros-fixture-nested_calls
cargo run -p ferros -- launch \
  --command 'break level_a' --command continue --command bt \
  --command next --command step --command finish --command quit \
  target/debug/ferros-fixture-nested_calls
```

`next` (`n`) steps over calls, `step` (`s`) enters a callee after its prologue, `finish` returns to the caller, and `stepi` (`si`) executes one instruction. Other threads stay suspended during stepping. Any user breakpoint ends the step.

The [walkthrough](/2026-12-03/docs/walkthrough/) builds a small standalone program and runs a full session, including `locals`, `print`, and `globals`. The [command line](/2026-12-03/docs/cli/) lists the commands.

## Where the longer docs live

The repository remains the source of truth for contributor documents:

* [`docs/walkthrough.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/walkthrough.md) is copied into the walkthrough page by `website/scripts/sync-docs.mjs`.
* [`docs/architecture.md`](https://github.com/JamalLyons/ferros/blob/trunk/docs/architecture.md) is the full architecture guide. This site's [architecture](/2026-12-03/docs/architecture/) page is a short map and links back.
* [`ROADMAP.md`](https://github.com/JamalLyons/ferros/blob/trunk/ROADMAP.md) is the milestone checklist. This site's [roadmap](/2026-12-03/docs/roadmap/) page is the status summary.
* [`crates/ferros/README.md`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/README.md) is the full command reference.
