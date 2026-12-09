# ferros-sdk

Embed the Ferros debugger in your own Rust program. `ferros-sdk` picks the right platform backend for the machine it is built on, so one call gives you a working `Controller` without naming `ferros-macos` yourself ([ADR 0002](../../docs/adr/0002-host-controller-facade.md)).

It re-exports everything from `ferros_controller` and adds these constructors:

- `native()` — spawn a host-native `Controller` with default options and inherited stdio.
- `native_with(options)` — spawn a host-native `Controller` with custom `ControllerOptions`.
- `native_capturing(options)` — spawn a host-native `Controller` with host stdio capture (`ControllerEvent::Output`).
- `native_session()` — construct a host-native `Session`.
- `native_stdio_capture()` — construct a host-native `StdioCapture`.

The crate is not on crates.io yet. Depend on it by path:

```toml
ferros-sdk = { path = "path/to/ferros/crates/ferros-sdk" }
```

On macOS, your program needs the same debugger entitlement as `ferros` itself, or `start` returns `DebuggerError::PermissionDenied`. From the Ferros repository root, run `just sign-debugger path/to/your-binary`. Every `cargo build` replaces the signature, so sign again after each rebuild. [Signing and permissions](../../docs/guide/signing.md) explains why.

## Example

This launches a program, stops in `callee`, steps one line and prints the locals. The full version is [`examples/inspect_locals.rs`](examples/inspect_locals.rs).

```rust,no_run
use ferros_sdk::{BreakpointLocation, LaunchSpec, Target};

fn main() -> ferros_sdk::Result<()>
{
    let controller = ferros_sdk::native()?;
    controller.start(Target::Launch(LaunchSpec::new("/path/to/binary")))?;
    controller.set_breakpoint(BreakpointLocation::Function("callee".into()))?;
    controller.continue_and_wait(None)?;
    controller.step_over_and_wait(None)?;
    for local in controller.locals()? {
        println!("{} = {}", local.name, local.text);
    }
    Ok(())
}
```
