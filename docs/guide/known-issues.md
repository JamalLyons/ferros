---
title: Known issues and limitations
description: What Ferros 0.1 beta does not support yet, platform and macOS signing limits, and how to report problems.
---

Ferros is in its 0.1 beta. This page lists what it cannot do yet, where macOS restricts debugging, and how to report bugs.

Every item below links to the documentation or GitHub issue that explains it. Questions are welcome on [Discord](https://discord.gg/THJnqmUSuC). For what works today, see the [roadmap](/docs/roadmap/).

## Platform limits

- **macOS on Apple Silicon (arm64) only.** `ferros-macos` is the only backend, and CI runs real-process integration tests only on arm64 macOS ([Platform support](/docs/platforms/)).
- **No Intel Macs (x86-64).** Some x86-64 register code exists in `ferros-macos`, but it is untested and unsupported ([Platform support](/docs/platforms/), [Roadmap](/docs/roadmap/)).
- **No Linux or Windows yet.** Both are planned, and `ferros-core` is platform-neutral, but no backend work has started ([Platform support](/docs/platforms/), [Roadmap](/docs/roadmap/)).
- **No pre-built notarized binaries yet.** Homebrew and `just install` build Ferros from source ([#757](https://github.com/JamalLyons/ferros/issues/757), [Install and build](/docs/installation/)).
- **Not on crates.io yet.** Publishing the public crates is tracked separately ([#1089](https://github.com/JamalLyons/ferros/issues/1089), [Install and build](/docs/installation/)).

## Signing and entitlements

- **Ferros must be signed to debug.** macOS grants `task_for_pid` access without `sudo` only to binaries signed with `com.apple.security.cs.debugger` ([Signing and permissions](/docs/signing/), [`ferros.entitlements`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/ferros.entitlements)).
- **Direct debug builds lose their signature on rebuild.** Homebrew, `just install`, and `cargo run` sign the binary for you, but running `target/debug/ferros` directly requires re-signing after each build ([Signing and permissions](/docs/signing/#why-the-debug-build-loses-its-signature)).
- **Developer Mode is required.** `DevToolsSecurity -status` must be enabled, and the first run can show a **Developer Tools Access** dialog ([Signing and permissions](/docs/signing/#troubleshooting)).

## SIP, hardened binaries, and `--resign`

- **SIP blocks hardened and Apple platform binaries.** macOS refuses every debugger on Apple platform binaries (such as `/bin/zsh`) and apps signed with the Hardened Runtime without `com.apple.security.get-task-allow`, even with the entitlement or `sudo` ([Signing and permissions](/docs/signing/#hardened-and-system-programs)).
- **Running protected processes stay out of reach.** A running process cannot be re-signed; the TUI Attach list marks it `[system protected]` ([Signing and permissions](/docs/signing/#hardened-and-system-programs)).
- **`ferros launch --resign` debugs a copy.** It copies the program into `$TMPDIR/ferros-resign`, ad-hoc signs the copy with only `get-task-allow`, and launches the copy without changing the original ([Signing and permissions](/docs/signing/#hardened-and-system-programs)).
- **Re-signed copies have limits.** A re-signed copy drops restricted entitlements and Hardened Runtime, does not re-sign helper binaries inside an app bundle, and does not copy an app bundle's `.dSYM` ([Signing and permissions](/docs/signing/#hardened-and-system-programs)).

## No expression evaluation

- **No `expr` command, function calls, or operators.** `print` reads DWARF and target memory without executing code in the target ([Inspecting values](/docs/values/#print), [Roadmap](/docs/roadmap/)).
- **`print` supports value paths only.** You can inspect locals, arguments, and statics, and reach inside them by field (`.field`, `.0`), by index (`[index]`), by map key (`[key]`), or through a pointer (`*`) ([Inspecting values](/docs/values/#print)).
- **Breakpoint conditions are path comparisons.** `break ... if ...` compares a path to an integer, boolean, char, or string; function calls, arithmetic, and floating-point comparisons are not supported ([Breakpoints](/docs/breakpoints/#stop-when-a-value-matches)).
- **Few hardware slots.** Hardware execution breakpoints (`break --hw`) are limited to Apple Silicon's 6 breakpoint slots, and hardware watchpoints to its 4 watchpoint slots ([Breakpoints](/docs/breakpoints/#hardware-breakpoints)).
- **Other value and register limits.** `globals` does not list thread-locals ([Inspecting values](/docs/values/#globals)), and `registers` does not yet display vector or floating-point registers ([Roadmap](/docs/roadmap/)).

## No MIR or borrow tracking

- **No ownership, lifetime, or MIR awareness yet.** Ferros debugs from DWARF and machine state; understanding Rust's MIR and borrow checker is a long-term goal ([Roadmap](/docs/roadmap/)).
- **`ferros-mir` is an empty placeholder.** The workspace reserves the crate for future compiler-IR integration, with no implementation yet ([Roadmap](/docs/roadmap/)).

## Child processes and `exec`

- **A program that replaces itself with one of macOS's own ends.** macOS protects programs such as `/bin/sh` and `/usr/bin/env` from debuggers. When the debugged process calls `exec` on one, macOS ends it with signal 5, and Ferros says so (one that blocked `SIGTRAP` lives on without the debugger). Other programs work ([Processes](/docs/processes/#programs-that-call-exec), [#1477](https://github.com/JamalLyons/ferros/issues/1477)).
- **Children are not followed.** Ferros debugs one process. Children it starts run without the debugger ([Processes](/docs/processes/#child-processes), [#1454](https://github.com/JamalLyons/ferros/issues/1454)).
- **A forked child can die after the session ends.** If it outlives the session and then reaches a breakpoint that was set when it was forked, it ends with `SIGTRAP` ([#1470](https://github.com/JamalLyons/ferros/issues/1470)).

## Async debugging

- **Tokio 1.x only for task discovery.** Ferros lists live Tokio 1.x tasks (`tasks`, `task <id>`, `bt --async`), shows await-aware backtraces, and steps over `.await`. This works in the REPL, `--json`, `ferros rpc`, editors and the TUI ([Async debugging](/docs/async/)).

  Tasks of other executors (`async-std`, `smol`, custom ones) are not discovered yet. Future pretty-printing and await-aware stepping still work for any Rust `async fn` or `async` block.

- **Tokio task names are not shown, and spawn locations need `--cfg tokio_unstable`.** Tokio 1.x does not keep task names in task memory (`task::Builder::name` goes only to a `tracing` span), so every task's name is empty. Spawn locations appear only when your program is built with `--cfg tokio_unstable` ([Async debugging](/docs/async/)).
- **Parked tasks cannot be stepped directly.** In DAP and the REPL, stepping acts on a running OS thread; stepping a parked task returns an error ([Async debugging](/docs/async/#editors-ferros-dap)).

## Open issues

- **Known bugs.** See the [open bug issues](https://github.com/JamalLyons/ferros/issues?q=is%3Aissue+is%3Aopen+label%3Abug) on GitHub for the current list, and search there before reporting a new one.
- **Tracked gaps.** Major missing features are tracked on GitHub: notarized macOS release binaries ([#757](https://github.com/JamalLyons/ferros/issues/757)), crates.io publishing ([#1089](https://github.com/JamalLyons/ferros/issues/1089)), and the overall milestone tracker ([#41](https://github.com/JamalLyons/ferros/issues/41)).

## Reporting problems

For questions, ask on the [Ferros Discord](https://discord.gg/THJnqmUSuC). For bugs, run `ferros report` before opening a [GitHub issue](https://github.com/JamalLyons/ferros/issues) ([Command reference](/docs/cli/)):

```sh
ferros report
ferros report --target ./target/debug/my_app
ferros report --json
```

- **What it checks.** It prints Ferros version and build info, host OS and tool versions, your binary's signature and debugger entitlement, Developer Mode, `system.privilege.taskport`, and SIP status, the `--target` program's architecture (with a warning for x86_64-only builds), plus a short GitHub Issues link (`--issue-url` for a prefilled one) ([Signing and permissions](/docs/signing/#troubleshooting)).
- **Safe to paste.** It runs without `sudo`, writes nothing, and redacts your home directory as `~`.
- **Attach logs or a trace when helpful.** `ferros find-logs` prints the log directory ([Install and build](/docs/installation/#logs)), and `FERROS_RECORD_TRACE=<path>` records low-level debugger operations as JSON lines for replay ([Command reference](/docs/cli/)).
