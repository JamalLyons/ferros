---
title: Signing and permissions
description: Ad-hoc sign Ferros with the debugger entitlement so it can attach on macOS.
sidebar:
  order: 2
slug: 2026-12-03/docs/signing
---

On macOS, debugging another process needs the binary to be code-signed with the debugger entitlement. An ad-hoc signature is the verified path. The entitlement file is [`crates/ferros-macos/ferros.entitlements`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/ferros.entitlements) and the key is `com.apple.security.cs.debugger`. It allows `task_for_pid`, reading and writing another process's memory, and controlling its threads.

## Sign a binary you run yourself

From the repository root, after `cargo build -p ferros`:

```bash
just sign-debugger target/debug/ferros
```

The same signature without `just`:

```bash
codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - target/debug/ferros
```

On Apple Silicon, `.cargo/config.toml` points `cargo test`, `cargo nextest run`, `cargo run`, and doctests at `scripts/cargo-test-runner.sh`. That runner ad-hoc signs the executable before it starts, so the quick start in [Getting started](/2026-12-03/docs/) does not need a separate sign step. A binary you copy out of `target/` or invoke as `./target/debug/ferros` does.

## If attach or launch is denied

`task_for_pid` was denied usually means the binary is unsigned, or Developer Mode is off.

* Sign it with the command above, or run it through Cargo so the runner signs it.
* Check Developer Mode with `DevToolsSecurity -status`.

If launch does not return and the detail says the session timed out after 5 seconds, macOS is waiting for a Developer Tools Access prompt. Approve that dialog once in a desktop session. A machine with nobody at the screen cannot answer it. The contributor notes for that case, and for the test harness, are in [`CONTRIBUTING.md`](https://github.com/JamalLyons/ferros/blob/trunk/CONTRIBUTING.md).

Integration tests are signed by the same runner. `just test-integration` is the command that launches real fixtures. `just sign-debugger` is the command for a binary you debug with directly.
