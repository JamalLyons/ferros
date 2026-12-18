---
title: Known issues and limitations
description: What Ferros 0.1 beta does not support yet, platform and macOS signing limits, and how to report problems.
---

Ferros is in its 0.1 beta. This page lists what it cannot do yet, where macOS restricts debugging, and how to report bugs.

Every item below links to the documentation, test, or open issue that backs it. For what works today, see the [roadmap](/docs/roadmap/).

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
- **`ferros launch --resign` debugs a copy.** It copies the program into `$TMPDIR/ferros-resign`, ad-hoc signs the copy with only `get-task-allow`, and launches the copy without changing the original ([Signing and permissions](/docs/signing/#hardened-and-system-programs), [`tests/native/resign.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-tests/tests/native/resign.rs)).
- **Re-signed copies have limits.** A re-signed copy drops restricted entitlements and Hardened Runtime, does not re-sign helper binaries inside an app bundle, and does not copy an app bundle's `.dSYM` ([Signing and permissions](/docs/signing/#hardened-and-system-programs)).

## No expression evaluation

- **No `expr` command, function calls, or operators.** `print` reads DWARF and target memory without executing code in the target ([Inspecting values](/docs/values/#print), [Roadmap](/docs/roadmap/)).
- **`print` supports value paths only.** You can inspect locals, arguments, and statics via `.field`, `.0`, `[index]`, `[key]`, and `*` ([Inspecting values](/docs/values/#print)).
- **Breakpoint conditions are path comparisons.** `break ... if ...` compares a path to an integer, boolean, char, or string; function calls, arithmetic, and floating-point comparisons are not supported ([Breakpoints](/docs/breakpoints/#stop-when-a-value-matches)).
- **No hardware execution breakpoints.** Every breakpoint is a software trap ([#1088](https://github.com/JamalLyons/ferros/issues/1088), [Breakpoints](/docs/breakpoints/)). Hardware watchpoints work, up to Apple Silicon's 4-slot hardware limit ([Breakpoints](/docs/breakpoints/#watchpoints), [`tests/native/watchpoints.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-tests/tests/native/watchpoints.rs)).
- **Other value and register limits.** `globals` does not list thread-locals ([Inspecting values](/docs/values/#globals)), and `registers` does not yet display vector or floating-point registers ([Roadmap](/docs/roadmap/)).

## No MIR or borrow tracking

- **No ownership, lifetime, or MIR awareness yet.** Ferros debugs from DWARF and machine state; understanding Rust's MIR and borrow checker is a long-term goal ([Introduction](/docs/), [Roadmap](/docs/roadmap/)).
- **`ferros-mir` is an empty placeholder.** The workspace reserves the crate for future compiler-IR integration, with no implementation yet ([`crates/ferros-mir/src/lib.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-mir/src/lib.rs), [Roadmap](/docs/roadmap/)).

## Async debugging

- **Tokio 1.x only for task discovery.** Phase 4 async debugging (future state machines, Tokio 1.x task discovery, await-aware backtraces and stepping, REPL `tasks`/`task`/`bt --async`, JSON/RPC, DAP parked-task threads, and the TUI Async Tasks view) is implemented on `trunk` ([Async debugging](/docs/async/), [Roadmap](/docs/roadmap/)). Other executors (`async-std`, `smol`) are not yet discovered by `tasks`, though coroutine pretty-printing and await-aware stepping work for any Rust `async fn` or `async` block.
- **No Tokio task names, and spawn locations require `--cfg tokio_unstable`.** Tokio 1.x does not store task names in task memory (`task::Builder::name` goes only to a `tracing` span), and spawn locations are recorded only when the target is built with `--cfg tokio_unstable` ([`tests/native/async_tokio_unstable.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-tests/tests/native/async_tokio_unstable.rs)).
- **Parked tasks cannot be stepped directly.** In DAP and the REPL, stepping acts on a running OS thread; stepping a parked task returns an error ([Async debugging](/docs/async/#editors-ferros-dap)).

## Open issues

- **Live bug tracker.** Check [open bug issues](https://github.com/JamalLyons/ferros/issues?q=is%3Aissue+is%3Aopen+label%3Abug) on GitHub for newly reported bugs; none are currently open against the 0.1 beta.
- **Tracked gaps and epics.** Major missing features are tracked on GitHub: Phase 4 async debugging sign-off ([#1074](https://github.com/JamalLyons/ferros/issues/1074)), hardware execution breakpoints ([#1088](https://github.com/JamalLyons/ferros/issues/1088)), notarized macOS release binaries ([#757](https://github.com/JamalLyons/ferros/issues/757)), crates.io publishing ([#1089](https://github.com/JamalLyons/ferros/issues/1089)), and the overall milestone tracker ([#41](https://github.com/JamalLyons/ferros/issues/41)).

## Reporting problems

Run `ferros report` before opening an issue ([Command reference](/docs/cli/), [Signing and permissions](/docs/signing/#troubleshooting), [`crates/ferros/src/report.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/report.rs)):

```sh
ferros report
ferros report --target ./target/debug/my_app
ferros report --json
```

- **What it checks.** It prints Ferros version and build info, host OS and tool versions, your binary's signature and debugger entitlement, Developer Mode, `system.privilege.taskport`, and SIP status, the `--target` program's architecture (with a warning for x86_64-only builds), plus a short GitHub Issues link (`--issue-url` for a prefilled one) ([Signing and permissions](/docs/signing/#troubleshooting), [`crates/ferros/src/report.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/report.rs)).
- **Safe to paste.** It runs without `sudo`, writes nothing, and redacts your home directory as `~` ([Signing and permissions](/docs/signing/#troubleshooting), [`crates/ferros/src/report.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros/src/report.rs)).
- **Attach logs or a trace when helpful.** `ferros find-logs` prints the log directory ([Install and build](/docs/installation/#logs)), and `FERROS_RECORD_TRACE=<path>` records low-level debugger operations as JSON lines for replay ([Command reference](/docs/cli/)).
