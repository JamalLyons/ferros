# ferros-sdk

Host-native facade crate for embedding Ferros ([ADR 0002](../../docs/adr/0002-host-controller-facade.md)).

`ferros-sdk` re-exports `ferros_controller::*` and provides one-call constructors for the host platform:

- `native()` — spawn a host-native `Controller` with default options and inherited stdio.
- `native_with(options)` — spawn a host-native `Controller` with custom `ControllerOptions`.
- `native_capturing(options)` — spawn a host-native `Controller` with host stdio capture (`ControllerEvent::Output`).
- `native_session()` — construct a host-native `Session`.
- `native_stdio_capture()` — construct a host-native `StdioCapture`.

Depend on the crate by path from another package:

```toml
ferros-sdk = { path = "path/to/ferros/crates/ferros-sdk" }
```

On macOS, sign the calling binary with the debugger entitlement or `start` returns `DebuggerError::PermissionDenied`. From the ferros repository root, `just sign-debugger path/to/your-binary`. `cargo build` replaces the signature, so sign again after every rebuild.

## Example

See [`examples/inspect_locals.rs`](examples/inspect_locals.rs):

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
