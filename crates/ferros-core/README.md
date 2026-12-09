# ferros-core

The portable debugging engine behind Ferros. It decides what to do (where breakpoints go, how to step, how to unwind the stack and format a value), and a platform crate's `Backend` carries it out on a real operating system. The engine itself contains no OS-specific code and no `unsafe`.

## Platform support

Each operating system is implemented in its own crate, which supplies a `Backend`, an
object-file format and a runtime.

| Platform | Crate |
| --- | --- |
| macOS (Apple Silicon) | [`ferros-macos`](../ferros-macos/), which also holds the debugger entitlement file (`ferros.entitlements`) |
| Linux | Planned |
| Windows | Planned |

## Usage

`Session` is the portable engine. It drives a `Box<dyn Backend>` from a platform crate,
paired with that platform's object-file format (`Session::new(backend, format)`) and,
optionally, its runtime (`Session::with_runtime`). On macOS, `ferros_macos::new_session`
builds all three:

```rust,no_run
use ferros_core::LaunchSpec;

// A Mach-O session over `MacOSBackend`, with the macOS runtime.
let mut session = ferros_macos::new_session()?;

// Launch a process, stopped before its first instruction. The arguments exclude argv[0].
session.launch(&LaunchSpec::new("/bin/echo").arg("Hello, world!"))?;

// Or attach to an existing process (requires permissions):
// session.attach(ferros_core::ProcessId::from(12345))?;

// Inspect the process
let regs = session.read_registers()?;
println!("Program counter: {}", regs.pc);

// Release it; it keeps running.
session.detach()?;
Ok::<(), ferros_core::DebuggerError>(())
```

This snippet is compiled as a doctest of `ferros-macos` (it needs that crate). A runnable
workflow over the scripted mock backend is the example at the top of the crate docs.

## Features

- Launching, attaching, detaching, resuming, interrupting and killing processes, with exit detection and signal pass-through.
- Software breakpoints by `file:line`, function or address, with hit counts, hit-count and value conditions, logpoints and Rust panic catchpoints.
- Instruction stepping, and source-line step over, into and out.
- Stack unwinding from compact unwind hints, DWARF call frame information and prologue and epilogue analysis, including signal frames and inlined frames.
- Symbols, line tables and function lookup from DWARF, with Rust demangling.
- Value inspection: locals, arguments, statics and `print` paths, formatted by Rust type with pretty-printers for standard library types.
- Register and memory reads and writes, thread and memory-region lists (arm64; the x86-64 register code is untested).
- Backend traces that can be recorded and replayed on any OS.

The [roadmap](https://ferros.jamallyons.com/docs/roadmap/) lists which tests cover each feature.
