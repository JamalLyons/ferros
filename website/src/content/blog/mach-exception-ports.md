---
title: 'Debugging Rust on a Mac without LLDB: Mach exception ports'
description: 'How Ferros launches, stops, and controls a Rust process on macOS arm64 directly on top of posix_spawn, task_for_pid, and Mach exception ports.'
pubDate: 2026-12-19
author: 'Jamal Lyons'
tags: ['deep-dive', 'macos', 'mach']
draft: true
---

<!--
DRAFT — Agent-generated from `docs/guide/processes.mdx` and `crates/ferros-macos/`.
Keep `draft: true` until Jamal rewrites in his own voice and approves for publication.
-->

Most debuggers on macOS do not talk to the kernel themselves. They wrap LLDB, or they speak GDB's
remote protocol to Apple's `debugserver`. That works, right up until you want to understand why a
stop hung, why a signal got swallowed, or why Rust types look like C++ templates.

Ferros takes the other route: no LLDB, no GDB, no `debugserver`. Everything above XNU is Rust in
this repository. The portable engine (`ferros-core`) decides *what* to do — where breakpoints go,
how to step, how to unwind a stack — and `ferros-macos` implements the OS mechanism underneath.

This post walks through how a session actually controls a process on Apple Silicon, from
`ferros launch` to `detach`, using the same Mach primitives `debugserver` uses under the hood. For
the user-facing commands, see [Processes and sessions](/docs/processes/).

## Why `ptrace` is not enough on macOS

If you have written a debugger on Linux, you start with `ptrace`: `PTRACE_TRACEME`,
`PTRACE_PEEKDATA`, `PTRACE_GETREGS`, `waitpid`. On macOS, Darwin's `ptrace` does almost none of
that. It cannot read registers, it cannot read or write target memory, and it does not deliver
breakpoint traps through `waitpid` the way Linux does.

Instead, XNU splits process control across three interfaces:

- **`posix_spawn`** to start a child process already suspended before its first instruction runs.
- **Mach task and thread ports** (`task_for_pid`, `mach_vm_read_overwrite`, `vm_write`,
  `thread_get_state`, `task_suspend`) to inspect memory and registers and freeze execution.
- **Mach exception ports** (`task_swap_exception_ports` + `mach_msg`) to receive hardware traps,
  faults, and — with one small `ptrace` call — Unix signals on a single receive port.

## 1. Starting stopped with `posix_spawn`

When you run `ferros launch ./target/debug/my-app`, the program must stop at its entry point before
any of its code executes, so you can set breakpoints (or let `--stop-at-main` run to `main`) before
anything happens.

In [`crates/ferros-macos/src/launch.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/src/launch.rs),
Ferros spawns the target with `posix_spawn` and `POSIX_SPAWN_START_SUSPENDED`. The kernel creates
the process, maps the image, and leaves it suspended with a suspend count of 1.

Three other spawn flags matter in practice:

- **`POSIX_SPAWN_CLOEXEC_DEFAULT`**: the child inherits only file descriptors 0, 1, and 2 (each
  explicitly opened or marked with `posix_spawn_file_actions_addinherit_np`). Every other debugger
  descriptor is closed at `exec`. Without this, a pipe created on another thread before its
  close-on-exec flag is set can leak its write end into the child, so the reader never sees EOF.
- **`POSIX_SPAWN_SETSIGDEF`** (all signals) and **`POSIX_SPAWN_SETSIGMASK`** (empty set): an
  ignored signal stays ignored across `exec`, and the signal mask is inherited. Resetting both keeps
  whatever Ferros's own parent shell ignored or blocked from breaking the debuggee — for example, a
  background program reading the terminal needs `SIGTTIN` delivered rather than ignored.

## 2. Taking the Mach task port

With a PID in hand — either freshly spawned or passed to `ferros attach <pid>` — Ferros asks the
kernel for a Mach send right to the target's task port:

```rust
let mut task: mach_port_t = 0;
let result = ffi::task_for_pid(mach_task_self(), pid.raw() as c_int, &raw mut task);
```

This is the single call that requires the `com.apple.security.cs.debugger` entitlement (or root,
which Ferros never asks you to use). If `task_for_pid` returns `KERN_FAILURE`, Ferros checks
`kill(pid, 0)` to distinguish a missing process (`ESRCH`) from a denied entitlement, so you get an
actionable `permission_denied` error pointing at `ferros report` rather than a generic Mach error
code. See [Signing and permissions](/docs/signing/) for how the Homebrew formula and `ferros setup`
handle signing.

Once Ferros holds the task port, `task_threads(task, ...)` enumerates the target's threads, and
memory reads (`mach_vm_read_overwrite`), code writes (`mach_vm_protect` + `vm_write`), and arm64
register access (`thread_get_state` / `thread_set_state` with `ARM_THREAD_STATE64`) all go through
Mach ports.

## 3. Installing a Mach exception port

Next, [`start_exception_handler`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/src/task/handler.rs)
allocates a Mach receive port in Ferros's own task, inserts a send right, and swaps it onto the
target with `task_swap_exception_ports`:

- **Mask:** `EXC_MASK_BREAKPOINT | EXC_MASK_BAD_ACCESS | EXC_MASK_BAD_INSTRUCTION | EXC_MASK_ARITHMETIC | EXC_MASK_SOFTWARE`.
- **Behavior:** `EXCEPTION_DEFAULT | MACH_EXCEPTION_CODES`. Setting `MACH_EXCEPTION_CODES` tells
  XNU to send `mach_exception_raise` (MIG message id `2405`) with 64-bit exception codes instead of
  the legacy 32-bit `exception_raise`.
- **Saved ports:** `task_swap_exception_ports` returns whatever exception ports were previously
  installed on the task. Ferros keeps them so `detach` can put them back instead of leaving the
  process without its original crash handlers.

From that moment on, when any thread in the target hits an arm64 `brk` instruction, finishes a
hardware single-step, trips a hardware watchpoint, or dereferences a bad address, XNU freezes that
thread and sends a `mach_exception_raise` Mach message to Ferros's receive port.

## 4. Routing Unix signals through the same port

Hardware exceptions now arrive on the Mach port, but Unix signals (`SIGINT`, `SIGSEGV`, `SIGTTIN`,
`SIGTERM`) do not — unless you tell Darwin to route them there.

That is the one place Ferros uses `ptrace`:

```rust
ptrace(PT_ATTACHEXC, pid, 0, 0);
```

`PT_ATTACHEXC` asks XNU to deliver every Unix signal aimed at the target as a Mach `EXC_SOFTWARE`
exception with `codes[0] == EXC_SOFT_SIGNAL` (`0x10003`) and `codes[1]` set to the signal number.

There is a subtle interaction with `POSIX_SPAWN_START_SUSPENDED` here: Darwin's `PT_ATTACHEXC`
consumes a pre-existing task suspend and immediately generates a private `SIGSTOP` exception.
Ferros arms an internal handshake before calling `PT_ATTACHEXC`, waits for that private `SIGSTOP`,
suppresses it with `ptrace(PT_THUPDATE, pid, thread_port, 0)` (note that Darwin overloads the `addr`
argument of `PT_THUPDATE` to carry a Mach thread port name, not a memory address), and holds the
task stopped with its own `task_suspend`.

When a real signal arrives later during a session, `PT_THUPDATE` is how Ferros decides whether the
next `continue` forwards the signal to the program or suppresses it (as Ferros does for `SIGINT` and
`SIGTSTP`; see [Signals](/docs/processes/#signals)).

## 5. The exception loop and why you cannot leave replies hanging

A dedicated background thread (`ferros-mac-exc`) runs the Mach receive loop in
[`crates/ferros-macos/src/exception/run.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/src/exception/run.rs).
When a `mach_exception_raise` message arrives:

1. The loop suspends the whole task (`task_suspend`) so sibling threads stop alongside the thread
   that tripped the exception.
2. It translates the raw Mach exception and 64-bit codes into a platform-neutral `StopEvent` in
   [`crates/ferros-macos/src/exception/event.rs`](https://github.com/JamalLyons/ferros/blob/trunk/crates/ferros-macos/src/exception/event.rs):

| Mach exception | Codes | `StopEvent` |
| --- | --- | --- |
| `EXC_BREAKPOINT` | `[EXC_ARM_BREAKPOINT, 0]` | `SingleStep` |
| `EXC_BREAKPOINT` | `[EXC_ARM_DA_DEBUG, addr]` | `Watchpoint { address }` |
| `EXC_BREAKPOINT` | any other (e.g. `brk` trap) | `Breakpoint { pc }` |
| `EXC_BAD_ACCESS` | fault codes | `Fault(MemoryAccess)` |
| `EXC_BAD_INSTRUCTION` | fault codes | `Fault(IllegalInstruction)` |
| `EXC_ARITHMETIC` | fault codes | `Fault(Arithmetic)` |
| `EXC_SOFTWARE` | `[EXC_SOFT_SIGNAL, sig]` | `Signal { signal }` |

3. It sends the `StopEvent` over an `mpsc` channel to `Session::wait`.

Two details in that loop are worth calling out because they bite almost every macOS debugger:

**Answering exceptions so `SIGKILL` still works.** It is tempting to leave a `mach_exception_raise`
message unanswered while the user sits at the prompt, and reply only on `continue`. On XNU, an
unanswered exception holds the thread inside the kernel exception path where an external `SIGKILL`
is deferred. Instead, Ferros suspends the task with `task_suspend`, suppresses the pending signal
state via `PT_THUPDATE`, and replies to the Mach exception while keeping the task suspended. If
someone kills the debuggee externally while it sits at a breakpoint, the kernel can terminate it
immediately.

**Waking `mach_msg` without polling.** While the target is stopped, the exception thread still needs
to receive both newly arriving exceptions and commands from the backend (`Continue`, `Shutdown`).
Rather than sleeping on a receive timeout on every resume or instruction step, `wake_loop` sends a
header-only Mach message (`msgh_id = 0x6665_7272`, ASCII `"ferr"`, outside the MIG `mach_exc`
subsystem range `2405..=2407`) to the same receive port. `mach_msg` wakes immediately, sees the
sentinel ID, and processes the command.

## 6. Clean detach and keeping Mach out of the engine

When you run `detach` (or `quit` on an attached process), the order of teardown matters:

1. Remove every software breakpoint trap from target memory and undo any thread-level holds or
   single-step state.
2. Send a private `SIGSTOP` handshake and call `ptrace(PT_DETACH, pid, 0, 0)` while the tracee is
   waiting in that signal exception (XNU returns `EBUSY` if `PT_DETACH` is called outside a signal
   exception).
3. Restore the saved exception ports onto the target task, so any new exception goes back to its
   original handler.
4. Send `Shutdown` to `ferros-mac-exc` and wake the loop so it replies to every held exception
   (including the private `SIGSTOP`, which XNU now delivers as an ordinary job-control stop in state
   `T`) and drains anything still queued on the port *before* calling `mach_port_destroy`. Destroying
   a port with unread exception messages turns them into unhandled exceptions, which can crash a
   process you were trying to release.
5. Balance any remaining `task_suspend`s with `task_resume`, and send `SIGCONT` once the job-control
   stop lands — or leave the process in state `T` for `detach --suspended`.

Everything above lives strictly inside `crates/ferros-macos` — the only crate in the workspace
allowed to use `unsafe`. Above the `Backend` trait, `ferros-core` only ever sees `StopEvent`,
`read_memory`, `write_memory`, and registers. It does not even know what a Mach port is, and
`just check-boundary` enforces that boundary on every commit. See [Architecture](/docs/architecture/)
for the full crate map and [Breakpoints](/docs/breakpoints/) for how `Session` layers software
breakpoints and serial step-over on top of `StopEvent::Breakpoint`.

## Try it

If you are on an Apple Silicon Mac, you can install the 0.1 beta with Homebrew and run a session on
your own Rust binary:

```sh
brew install jamallyons/tap/ferros
ferros report
ferros launch --stop-at-main ./target/debug/your-app
```

See the [install guide](/docs/installation/) and the [walkthrough](/docs/walkthrough/) to get
started, or browse [`crates/ferros-macos/src/exception/`](https://github.com/JamalLyons/ferros/tree/trunk/crates/ferros-macos/src/exception)
if you want to read the exception loop directly.
