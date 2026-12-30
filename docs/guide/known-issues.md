---
title: Known issues and limitations
description: What Ferros v0.1 leaves out, what it can get wrong, where macOS restricts debugging, and how to report problems.
---

Ferros is in its 0.1 beta. This page lists what v0.1 leaves out, what it can get wrong, where macOS restricts debugging, and how to report bugs. What it does promise is in [What v0.1 promises](/docs/contract/).

Questions are welcome on [Discord](https://discord.gg/THJnqmUSuC).

## Platform limits

- **macOS on Apple Silicon (arm64) only.** `ferros-macos` is the only backend ([Platform support](/docs/platforms/)).
- **No Intel Macs (x86-64).** Some x86-64 register code exists in `ferros-macos`, but it is untested and unsupported.
- **No Linux or Windows yet.** Linux (x86-64 and arm64) is next; no backend work has started ([Roadmap](/docs/roadmap/)).
- **No pre-built notarized binaries yet.** Homebrew and `just install` build Ferros from source ([#757](https://github.com/JamalLyons/ferros/issues/757), [Install and build](/docs/installation/)).
- **Not on crates.io yet** ([#1089](https://github.com/JamalLyons/ferros/issues/1089)).
- **The platform interfaces are unstable.** The `Backend`, `ObjectFormat`, `TargetRuntime` and `Arch` traits of `ferros-core` may change in any release.

## Programs and builds Ferros cannot debug

- **Compilers older than Rust 1.92.** Standard library values print as their internal fields, with a note that names the release ([Inspecting values](/docs/values/#how-values-are-formatted)). A release newer than the last verified one gets a note too.
- **Cranelift.** A program compiled by rustc's Cranelift backend cannot be stopped by `file:line` or function name; the breakpoint stays pending and says so ([#1507](https://github.com/JamalLyons/ferros/issues/1507)).
- **`split-debuginfo = "off"`.** rustc deletes the debug information after linking, so there are no lines or values. Use `"packed"` or `"unpacked"` ([Fixing `no_debug_info`](/docs/object-files/#fixing-no_debug_info)).
- **Programs that macOS protects** ([below](#sip-hardened-binaries-and---resign)). This includes a debugged program that calls `exec` on one, such as `/bin/sh` or `/usr/bin/env`: macOS ends it with signal 5 and Ferros says why. Without a debugger it would run on ([#1477](https://github.com/JamalLyons/ferros/issues/1477)).
- **Doctests.** `ferros test` does not debug them ([#1457](https://github.com/JamalLyons/ferros/issues/1457)).
- **Arguments that are not UTF-8** are refused ([#1459](https://github.com/JamalLyons/ferros/issues/1459)).
- **A project with its own Cargo runner** is refused by `ferros run` and `ferros test` ([Command reference](/docs/cli/#subcommands)). `ferros launch` on the built program works.

## Signing and entitlements

- **Ferros must be signed to debug.** macOS grants `task_for_pid` access without `sudo` only to binaries signed with `com.apple.security.cs.debugger` ([Signing and permissions](/docs/signing/), [`ferros.entitlements`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/ferros.entitlements)).
- **Direct debug builds lose their signature on rebuild.** Homebrew, `just install`, and `cargo run` sign the binary for you, but running `target/debug/ferros` directly requires re-signing after each build ([Signing and permissions](/docs/signing/#why-the-debug-build-loses-its-signature)).
- **Developer Mode is required.** `DevToolsSecurity -status` must be enabled, and the first run can show a **Developer Tools Access** dialog ([Signing and permissions](/docs/signing/#troubleshooting)).

## SIP, hardened binaries, and `--resign`

- **SIP blocks hardened and Apple platform binaries.** macOS refuses every debugger on Apple platform binaries (such as `/bin/zsh`) and apps signed with the Hardened Runtime without `com.apple.security.get-task-allow`, even with the entitlement or `sudo` ([Signing and permissions](/docs/signing/#hardened-and-system-programs)).
- **Running protected processes stay out of reach.** A running process cannot be re-signed; the TUI Attach list marks it `[system protected]`.
- **`ferros launch --resign` debugs a copy.** The copy loses restricted entitlements and Hardened Runtime, helper programs inside an app bundle are not re-signed, and a bundle's `.dSYM` is not copied ([Signing and permissions](/docs/signing/#hardened-and-system-programs)).

## What Ferros can show wrong

- **A moved or dropped variable still prints its old memory.** Ferros cannot tell from the debug information that it is gone, so it can print freed memory as if it were the value.
- **Debug information can be wrong**, and Ferros then shows the wrong value.
- **A trait object can print as the wrong type** when two versions of a crate have a type of the same name and one was built with less debug information ([#1505](https://github.com/JamalLyons/ferros/issues/1505)).
- **In an optimized build, a trait object marked `(type inferred from vtable methods)` can name another type** ([Trait objects](/docs/values/#trait-objects)).
- **A source map for `.` can show another project's file** with no warning, when `--source-map .=` or `[source.map]` names a directory that has a file of the same path ([#1522](https://github.com/JamalLyons/ferros/issues/1522)).
- **A watchpoint stop can come one instruction late** when another thread stops at the same moment ([#1516](https://github.com/JamalLyons/ferros/issues/1516)).
- **In C code, a `goto *p` to a bad address can be reported at the line of an earlier call** ([Crashes](/docs/processes/#crashes), [#1520](https://github.com/JamalLyons/ferros/issues/1520)).

## Where Ferros does not say why

- **`globals` says `No statics.`** in a build that records none, such as `debug = 1` or `"line-tables-only"` ([#1508](https://github.com/JamalLyons/ferros/issues/1508)).
- **A trait object can print as two addresses**, with no reason ([Trait objects](/docs/values/#trait-objects), [#1502](https://github.com/JamalLyons/ferros/issues/1502), [#1551](https://github.com/JamalLyons/ferros/issues/1551)).
- **In a build with line tables only, some function names stay short**, and a breakpoint on the full name stays pending as if the name were wrong ([Function names with line tables only](/docs/object-files/#function-names-with-line-tables-only), [#1552](https://github.com/JamalLyons/ferros/issues/1552)).
- **Selecting a caller's frame in an edited source file gives no warning** ([#1506](https://github.com/JamalLyons/ferros/issues/1506)).
- **Debug information that cannot be read is skipped**, and a breakpoint there stays pending without saying so ([#1446](https://github.com/JamalLyons/ferros/issues/1446)).
- **Source text can be missing**: standard library lines in ordinary builds, and in some front ends files whose recorded path is relative ([#1443](https://github.com/JamalLyons/ferros/issues/1443)).

## Breakpoints

- **A breakpoint can be missed after `siglongjmp`.** A signal interrupts a thread at a breakpoint, its handler hits a breakpoint that does not stop (a condition that is not met, or a logpoint), and the handler leaves with `siglongjmp`: the next arrival at the first breakpoint is not reported ([#1542](https://github.com/JamalLyons/ferros/issues/1542)).
- **A full path that the build recorded still finds that file** after a symbolic link in it points somewhere else. If the program also has the file it now points to, the breakpoint is refused as ambiguous.
- **In a build with shortened paths and no map, a full path does not match a recorded path that has `..`.** Pass [`--source-map`](/docs/object-files/#source-files-of-a-trim-paths-build).
- **A library breakpoint fails when the main program's file was deleted or replaced** while it ran ([#1468](https://github.com/JamalLyons/ferros/issues/1468)).
- **Few hardware slots.** `break --hw` is limited to Apple Silicon's 6 breakpoint slots, and watchpoints to its 4 ([Breakpoints](/docs/breakpoints/#hardware-breakpoints)).

## Running programs

- **`SIGKILL` (`kill -9`) of Ferros ends the program it was debugging**, even one it only attached to ([Ending the session](/docs/processes/#ending-the-session)).
- **`continue` does not pass `SIGINT` or `SIGTSTP` on**, so the program's handler does not run. `handle SIGINT pass` delivers it ([Signals](/docs/processes/#signals)).
- **The program's `SIGSEGV`, `SIGBUS`, `SIGILL` and `SIGFPE` handlers do not run** for a crash that Ferros stops at, and its `SIGTRAP` handler does not run for a trap instruction of its own ([Crashes](/docs/processes/#crashes)).
- **An `exec` from a second thread can rarely end in an `address ... is not mapped` error** instead of a stop. Seen once, on a CI runner ([#1550](https://github.com/JamalLyons/ferros/issues/1550)).
- **Children are not followed.** They run without the debugger ([Processes](/docs/processes/#child-processes)).
- **A forked child can die after the session ends** if it then reaches a place where a breakpoint was set when it was forked ([#1470](https://github.com/JamalLyons/ferros/issues/1470)).

## Not available

- **Operators and calls in expressions.** There is no `expr`. `print` reads a variable and reaches into it by field, index, key or `*` ([Inspecting values](/docs/values/#print)). Breakpoint conditions compare one path with a literal ([Breakpoints](/docs/breakpoints/#stop-when-a-value-matches)).
- **Changing a variable.** No command changes the program's memory or registers.
- **Core dumps.** Ferros debugs running processes only.
- **Thread-local variables.** Neither `print` nor `globals` shows them.
- **Attaching by name.** `ferros attach` takes a process id. The `ferros tui` list can be searched by name.
- **Vector and floating-point registers** are not listed by `registers`.
- **Ownership, lifetimes and MIR** are not shown ([Roadmap](/docs/roadmap/)).

## Editors

Through `ferros dap` there is no restart request, no `setVariable`, no data breakpoints (watchpoints), no input to the program (its stdin is `/dev/null`), and no starting a Cargo target: `launch` takes the path of a built program ([Editor integrations](/docs/editors/#what-works)).

## Async debugging

- **Task lists need Tokio 1.23 or newer.** Tasks of older Tokio and of other executors (`async-std`, `smol`, custom ones) are not listed. Futures still print and stepping over `.await` still works ([Async debugging](/docs/async/#requirements-and-tokio-support)).
- **`tasks` can list nothing when one binary has both a Tokio older than 1.23 and a current one**, and then says the program's Tokio is too old ([#1547](https://github.com/JamalLyons/ferros/issues/1547)).
- **Some tasks and waits are missing**: `spawn_blocking` work is not listed, and an await chain stops at `select!` and `join!` ([Current limitations](/docs/async/#current-limitations)).
- **No task names, and spawn locations need `--cfg tokio_unstable`** and Tokio 1.46.1 or newer ([Async debugging](/docs/async/#requirements-and-tokio-support)).
- **A parked task cannot be stepped** ([Editors](/docs/async/#editors-ferros-dap)).

## Open issues

- **Known bugs.** See the [open bug issues](https://github.com/JamalLyons/ferros/issues?q=is%3Aissue+is%3Aopen+label%3Abug) on GitHub, and search there before reporting a new one.
- **Tracked gaps.** The overall milestone tracker is [#41](https://github.com/JamalLyons/ferros/issues/41).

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
