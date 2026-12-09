---
title: Signing and permissions
description: Why Ferros needs the debugger entitlement, how to sign it, and what to do when macOS denies access.
---

macOS does not let one process control another without permission. Ferros calls `task_for_pid` to get the target's task port, then reads and writes its memory and controls its threads through that port. macOS allows this only for root, or for a binary signed with the `com.apple.security.cs.debugger` entitlement.

The entitlement file is [`crates/ferros-macos/ferros.entitlements`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/ferros.entitlements). An ad-hoc signature with it is the verified path. Running Ferros with `sudo` is not needed.

## Binaries Cargo runs are signed for you

On arm64 macOS, [`.cargo/config.toml`](https://github.com/JamalLyons/ferros/blob/trunk/.cargo/config.toml) sets [`scripts/cargo-test-runner.sh`](https://github.com/JamalLyons/ferros/blob/trunk/scripts/cargo-test-runner.sh) as the target runner. Cargo hands it every executable it runs: `cargo run`, `cargo test`, `cargo nextest run`, and doctests. The script ad-hoc signs the executable with the entitlement, then executes it with the same arguments.

So `cargo run -p ferros -- launch ...` works with no separate step. When the signature needs to change, the runner signs a private copy kept next to the Cargo artifact, and reuses it until the executable or the entitlements file changes.

## Signing a binary you run yourself

A binary you start directly, such as `./target/debug/ferros` or a copy moved elsewhere, needs its own signature. From the repository root, after `cargo build -p ferros`:

```sh
just sign-debugger target/debug/ferros
```

The same signature without `just`:

```sh
codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - target/debug/ferros
```

`--sign -` makes an ad-hoc signature, so no certificate is needed. Rebuilding replaces the binary, so sign it again after each build. `just build-sign` builds the workspace and signs `target/debug/ferros` in one step.

`just install` avoids that cycle for a binary you start by path. It builds a release `ferros`, signs the installed copy, and writes it to `~/.cargo/bin/ferros` (override with `just install /other/path` or `FERROS_INSTALL_PATH`). A later debug rebuild does not replace that file. Editors should use it.

## Programs you debug

The entitlement goes on the debugger, not the target. Ferros launches the program with `posix_spawn`, suspended at its entry, or attaches to a process you already started.

## Troubleshooting

Run `just doctor` first. It checks the debugger signature and entitlement, the cargo runner's cached signed copies, the `system.privilege.taskport` authorization rule, Developer Mode, `_developer` group membership, and the local toolchains without sudo or changing anything.

### `task_for_pid` was denied

- **The binary is unsigned.** Sign it with the command above, or start it through `cargo run` so the runner signs it.
- **Developer Mode is off.** Check it:

  ```sh
  DevToolsSecurity -status
  ```

### Launch does not return within 5 seconds

If the error detail says the session did not return within 5 seconds, macOS is waiting for a **Developer Tools Access** authorization dialog. Approve it once in a desktop session.

> **Machines with nobody at the screen:** A CI runner or a remote machine cannot answer that dialog. The `integration-macos` job in [`.github/workflows/rust.yml`](https://github.com/JamalLyons/ferros/blob/trunk/.github/workflows/rust.yml) shows the setup step that removes it.

### Test switches

Three environment variables exist for diagnostics and to verify failure paths in the test harness:

- `FERROS_TEST_UNSIGNED=1` runs without the debugger entitlement, to exercise the permission-failure path.
- `FERROS_RUNNER_SKIP=1` execs the Cargo artifact unchanged without checking signatures (`just test` sets this).
- `FERROS_TEST_FORCE_FAIL=1` makes the harness fail on purpose with a running fixture, to check that it cleans up.

The full contributor troubleshooting notes (including `just doctor` and `just log-capture`) are in [`CONTRIBUTING.md`](https://github.com/JamalLyons/ferros/blob/trunk/CONTRIBUTING.md#-troubleshooting).
