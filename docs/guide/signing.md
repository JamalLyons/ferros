---
title: Signing and permissions
description: Why Ferros needs the debugger entitlement, how to sign it, and what to do when macOS denies access.
---

macOS does not let one program control another without permission. To debug a program, Ferros asks the kernel for that program's *task port* (with `task_for_pid`), a handle that lets it read and write the program's memory and pause and resume its threads. macOS only hands out task ports to programs running as root, or to programs signed with the `com.apple.security.cs.debugger` entitlement.

So Ferros has to be signed with that entitlement before it can debug anything. The entitlement file is [`crates/ferros-macos/ferros.entitlements`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/ferros.entitlements). The signature is *ad hoc*, which means no Apple developer certificate is needed. This page explains how signing happens, and what to do when it goes wrong.

## The short version

| How you run Ferros | What to do |
| --- | --- |
| `cargo run -p ferros -- ...` from the repository | Nothing. Cargo signs it for you. |
| An installed binary, for example from an editor | Nothing after `brew install jamallyons/tap/ferros`: the formula signs it. From a clone, run `just install` once; it installs a signed copy to `~/.cargo/bin/ferros`. |
| `target/debug/ferros` directly | Run `just sign-debugger target/debug/ferros` after every build. |
| Any other copy you start yourself, such as one from `cargo install --path crates/ferros` | Run `ferros setup` once. It signs that binary in place. |

Never run `ferros` under `sudo`. The only `sudo` a new Mac needs is the one-time `sudo DevToolsSecurity -enable`, which turns on Developer Mode; `ferros report` prints it when Developer Mode is off.

## Why the debug build loses its signature

`cargo build` and `cargo run` rewrite `target/debug/ferros` every time they rebuild it, and the new file has no entitlement. `cargo run` still works because it does not run that file: the repository's Cargo runner signs a private copy and runs the copy instead. Starting `target/debug/ferros` yourself after a rebuild fails with `task_for_pid() failed with KERN_FAILURE`.

That is why editors should point at an installed binary, from Homebrew or `just install`. A later debug build never replaces it.

## Binaries Cargo runs are signed for you

On arm64 macOS, [`.cargo/config.toml`](https://github.com/JamalLyons/ferros/blob/trunk/.cargo/config.toml) sets [`scripts/cargo-test-runner.sh`](https://github.com/JamalLyons/ferros/blob/trunk/scripts/cargo-test-runner.sh) as the target runner. Cargo hands it every executable it runs: `cargo run`, `cargo test`, `cargo nextest run`, and doctests. The script ad-hoc signs the executable with the entitlement, then executes it with the same arguments.

So `cargo run -p ferros -- launch ...` works with no extra step. When the signature needs to change, the runner signs a private copy kept next to the Cargo build output, and reuses it until the executable or the entitlements file changes.

## Signing a binary you run yourself

A binary you start directly, such as `./target/debug/ferros` or a copy you moved elsewhere, needs its own signature. From the repository root, after `cargo build -p ferros`:

```sh
just sign-debugger target/debug/ferros
```

The same signature without `just`:

```sh
codesign --entitlements crates/ferros-macos/ferros.entitlements --force --sign - target/debug/ferros
```

`--sign -` makes an ad-hoc signature, so no certificate is needed. Rebuilding replaces the binary, so sign it again after each build. `just build-sign` builds the workspace and signs `target/debug/ferros` in one step.

`just install` avoids that cycle. It builds a release `ferros`, signs it, and writes it to `~/.cargo/bin/ferros` (pass a path, as in `just install /other/path`, or set `FERROS_INSTALL_PATH` to install elsewhere). A later debug build does not replace that file, so editors should use it.

## Letting ferros sign itself

`ferros setup` signs the `ferros` binary you run it with, wherever it is installed. The entitlements file is built into the binary, so this works without a clone of the repository:

```sh
ferros setup
```

It writes the entitlements to a temporary file and signs its own executable with this command:

```sh
codesign --force --sign - --entitlements <file> <ferros>
```

That needs `codesign` from the Xcode command-line tools, which building Rust on macOS already requires, and no `sudo`. Running it again is a no-op: when the binary's signature already grants `com.apple.security.cs.debugger`, it says so and changes nothing.

It refuses a binary that you cannot write, and a Homebrew install. For Homebrew, run `brew reinstall ferros` instead, which restores the formula's signature.

`ferros report` tells you when you need this. It names `ferros setup` as the fix when an installed binary outside Homebrew and outside a Cargo `target/` directory lacks the entitlement.

`ferros setup` only signs the binary it is run as. A rebuild still replaces `target/debug/ferros` with an unsigned file, so the debug-build steps above still apply.

## Programs you debug

The program you debug needs no signature or special build settings. The entitlement goes on the debugger, not the target. Ferros either launches the program itself, paused before its first instruction, or attaches to a process you already started.

### Hardened and system programs

Two kinds of program refuse every debugger while System Integrity Protection is on, even one with the entitlement, and even under `sudo`:

- a program signed with the Hardened Runtime and without the `com.apple.security.get-task-allow` entitlement (most notarized apps, such as terminal emulators and editors you download), and
- an Apple platform binary, such as `/bin/zsh`, `/bin/bash` or `/bin/echo`.

Launching one fails with `Permission denied: task_for_pid() failed`, and the TUI's Attach list marks a running one `[system protected]`. No entitlement Ferros can hold changes that, and Ferros never turns SIP off.

What does work is debugging a copy. `ferros launch --resign <program>` (also `ferros rpc launch --resign`) copies the program, signs the copy ad hoc with only `get-task-allow`, and launches the copy:

```sh
ferros launch --resign /bin/zsh -- -c 'echo hi'
ferros launch --resign /Applications/Ghostty.app
```

- The original is only read, never changed. Ferros reports `note: debugging a re-signed copy of <program>: <copy>` on stderr (or in the Console pane in TUI mode), and the program sees the copy's path as its own.
- Copies live in `ferros-resign` under the per-user temporary directory (`FERROS_RESIGN_DIR` overrides it), one per program path and version: launching an unchanged program again reuses its copy, and a rebuilt one gets a new copy. For an app bundle only the main executable counts, so after updating just a bundle's frameworks or resources, remove its copy to get a fresh one. Ferros does not delete old copies; remove the directory when you like.
- For a plain executable, a `<program>.dSYM` next to it is copied too, so the copy keeps its debug information. A bundle's dSYM is not copied.
- An app bundle (`X.app`, or the executable in its `Contents/MacOS`) is copied whole, so the copy still finds its frameworks and resources. Only the bundle's main executable is re-signed; helper programs it starts keep their own signatures and still refuse debuggers.
- The copy has none of the original's other entitlements and no Hardened Runtime. Library validation is off in the copy, so libraries signed by the original's team still load. A program that depends on a restricted entitlement (an app group, a keychain group, an Apple-private one) may lose that capability or refuse to start.
- A running process cannot be re-signed. To debug a `[system protected]` program, launch a copy of it; the running original stays out of reach.

In the TUI launcher, the Launch tab's `Resign copy` toggle launches a re-signed copy of the program typed in, and `Ctrl-O` on a `[system protected]` Attach row launches a re-signed copy of that process's program ([Pick a target](/docs/tui/launch/#pick-a-target-ferros-tui)).

## Troubleshooting

If an installed `ferros` hits a bug or a permission error, run `ferros report`. It needs no `sudo`, writes nothing, and redacts your home directory as `~`. It checks:

- the running binary's signature and debugger entitlement,
- Developer Mode,
- the macOS rule that controls debugging, `system.privilege.taskport`,
- System Integrity Protection (SIP).

The output ends with a short GitHub Issues link to paste it into. These flags change it:

| Flag | Effect |
| --- | --- |
| `--target <binary>` | Also inspects the program you were debugging. Prints its CPU architecture and warns when it has no arm64 slice (an x86_64-only build). |
| `--json` | Prints machine-readable output. |
| `--issue-url` | Prints a prefilled issue URL instead of the short link. |

If you have a clone of the repository, run `just doctor` first. It checks the debugger's signature and entitlement, Developer Mode, the macOS authorization rule that controls debugging, your `_developer` group membership, and your toolchains. It needs no sudo and changes nothing, and for each problem it prints the command that fixes it.

### `task_for_pid` was denied

- **The binary is not signed with the debugger entitlement.** Run `ferros report` to confirm, or look for `com.apple.security.cs.debugger` in the signature yourself:

  ```sh
  codesign -d --entitlements - "$(command -v ferros)"
  ```

  The fix depends on where the binary came from:

  - **Homebrew:** `brew reinstall ferros` rebuilds and re-signs `/opt/homebrew/bin/ferros`.
  - **Any other installed copy:** run `ferros setup`.
  - **A clone:** `target/debug/ferros` loses its signature on every rebuild. Sign it with `just sign-debugger target/debug/ferros`, run it through `cargo run`, or use the copy from `just install`.
- **Developer Mode is off.** Check it and enable it if disabled:

  ```sh
  DevToolsSecurity -status
  sudo DevToolsSecurity -enable
  ```
- **Running over SSH (no graphic session).** Even with a valid signature and Developer Mode enabled, macOS's default `system.privilege.taskport` rule requires approving a **Developer Tools Access** dialog, which cannot be shown without a desktop session. Either run Ferros once from a desktop session to approve the dialog, or allow headless debugging:

  ```sh
  sudo security authorizationdb write system.privilege.taskport allow
  ```

  Run `ferros report` to confirm the `taskport rule` check.

### Launch does not return within 5 seconds

If a launch or attach is still waiting after 5 seconds, `ferros` prints `note: still waiting for macOS to allow debugging; look for a Developer Tools Access dialog` and keeps waiting; it is a reminder, not a timeout. macOS is waiting for you to approve a **Developer Tools Access** dialog, which may be hidden behind other windows. Approve it once and it will not ask again. Ctrl-C stops the wait.

Ferros's own integration tests do give up: their harness fails with `Session::launch did not return within 5s` for the same cause.

> **Machines with nobody at the screen:** On a CI runner, or a Mac you reach over SSH, nobody can answer that dialog. The `integration-macos` job in [`.github/workflows/rust.yml`](https://github.com/JamalLyons/ferros/blob/trunk/.github/workflows/rust.yml) shows the setup step that removes it.

### For contributors: test switches

These environment variables only matter when working on Ferros's own test suite. They exist for diagnostics and to test the harness's failure paths:

- `FERROS_TEST_UNSIGNED=1` runs without the debugger entitlement, to exercise the permission-failure path.
- `FERROS_RUNNER_SKIP=1` execs the Cargo artifact unchanged without checking signatures (`just test` sets this).
- `FERROS_TEST_FORCE_FAIL=1` makes the harness fail on purpose with a running fixture, to check that it cleans up.

The full contributor troubleshooting notes, including every `just doctor` check and `just log-capture`, are in [`CONTRIBUTING.md`](https://github.com/JamalLyons/ferros/blob/trunk/CONTRIBUTING.md#troubleshooting).
