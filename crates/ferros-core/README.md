# ferros-core

Portable debugging engine for Ferros. No OS-specific code and no `unsafe`. `Session` applies policy; a platform crate supplies a `Backend`.

## Platform Support

`ferros-core` holds no OS-specific code and no `unsafe`. Each operating system is
implemented in its own crate.

### macOS

Implemented by [`ferros-macos`](../ferros-macos/), which also holds the debugger
entitlement file (`ferros.entitlements`) and the macOS requirements.

### Linux

⏳ Coming soon

### Windows

⏳ Coming soon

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

- ✅ Process launching and attaching
- ✅ Register reading and writing (ARM64; x86_64 untested)
- ✅ Memory reading and writing
- ✅ Memory region enumeration
- ✅ Thread enumeration
- ✅ Software breakpoints (insert, remove, hit counts)
- ✅ Stepping over breakpoints and single-step execution (issue #33)
- ✅ Process exit detection, signal pass-through, interrupt and kill
