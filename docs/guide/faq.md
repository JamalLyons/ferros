---
title: Common questions
description: Why Ferros exists, how it differs from LLDB and GDB, where it runs, what it can evaluate, and how to contribute.
---

## Why build a new debugger when LLDB and GDB exist?

Both are large C and C++ codebases, with Rust support added through Python scripts. Ferros is Rust from the kernel interface up. The engine understands Rust types directly, and anyone who writes Rust can read, fix and extend it.

It does not wrap another debugger. Ferros receives the kernel's notifications when a program stops, reads the executable and its debug information, unwinds the stack and writes its own breakpoints. LLDB, GDB and debugserver are not used at any layer.

The trade-off is maturity. LLDB and GDB support many platforms and languages and carry years of edge cases; Ferros covers one platform and a growing set of features. The [comparison](https://ferros.jamallyons.com/compare/) goes feature by feature, and [Architecture](/docs/architecture/) shows how the parts fit.

## Does it run on Linux, Windows or Intel Macs?

Not yet. Ferros runs on macOS with Apple Silicon. The engine has no operating-system code in it, which CI enforces, so other backends can be added without touching it, but no work on Linux or Windows has started. Intel Mac code is carried but untested. See [Platform support](/docs/platforms/).

## Do I need sudo?

Not to run Ferros. macOS lets a process debug another only if it is signed with the debugger entitlement, and Homebrew signs Ferros when it installs it. On a new Mac, Developer Mode is off: `ferros report` flags it and prints the one-time fix, `sudo DevToolsSecurity -enable`. See [Signing and permissions](/docs/signing/).

## Which Rust versions does it support?

Standard library values print as Rust for releases from about one year back to the newest stable. Code from an older compiler shows its raw fields and a note naming the release, rather than a pretty form that might be wrong. For a release newer than the last one Ferros was verified with, a note says so once.

## Can it evaluate expressions?

`print` reads a local or a static and follows fields, tuple indexes, enum variants, list indexes, map keys and `*`. Arithmetic, function calls and a full `expr` command are not built yet. See [Inspecting values](/docs/values/#print).

## Can I debug async code?

Yes. Ferros prints futures by state, lists Tokio tasks, shows await-aware backtraces and steps across an `.await`, in the terminal UI, at the prompt and in editors. Task lists cover Tokio 1.23 or newer only. See [Async code](/docs/async/).

## Can I use it from my editor?

Yes, through `ferros dap`, a Debug Adapter Protocol server. Launch, attach, breakpoints, stepping, the stack and variables views, and hovers work in [VS Code, Zed and Neovim](/docs/editors/). There is no published VS Code extension yet.

## Does it understand ownership and lifetimes?

Not yet. Showing borrows, lifetimes and the compiler's MIR is a long-term goal on the [roadmap](/docs/roadmap/).

## How do I contribute?

Read [CONTRIBUTING.md](https://github.com/JamalLyons/ferros/blob/trunk/CONTRIBUTING.md), pick an [open issue](https://github.com/JamalLyons/ferros/issues), and land your change with an integration test that fails without it.
