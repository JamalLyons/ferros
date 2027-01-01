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

## A program that may hang

`continue_and_wait(Some(timeout))` gives up after `timeout` and leaves the program running. To stop a program that hangs and look at it, give the run a deadline:

```rust,ignore
use std::time::Duration;

use ferros_sdk::{ResumeMode, RunOutcome};

match controller.run_until_stop_or_deadline(ResumeMode::Continue, Duration::from_secs(30))? {
    RunOutcome::TimedOut(_) => println!("hangs: {:#?}", controller.threads()?),
    RunOutcome::Stopped(stop) | RunOutcome::Exited(stop) => println!("{stop:?}"),
    // Cannot be stopped (`TimedOutRunning`), or an outcome a later version adds.
    other => println!("{other:?}"),
}
```

## Where an error came from

`catch err` sees an error each time `?` passes it up in a function that returns a `Result`. Record them, and read the chains after the program has stopped or ended. A program that replaces itself (`exec`) starts a new recording, so read the old one at that stop, `StopEvent::Exec`, before you resume:

```rust,ignore
use ferros_sdk::{ErrorCatchMode, MAX_ERROR_HITS, ResumeMode};

controller.set_error_catch(ErrorCatchMode::Record)?;
// The compiler may have removed a `?` from optimized code. `None`: it cannot be told.
let optimized = controller.is_own_code_optimized()?;
controller.resume_and_wait(ResumeMode::Continue, None)?;
let (_, chains) = controller.error_chains(0, MAX_ERROR_HITS)?;
for frame in chains.iter().flat_map(|chain| &chain.frames) {
    println!("{:?}: {}", frame.position, frame.error.text);
}
let status = controller.error_catch_status()?;
if status.truncated || status.untrapped > 0 || optimized != Some(false) {
    println!("some errors may be missing");
}
```

`ErrorCatchMode::Stop` stops at each one instead, with the error in `StopDetails::error`.

## Recording a trace

A JSONL trace of every backend call and stop helps with a bug report, and `ReplayBackend` can replay it on any OS. `FERROS_RECORD_TRACE` is read only by the `ferros` CLI; `ferros_sdk::native*` ignore it. To record from your own program, add `ferros-core` with the `record` feature and `ferros-macos`, wrap the backend in `RecordingBackend`, and pass the session to `Controller::spawn`:

```toml
ferros-core = { path = "path/to/ferros/crates/ferros-core", features = ["record"] }
ferros-macos = { path = "path/to/ferros/crates/ferros-macos" }
```

```rust,ignore
use ferros_core::backend::record::RecordingBackend;
use ferros_sdk::{Controller, ControllerOptions, Session};

let backend = RecordingBackend::to_file(ferros_macos::MacOSBackend::new()?, "/tmp/ferros-trace.jsonl")?;
let session = Session::new(Box::new(backend), ferros_macos::MachOFormat::shared())
    .with_runtime(ferros_macos::MacOSRuntime::shared());
let controller = Controller::spawn(session, ControllerOptions::default())?;
```

Each line is flushed as it is written, so the trace survives a crash. This names `ferros-macos`, so gate it on `cfg(target_os = "macos")`. The CLI does the same in `create_session` in [`crates/ferros/src/platform.rs`](../ferros/src/platform.rs).
