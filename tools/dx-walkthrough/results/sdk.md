# ferros-sdk walkthrough (W4, issue 763)

- Date: 2026-12-09
- Ferros commit: `5e54dca`
- macOS: 27.2.1 (arm64)
- Rust: `rustc 1.100.0 (0ef1bc386 2026-11-09)` / `cargo 1.100.0 (3acc79c0c 2026-11-05)` (toolchain file pins 1.100.0; the out-of-tree build used the same version)
- Demo: `tools/dx-walkthrough/demo/target/debug/dx-demo`
- Markers from `rg -n 'BP-' tools/dx-walkthrough/demo` (not hard-coded in the search): `BP-VALUES` is `src/main.rs:206`, `BP-HITS` is `src/main.rs:113`, `BP-PANIC` is `src/main.rs:166`. The function breakpoint is `dx_demo::describe`.
- Out-of-tree project: `/tmp/ferros-sdk-w4.ozCC` (`embedder/` and `readme-example/`). Not checked in.
- API used only from `crates/ferros-sdk/README.md`, `examples/inspect_locals.rs` (the file the README points at), and rustdoc (`cargo doc -p ferros-sdk --no-deps`, plus `ferros-controller` / `ferros-core` rustdoc for the re-exports). No `crates/*/src` bodies were read to learn the API.

## C5

Met. An out-of-tree program launched `dx-demo`, stopped at `main.rs:206` (`BP-VALUES`, `dx_demo::main`), and printed

`numbers = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16] (len: 16, capacity: 16)`.

It also expanded that `Vec` (first four children `1`..`4`) and `inventory` (`owner` `"ferros"`, `slots` `12`, `weight` `3.5`, `active` `true`). The same stop was reached with both `native()` and `native_capturing()`. The wait blocked on the `event_wake` channel (`waiting on event_wake` in the log); it did not poll `next_event`.

## S1–S9

| # | Result | Notes |
|---|---|---|
| S1 | pass | `ferros-sdk = { path = "<repo>/crates/ferros-sdk" }` built outside the workspace on Rust 1.100.0. The README did not say how to depend on the crate; a one-liner was added in this task. |
| S2 | pass | README example compiled with only the two strings changed (`/path/to/binary` → the dx-demo path, `callee` → `dx_demo::describe`). `cargo build` exit 0. |
| S3 | pass | A cargo-built embedder with no debugger entitlement exited 1: `DebuggerError::PermissionDenied`, Display starts `task_for_pid() failed with KERN_FAILURE`. After `just sign-debugger <embedder>`, the same program exited 0. The SDK README was silent; rustdoc names the entitlement but the wording does not match the error (finding 1). Signing one-liner added to the README. |
| S4 | pass | README example exited 0 and printed `inventory = 0x… -> dx_demo::Inventory { owner: "ferros", slots: 12, weight: 3.5, active: true }`. That was the only live local: `describe`'s `label` is assigned on the line `step_over_and_wait` landed on, so it is not in scope yet. |
| S5 | pass | `cargo run -p ferros-sdk --example inspect_locals -- <dx-demo> dx_demo::describe` exited 0 and printed the same `inventory` line. The repo runner signed the example (`scripts/cargo-test-runner.sh`). |
| S6 | pass | With `native_capturing`, `[dx-demo]` lines arrived as `ControllerEvent::Output` (`output Stdout:` / `output Stderr:`), including the panic text on stderr. `native()` inherited stdio instead, so `[dx-demo] start mode=Default` appeared on the embedder's own stdout. |
| S7 | pass | Missing path: `not found: Program '/no/such/dx-demo-w4' does not exist` (`Backend(NotFound(...))`). Unknown function while stopped: `no function matching \`nope\`` (`SourceLookup(UnknownFunction { query: "nope" })`). Before `start`, `Function("nope")` is not an error: pending `Some("the program is not running")`, which matches `LogicalBreakpoint::pending`. |
| S8 | pass | `native()` session dropped the controller while stopped, without `kill` or `detach`. `pgrep -fl dx-demo` was exit 1, empty. |
| S9 | pass | After the signed run, and again at the end of this task, `pgrep -fl dx-demo` printed nothing (exit 1). |

## Embedder

`/tmp/ferros-sdk-w4.ozCC/embedder`

### Cargo.toml

```toml
[package]
name = "ferros-sdk-w4"
version = "0.1.0"
edition = "2024"
publish = false

[[bin]]
name = "embedder"
path = "src/main.rs"

[dependencies]
ferros-sdk = { path = "/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/crates/ferros-sdk" }
```

### src/main.rs

```rust
//! Out-of-tree embedder. Every ferros call below is taken from
//! `ferros-sdk` rustdoc (`native`, `native_capturing`, `set_event_wake`,
//! `BreakpointLocation`, `expand_value`, `set_conditional_breakpoint`,
//! `set_break_on_panic`).

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use ferros_sdk::{
    BreakpointLocation, Controller, ControllerEvent, ControllerOptions, LaunchSpec, ResumeMode, StopEvent, Target,
    ValueCondition,
};

const WAKE_TIMEOUT: Duration = Duration::from_secs(30);

fn main() -> ferros_sdk::Result<()>
{
    let mut args = std::env::args().skip(1);
    let bin = args.next().expect("usage: embedder <dx-demo> <values-line> <hits-line>");
    let values_line: u32 = args.next().expect("values line").parse().expect("values line is a number");
    let hits_line: u32 = args.next().expect("hits line").parse().expect("hits line is a number");

    println!("== typed errors (native, before any real launch) ==");
    typed_errors();

    println!("== native() + event_wake: stop, read a local, drop without kill ==");
    native_session(&bin, values_line)?;
    println!("pgrep after native() drop: {}", pgrep_dx());

    println!("== native_capturing + event_wake: line bp, function bp, condition, expand ==");
    capturing_session(&bin, values_line, hits_line)?;
    println!("pgrep after capturing kill: {}", pgrep_dx());

    println!("== native_capturing + set_break_on_panic ==");
    panic_session(&bin)?;
    println!("pgrep after panic kill: {}", pgrep_dx());

    println!("== embedder done ==");
    Ok(())
}

fn typed_errors()
{
    let controller = match ferros_sdk::native() {
        Ok(controller) => controller,
        Err(err) => {
            println!("native() failed: {err}\ndebug: {err:?}");
            return;
        }
    };
    match controller.start(Target::Launch(LaunchSpec::new("/no/such/dx-demo-w4"))) {
        Ok(pid) => println!("missing path: unexpected success pid={pid:?}"),
        Err(err) => println!("missing path error: {err}\ndebug: {err:?}"),
    }
    match controller.set_breakpoint(BreakpointLocation::Function("nope".into())) {
        Ok(bp) => println!(
            "function nope on the failed controller: accepted pending={:?} sites={}",
            bp.pending,
            bp.sites.len()
        ),
        Err(err) => println!("function nope on the failed controller: {err}\ndebug: {err:?}"),
    }

    let fresh = match ferros_sdk::native() {
        Ok(controller) => controller,
        Err(err) => {
            println!("second native() failed: {err}");
            return;
        }
    };
    match fresh.set_breakpoint(BreakpointLocation::Function("nope".into())) {
        Ok(bp) => println!(
            "function nope before start: accepted pending={:?} sites={}",
            bp.pending,
            bp.sites.len()
        ),
        Err(err) => println!("function nope before start: {err}\ndebug: {err:?}"),
    }
}

fn native_session(bin: &str, values_line: u32) -> ferros_sdk::Result<()>
{
    let (tx, rx) = mpsc::channel();
    let controller = ferros_sdk::native()?;
    // rustdoc: set_event_wake does not run for events already queued; drain after.
    controller.set_event_wake(Some(wake_callback(tx)));
    let _ = controller.drain_events();

    let pid = controller.start(Target::Launch(LaunchSpec::new(bin)))?;
    println!("native() started pid={pid:?}");
    print_events("after-start", &drain_ready(&rx, &controller));

    let bp = controller.set_breakpoint(BreakpointLocation::Line {
        file: "main.rs".into(),
        line: values_line,
    })?;
    println!("line breakpoint pending={:?} sites={}", bp.pending, bp.sites.len());

    controller.resume(ResumeMode::Continue)?;
    let stop = wait_stop(&rx, &controller)?;
    report_stop("native", &controller, &stop)?;
    inspect(&controller, "numbers")?;
    // Drop while stopped, without kill or detach. Controller's drop kills a launch.
    drop(controller);
    Ok(())
}

fn capturing_session(bin: &str, values_line: u32, hits_line: u32) -> ferros_sdk::Result<()>
{
    let (tx, rx) = mpsc::channel();
    let controller = ferros_sdk::native_capturing(ControllerOptions::new().event_wake(move || {
        let _ = tx.send(());
    }))?;

    let pid = controller.start(Target::Launch(LaunchSpec::new(bin)))?;
    println!("native_capturing started pid={pid:?}");
    print_events("after-start", &drain_ready(&rx, &controller));

    let line_bp = controller.set_breakpoint(BreakpointLocation::Line {
        file: "main.rs".into(),
        line: values_line,
    })?;
    println!("BP-VALUES pending={:?} sites={}", line_bp.pending, line_bp.sites.len());

    let fn_bp = controller.set_breakpoint(BreakpointLocation::Function("dx_demo::describe".into()))?;
    println!("function breakpoint pending={:?} sites={}", fn_bp.pending, fn_bp.sites.len());

    let condition = match ValueCondition::parse("step == 7") {
        Ok(condition) => condition,
        Err(err) => {
            println!("ValueCondition::parse failed: {err}");
            controller.kill()?;
            return Ok(());
        }
    };
    let hits_bp = controller.set_conditional_breakpoint(
        BreakpointLocation::Line {
            file: "main.rs".into(),
            line: hits_line,
        },
        None,
        Some(condition),
        None,
    )?;
    println!(
        "conditional breakpoint pending={:?} sites={} hit_condition={:?} has_condition={}",
        hits_bp.pending,
        hits_bp.sites.len(),
        hits_bp.hit_condition,
        hits_bp.condition.is_some()
    );

    controller.resume(ResumeMode::Continue)?;

    let mut saw_values = false;
    let mut saw_describe = false;
    let mut saw_hits = false;
    for n in 1..=12 {
        let stop = wait_stop(&rx, &controller)?;
        if stop.is_terminal() {
            println!("stop {n} is terminal: {stop:?}");
            break;
        }
        let details = controller.stop_details(stop.clone())?;
        let line = details.position.line;
        let function = details.position.function.clone().unwrap_or_default();
        println!(
            "stop {n}: {:?} at {} : {} in {function}",
            std::mem::discriminant(&stop),
            details.position.file.as_deref().unwrap_or("-"),
            line.map(|value| value.to_string()).unwrap_or_else(|| "-".into())
        );
        if n == 1 {
            match controller.set_breakpoint(BreakpointLocation::Function("nope".into())) {
                Ok(bp) => println!(
                    "function nope while stopped: pending={:?} sites={}",
                    bp.pending,
                    bp.sites.len()
                ),
                Err(err) => println!("function nope while stopped: {err}\ndebug: {err:?}"),
            }
        }
        if line == Some(values_line) {
            saw_values = true;
            inspect(&controller, "numbers")?;
            inspect(&controller, "inventory")?;
        }
        if function.contains("describe") {
            saw_describe = true;
            print_locals(&controller)?;
        }
        if line == Some(hits_line) {
            saw_hits = true;
            print_locals(&controller)?;
        }
        if saw_values && saw_describe && saw_hits {
            break;
        }
        controller.resume(ResumeMode::Continue)?;
    }
    println!("saw values={saw_values} describe={saw_describe} hits={saw_hits}");
    let killed = controller.kill()?;
    println!("kill returned {killed:?}");
    print_events("after-kill", &drain_ready(&rx, &controller));
    Ok(())
}

fn panic_session(bin: &str) -> ferros_sdk::Result<()>
{
    let (tx, rx) = mpsc::channel();
    let controller = ferros_sdk::native_capturing(ControllerOptions::new().event_wake(move || {
        let _ = tx.send(());
    }))?;
    let pid = controller.start(Target::Launch(LaunchSpec::new(bin).arg("--panic")))?;
    println!("panic launch pid={pid:?}");
    print_events("after-start", &drain_ready(&rx, &controller));
    controller.set_break_on_panic(true)?;
    controller.resume(ResumeMode::Continue)?;
    let stop = wait_stop(&rx, &controller)?;
    println!("panic-session stop: {stop:?}");
    if let Ok(details) = controller.stop_details(stop.clone()) {
        println!(
            "panic position file={:?} line={:?} fn={:?}",
            details.position.file, details.position.line, details.position.function
        );
    }
    if !stop.is_terminal() {
        let killed = controller.kill()?;
        println!("panic kill returned {killed:?}");
    }
    Ok(())
}

fn wake_callback(tx: Sender<()>) -> Arc<dyn Fn() + Send + Sync>
{
    Arc::new(move || {
        let _ = tx.send(());
    })
}

/// Events already queued. The wake callback only runs when an event is
/// enqueued, so this never polls the debugger: it drains tokens the callback
/// already sent, then reads the queue once.
fn drain_ready(rx: &Receiver<()>, controller: &Controller) -> Vec<ControllerEvent>
{
    while rx.try_recv().is_ok() {}
    controller.drain_events()
}

fn wait_stop(rx: &Receiver<()>, controller: &Controller) -> ferros_sdk::Result<StopEvent>
{
    let deadline = Instant::now() + WAKE_TIMEOUT;
    loop {
        for event in drain_ready(rx, controller) {
            match event {
                ControllerEvent::Output(output) => {
                    println!("output {:?}: {}", output.stream, one_line(&output.text));
                }
                ControllerEvent::Stopped(stop) => return Ok(stop),
                ControllerEvent::Exited(stop) => {
                    println!("exited event: {stop:?}");
                    return Ok(stop);
                }
                ControllerEvent::WaitFailed(err) => return Err(err),
                other => println!("event: {other:?}"),
            }
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            panic!("event-wake timed out after {WAKE_TIMEOUT:?} with no stop");
        }
        println!("waiting on event_wake ({remaining:?} left)");
        match rx.recv_timeout(remaining) {
            Ok(()) => {}
            Err(RecvTimeoutError::Timeout) => {
                panic!("event-wake timed out after {WAKE_TIMEOUT:?} with no stop");
            }
            Err(RecvTimeoutError::Disconnected) => {
                panic!("event-wake channel disconnected");
            }
        }
    }
}

fn report_stop(label: &str, controller: &Controller, stop: &StopEvent) -> ferros_sdk::Result<()>
{
    println!("{label} stop: {stop:?}");
    let details = controller.stop_details(stop.clone())?;
    println!(
        "{label} position file={:?} line={:?} fn={:?}",
        details.position.file, details.position.line, details.position.function
    );
    Ok(())
}

fn print_locals(controller: &Controller) -> ferros_sdk::Result<()>
{
    for local in controller.locals()? {
        println!("local {} : {:?} = {}", local.name, local.type_name, local.text);
    }
    Ok(())
}

fn inspect(controller: &Controller, name: &str) -> ferros_sdk::Result<()>
{
    let locals = controller.locals()?;
    let Some(local) = locals.iter().find(|local| local.name == name) else {
        println!("local {name} not among:");
        for local in &locals {
            println!("  {} = {}", local.name, local.text);
        }
        return Ok(());
    };
    println!("local {} = {}", local.name, local.text);
    let Some(children) = &local.children else {
        println!("{name} has no children to expand");
        return Ok(());
    };
    println!("expand_value {name} kind={:?} count={}", children.kind, children.count);
    let nodes = controller.expand_value(children.handle.clone(), 0, 4)?;
    for node in &nodes {
        println!("  child {} : {:?} = {}", node.name, node.type_name, node.summary);
    }
    println!("expand_value returned {} of {}", nodes.len(), children.count);
    Ok(())
}

fn print_events(label: &str, events: &[ControllerEvent])
{
    println!("{label}: {} event(s)", events.len());
    for event in events {
        match event {
            ControllerEvent::Output(output) => {
                println!("  output {:?}: {}", output.stream, one_line(&output.text));
            }
            other => println!("  {other:?}"),
        }
    }
}

fn one_line(text: &str) -> String
{
    text.trim_end().replace('\n', "\\n")
}

fn pgrep_dx() -> String
{
    match std::process::Command::new("pgrep").args(["-fl", "dx-demo"]).output() {
        Ok(output) => {
            let text = String::from_utf8_lossy(&output.stdout);
            format!(
                "exit={} {}",
                output.status.code().unwrap_or(-1),
                if text.is_empty() { "(empty)" } else { text.trim_end() }
            )
        }
        Err(err) => format!("spawn failed: {err}"),
    }
}
```

## README example (S2 / S4)

`/tmp/ferros-sdk-w4.ozCC/readme-example`. The body is the README snippet; the only semantic edits are the binary path and `dx_demo::describe`.

### Cargo.toml

```toml
[package]
name = "ferros-sdk-readme-example"
version = "0.1.0"
edition = "2024"
publish = false

[dependencies]
ferros-sdk = { path = "/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/crates/ferros-sdk" }
```

### src/main.rs

```rust
use ferros_sdk::{BreakpointLocation, LaunchSpec, Target};

fn main() -> ferros_sdk::Result<()>
{
    let controller = ferros_sdk::native()?;
    controller.start(Target::Launch(LaunchSpec::new(
        "/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/target/debug/dx-demo",
    )))?;
    controller.set_breakpoint(BreakpointLocation::Function("dx_demo::describe".into()))?;
    controller.continue_and_wait(None)?;
    controller.step_over_and_wait(None)?;
    for local in controller.locals()? {
        println!("{} = {}", local.name, local.text);
    }
    Ok(())
}
```

## Commands and output

Demo (already built):

```sh
cargo build --manifest-path tools/dx-walkthrough/demo/Cargo.toml
```

Exit 0 (`Finished dev profile` in 0.01s).

Out-of-tree build (Rust 1.100.0, outside the ferros workspace):

```sh
CARGO_TARGET_DIR=/tmp/ferros-sdk-w4.ozCC/target \
  cargo build --manifest-path /tmp/ferros-sdk-w4.ozCC/embedder/Cargo.toml
CARGO_TARGET_DIR=/tmp/ferros-sdk-w4.ozCC/target \
  cargo build --manifest-path /tmp/ferros-sdk-w4.ozCC/readme-example/Cargo.toml
```

Both exit 0.

### Unsigned embedder (no debugger entitlement)

Rebuilt with cargo so the binary has a normal ad-hoc signature and no `com.apple.security.cs.debugger` entitlement (`codesign -d --entitlements -` printed only the executable path). `FERROS_RECORD_TRACE` was set because this run fails.

```sh
FERROS_RECORD_TRACE=/tmp/ferros-sdk-w4-trace.jsonl \
  /tmp/ferros-sdk-w4.ozCC/target/debug/embedder \
  /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/target/debug/dx-demo \
  206 113
```

Exit 1. `/tmp/ferros-sdk-w4-trace.jsonl` was not created. `pgrep -fl dx-demo` afterwards: exit 1, no output.

```
== typed errors (native, before any real launch) ==
missing path error: not found: Program '/no/such/dx-demo-w4' does not exist
debug: Backend(NotFound("Program '/no/such/dx-demo-w4' does not exist"))
function nope on the failed controller: accepted pending=Some("the program is not running") sites=0
function nope before start: accepted pending=Some("the program is not running") sites=0
== native() + event_wake: stop, read a local, drop without kill ==
Error: PermissionDenied("task_for_pid() failed with KERN_FAILURE, but process 93081 exists.\n\nFrom the repository root, sign the debugger with the `com.apple.security.cs.debugger` entitlement using `just sign-debugger <path-to-ferros>`, then retry with the signed binary.\n\nTo start a new process under the debugger, use `ferros launch <program>`.")
```

A binary whose signature was removed entirely (`codesign --remove-signature`) is different: macOS killed it before `main` (exit 137, empty stdout). That is not the entitlement error above.

### Sign, then run

From the repository root, as the error text and `just sign-debugger` describe (the SDK README did not):

```sh
just sign-debugger /tmp/ferros-sdk-w4.ozCC/target/debug/embedder
just sign-debugger /tmp/ferros-sdk-w4.ozCC/target/debug/ferros-sdk-readme-example
```

`codesign -d --entitlements -` then listed `com.apple.security.cs.debugger` = true for both.

```sh
/tmp/ferros-sdk-w4.ozCC/target/debug/embedder \
  /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/target/debug/dx-demo \
  206 113
```

Exit 0. `pgrep -fl dx-demo` afterwards: exit 1, no output.

```
== typed errors (native, before any real launch) ==
missing path error: not found: Program '/no/such/dx-demo-w4' does not exist
debug: Backend(NotFound("Program '/no/such/dx-demo-w4' does not exist"))
function nope on the failed controller: accepted pending=Some("the program is not running") sites=0
function nope before start: accepted pending=Some("the program is not running") sites=0
== native() + event_wake: stop, read a local, drop without kill ==
native() started pid=ProcessId(92717)
after-start: 0 event(s)
line breakpoint pending=None sites=2
event: Continued { thread: None }
waiting on event_wake (29.999988917s left)
[dx-demo] start mode=Default
native stop: Breakpoint { thread: ThreadId(7175), pc: Address(4300643704) }
native position file=Some("/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/src/main.rs") line=Some(206) fn=Some("dx_demo::main")
local numbers = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16] (len: 16, capacity: 16)
expand_value numbers kind=Elements count=16
  child [0] : Some("u64") = 1
  child [1] : Some("u64") = 2
  child [2] : Some("u64") = 3
  child [3] : Some("u64") = 4
expand_value returned 4 of 16
pgrep after native() drop: exit=1 (empty)
== native_capturing + event_wake: line bp, function bp, condition, expand ==
native_capturing started pid=ProcessId(92724)
after-start: 0 event(s)
BP-VALUES pending=None sites=2
function breakpoint pending=None sites=1
conditional breakpoint pending=None sites=2 hit_condition=None has_condition=true
event: Continued { thread: None }
waiting on event_wake (29.999986667s left)
output Stdout: [dx-demo] start mode=Default
waiting on event_wake (29.998161583s left)
stop 1: Discriminant(0) at /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/src/main.rs : 206 in dx_demo::main
function nope while stopped: no function matching `nope`
debug: SourceLookup(UnknownFunction { query: "nope" })
local numbers = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16] (len: 16, capacity: 16)
expand_value numbers kind=Elements count=16
  child [0] : Some("u64") = 1
  child [1] : Some("u64") = 2
  child [2] : Some("u64") = 3
  child [3] : Some("u64") = 4
expand_value returned 4 of 16
local inventory = dx_demo::Inventory { owner: "ferros", slots: 12, weight: 3.5, active: true }
expand_value inventory kind=Fields count=4
  child owner : Some("alloc::string::String") = "ferros"
  child slots : Some("u32") = 12
  child weight : Some("f64") = 3.5
  child active : Some("bool") = true
expand_value returned 4 of 4
event: Continued { thread: None }
waiting on event_wake (29.999989125s left)
stop 2: Discriminant(0) at /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/src/main.rs : 206 in dx_demo::main
local numbers = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16] (len: 16, capacity: 16)
expand_value numbers kind=Elements count=16
  child [0] : Some("u64") = 1
  child [1] : Some("u64") = 2
  child [2] : Some("u64") = 3
  child [3] : Some("u64") = 4
expand_value returned 4 of 16
local inventory = dx_demo::Inventory { owner: "ferros", slots: 12, weight: 3.5, active: true }
expand_value inventory kind=Fields count=4
  child owner : Some("alloc::string::String") = "ferros"
  child slots : Some("u32") = 12
  child weight : Some("f64") = 3.5
  child active : Some("bool") = true
expand_value returned 4 of 4
event: Continued { thread: None }
waiting on event_wake (29.999994084s left)
output Stdout: [dx-demo] path: values (3.5 true 2)
waiting on event_wake (29.999972875s left)
stop 3: Discriminant(0) at /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/src/main.rs : 79 in dx_demo::describe
local inventory : Some("&dx_demo::Inventory") = 0x16dcba3f0 -> dx_demo::Inventory { owner: "ferros", slots: 12, weight: 3.5, active: true }
event: Continued { thread: None }
waiting on event_wake (29.999995041s left)
output Stdout: [dx-demo] path: step ferros (12 slots)\n[dx-demo] path: inline 37
waiting on event_wake (29.999965083s left)
stop 4: Discriminant(0) at /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/src/main.rs : 113 in dx_demo::accumulate
local step : Some("u32") = 7
local running : Some("&mut u64") = 0x16dcba5b8 -> 42
saw values=true describe=true hits=true
kill returned Killed { signal: 9 }
after-kill: 1 event(s)
  Exited(Killed { signal: 9 })
pgrep after capturing kill: exit=1 (empty)
== native_capturing + set_break_on_panic ==
panic launch pid=ProcessId(92731)
after-start: 0 event(s)
event: Continued { thread: None }
waiting on event_wake (29.999992792s left)
output Stdout: [dx-demo] start mode=Panic\n[dx-demo] path: values (3.5 true 2)\n[dx-demo] path: step ferros (12 slots)\n[dx-demo] path: inline 37\n[dx-demo] path: hits running=90
waiting on event_wake (29.998108083s left)
output Stdout: [dx-demo] path: scope total=136\n[dx-demo] path: shared checksum=2347
waiting on event_wake (29.937565875s left)
output Stdout: [dx-demo] dlopen /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/target/debug/build/dx-demo/29b9d856e57a50e4/out/libs/libdx_plugin.dylib
waiting on event_wake (29.93754575s left)
output Stdout: [dx-demo] path: plugin transformed=43
waiting on event_wake (29.937055625s left)
output Stderr: \nthread 'main' (11536786) panicked at src/main.rs:166:5:\ndx-demo panic: --panic\nnote: run with `RUST_BACKTRACE=1` environment variable to display a backtrace
waiting on event_wake (29.93704725s left)
panic-session stop: Panic { thread: ThreadId(6939), pc: Address(4339607784), message: Some("dx-demo panic: --panic") }
panic position file=Some("/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/src/main.rs") line=Some(166) fn=Some("dx_demo::explode")
panic kill returned Killed { signal: 9 }
pgrep after panic kill: exit=1 (empty)
== embedder done ==
```

### README example

```sh
/tmp/ferros-sdk-w4.ozCC/target/debug/ferros-sdk-readme-example
```

Exit 0.

```
[dx-demo] start mode=Default
[dx-demo] path: values (3.5 true 2)
inventory = 0x16f58a410 -> dx_demo::Inventory { owner: "ferros", slots: 12, weight: 3.5, active: true }
```

### Repo example (S5)

```sh
cargo run -p ferros-sdk --example inspect_locals -- \
  /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/target/debug/dx-demo \
  dx_demo::describe
```

Exit 0. The log includes the compile and the runner line.

```
    Blocking waiting for file lock on build directory
   Compiling libc v0.2.177
   Compiling ferros-core v0.1.0-alpha.0 (/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/crates/ferros-core)
warning: unused import: `crate::objfile::ByteOrder`
  --> crates/ferros-core/src/values/format.rs:14:5
   |
14 | use crate::objfile::ByteOrder;
   |     ^^^^^^^^^^^^^^^^^^^^^^^^^
   |
   = note: `-W unused-imports` implied by `-W unused`
   = help: to override `-W unused` add `#[allow(unused_imports)]`

   Compiling errno v0.3.14
   Compiling libproc v0.14.11
   Compiling ferros-macos v0.1.0-alpha.0 (/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/crates/ferros-macos)
   Compiling ferros-controller v0.1.0-alpha.0 (/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/crates/ferros-controller)
   Compiling ferros-sdk v0.1.0-alpha.0 (/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/crates/ferros-sdk)
warning: `ferros-core` (lib) generated 1 warning (run `cargo fix --lib -p ferros-core` to apply 1 suggestion)
    Finished `dev` profile [unoptimized + debuginfo] target(s) in 11.25s
     Running `/Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/scripts/cargo-test-runner.sh target/debug/examples/inspect_locals /Users/jamallyons/.t3/worktrees/ferros/t3-e1baf92f-681d75c8648fcd26/tools/dx-walkthrough/demo/target/debug/dx-demo 'dx_demo::describe'`
[dx-demo] start mode=Default
[dx-demo] path: values (3.5 true 2)
inventory = 0x16d60e110 -> dx_demo::Inventory { owner: "ferros", slots: 12, weight: 3.5, active: true }
```

## What the docs got wrong or left out

Filed as sub-issues of #758 (label `backlog`): #767, #768, #766, #769.

### 1. PermissionDenied rustdoc and the error string don't match an embedder

- Issue: #767

- Title: Unsigned ferros-sdk `start` reports `KERN_FAILURE` and tells you to sign `path-to-ferros`
- Severity: docs
- Doc: `DebuggerError::PermissionDenied` rustdoc (re-exported by `ferros-sdk`); crate rustdoc "Platform support" ("see the repository README"); repository README note that only shows `just sign-debugger target/debug/ferros`. SDK README was silent; this task adds a one-liner there. The rustdoc text was not edited.
- Trace: none. `FERROS_RECORD_TRACE=/tmp/ferros-sdk-w4-trace.jsonl` on the failing run created no file (see finding 4).

Command (binary built by cargo, not passed through `just sign-debugger`):

```sh
FERROS_RECORD_TRACE=/tmp/ferros-sdk-w4-trace.jsonl \
  /tmp/ferros-sdk-w4.ozCC/target/debug/embedder \
  <dx-demo> 206 113
```

Expected, from `DebuggerError::PermissionDenied` rustdoc: `task_for_pid()` returned `KERN_PROTECTION_FAILURE`, and the fix is `just sign-debugger` (no path). The crate page points at the repository README, which only shows how to sign `target/debug/ferros`.

Actual (exit 1):

```
Error: PermissionDenied("task_for_pid() failed with KERN_FAILURE, but process 93081 exists.\n\nFrom the repository root, sign the debugger with the `com.apple.security.cs.debugger` entitlement using `just sign-debugger <path-to-ferros>`, then retry with the signed binary.\n\nTo start a new process under the debugger, use `ferros launch <program>`.")
```

The Display is actionable enough that the signed retry worked, with two mismatches: the rustdoc kernel code is `KERN_PROTECTION_FAILURE` but the process saw `KERN_FAILURE`, and the hint names `<path-to-ferros>` and `ferros launch` even though the caller already used `start(Target::Launch(...))` on its own binary. After the process exited, `pgrep -fl dx-demo` was empty (the pid in the message was not leaked).

### 2. `Controller::start` does not publish the initial stop

- Issue: #768

- Title: `Controller::start` leaves the process stopped but publishes no `ControllerEvent::Stopped`
- Severity: docs
- Doc: `Controller::start` ("Launch or attach to target. Returns the pid."); `ControllerEvent::Stopped` ("The program stopped"); `ControllerOptions::event_wake` / `Controller::set_event_wake`. The crate example calls `continue_and_wait` after `start`, which hides this.
- Trace: none (the signed run exited 0).

Command: the signed embedder command above.

Expected: an event-wake loop can observe the stop `start` returns in, because `event_wake` is documented as running whenever an event is enqueued and `Stopped` is documented as the program stopping.

Actual: immediately after `start` returned, `drain_events` was empty (`after-start: 0 event(s)`) for both `native()` and `native_capturing()`. Breakpoints set at that moment resolved (`pending=None`, `sites=2` on `main.rs:206`), so the process was already stopped and symbols were loaded. The first event after `resume(ResumeMode::Continue)` was `Continued`, then the breakpoint `Stopped`. A loop that waits for `Stopped` before the first `resume` never wakes.

### 3. One source line stopped twice

- Issue: #766 (reproduced with the CLI: lldb places one location; ferros places one per `is_stmt` row)

- Title: `BreakpointLocation::Line` at `main.rs:206` resolved to 2 sites and stopped twice before the next line
- Severity: docs (may be a bug if the two sites are not two real stops on that statement)
- Doc: `BreakpointLocation::Line` ("a source line"); `LogicalBreakpoint::sites` ("every address it resolved to"). Nothing says one line breakpoint stops once per site.
- Trace: none.

Command: the signed embedder command above (`206` is `BP-VALUES`).

Expected: one stop at `src/main.rs:206`.

Actual: `BP-VALUES pending=None sites=2`. Stop 1 and stop 2 are both `src/main.rs:206` in `dx_demo::main`, with a `resume` between them. Stop 3 is `dx_demo::describe` at line 79. The conditional breakpoint behaved as documented: one stop at line 113 with `step = 7` and `running = 42`.

### 4. `FERROS_RECORD_TRACE` does nothing for an embedder

- Issue: #769

- Title: `FERROS_RECORD_TRACE` is not documented for ferros-sdk and produced no file
- Severity: docs
- Doc: not mentioned in `crates/ferros-sdk/README.md` or the `ferros-sdk` rustdoc. The walkthrough's CLI notes describe it for `ferros` commands.
- Trace path attempted: `/tmp/ferros-sdk-w4-trace.jsonl` (file absent after the command).

Command: the unsigned command in finding 1.

Expected: a JSONL trace at that path, if the variable applies to the library the same way it applies to the CLI.

Actual: the file was not created. The process still exited 1 with `PermissionDenied`.

## Repo files changed

- `crates/ferros-sdk/README.md` — path-dependency snippet and a signing one-liner (`just sign-debugger path/to/your-binary`). No Rust, no rustdoc in `src`, no public-api snapshots.
- `tools/dx-walkthrough/results/sdk.md` — this file.

Not changed: any `crates/*/src`, public-api snapshots, or the checklist template.

## Verification

```sh
just doc-check
```

Exit 0. Log showed the pre-existing `ferros-core` unused-import warning and then success.

```sh
cargo test --doc -p ferros-sdk
```

Exit 0. `Doc-tests ferros_sdk`: 1 passed, 0 failed.

## Leftover processes

```sh
pgrep -fl dx-demo
```

Printed nothing, exit 1, after the signed run and again after the unsigned trace rerun.
