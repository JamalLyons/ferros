//! Session lifecycle requests: `initialize`, `launch`, `attach`, `configurationDone`,
//! `threads`, `disconnect` and `terminate`.
//!
//! Startup follows DAP's order: `initialize` answers the capabilities and queues
//! `initialized`; the client then sends its configuration (breakpoints, kept by
//! `super::breakpoints` and installed when the process starts) and `configurationDone`.
//! `launch` starts the program stopped at its entry and `attach` stops the process
//! wherever it is; neither runs it. `configurationDone` runs it, or
//! reports the entry stop when the launch asked for `stopOnEntry`. Clients may send
//! `configurationDone` before the `launch` response arrives, so whichever of the two comes
//! second starts the program.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferros_controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, StepEditPolicy, Target};
use ferros_core::backend::{DetachMode, Environment, ProcessGroup, StdioSpec};
use ferros_core::{LaunchSpec, ProcessId, SessionState};
use ferros_protocol::dap::{
    AttachArguments, BreakpointMode, Capabilities, DisconnectArguments, ExceptionBreakpointsFilter,
    HARDWARE_BREAKPOINT_MODE, InitializeArguments, LaunchArguments, RUST_PANIC_FILTER, Request, StoppedEventBody, Thread,
    ThreadsResponseBody,
};
use ferros_protocol::payloads::SignalAction;
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{Debuggee, Handler, Reply, Server, to_value};

/// How long `disconnect` waits for a running program to stop before detaching it.
const DETACH_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// The handler of `command`, if it is a lifecycle request.
pub(super) fn handler(command: &str) -> Option<Handler>
{
    Some(match command {
        "initialize" => initialize,
        "launch" => launch,
        "attach" => attach,
        "configurationDone" => configuration_done,
        "threads" => threads,
        "disconnect" => disconnect,
        "terminate" => terminate,
        _ => return None,
    })
}

/// The capabilities `initialize` reports: the table in `docs/design/interface-layer.md`.
/// Only requests this server handles are announced: a client sends what a capability
/// promises during configuration and may abort startup when it fails.
pub(super) fn capabilities() -> Capabilities
{
    Capabilities {
        supports_configuration_done_request: true,
        supports_function_breakpoints: true,
        supports_conditional_breakpoints: true,
        supports_hit_conditional_breakpoints: true,
        supports_log_points: true,
        supports_terminate_request: true,
        supports_evaluate_for_hovers: true,
        support_suspend_debuggee: true,
        supports_exception_info_request: true,
        supports_disassemble_request: true,
        exception_breakpoint_filters: vec![ExceptionBreakpointsFilter {
            filter: RUST_PANIC_FILTER.to_owned(),
            label: "Rust panic".to_owned(),
        }],
        breakpoint_modes: vec![BreakpointMode {
            mode: HARDWARE_BREAKPOINT_MODE.to_owned(),
            label: "Hardware".to_owned(),
            description: Some(
                "Stop with a CPU breakpoint register instead of a trap written into the code (few slots)".to_owned(),
            ),
            applies_to: vec!["source".to_owned()],
        }],
        ..Capabilities::default()
    }
}

/// Decode `request`'s arguments as `T`; absent arguments read as `{}`.
pub(super) fn arguments<T: DeserializeOwned>(request: &Request) -> Result<T, String>
{
    let value = request
        .arguments
        .clone()
        .unwrap_or_else(|| Value::Object(serde_json::Map::new()));
    serde_json::from_value(value).map_err(|error| format!("invalid {} arguments: {error}", request.command))
}

fn initialize(server: &mut Server, request: &Request) -> Reply
{
    let arguments: InitializeArguments = arguments(request)?;
    // Lines in breakpoints and stop descriptions are 1-based, as the engine counts them.
    if !arguments.lines_start_at1 {
        return Err("0-based lines (linesStartAt1: false) are not supported".to_owned());
    }
    // Columns in stack frames are 1-based too.
    if !arguments.columns_start_at1 {
        return Err("0-based columns (columnsStartAt1: false) are not supported".to_owned());
    }
    ferros_utils::info!(
        "dap client {} ({})",
        arguments.client_name.as_deref().unwrap_or("unnamed"),
        arguments.adapter_id
    );
    server.queue_event("initialized", None::<Value>);
    Ok(Some(to_value(capabilities())))
}

fn launch(server: &mut Server, request: &Request) -> Reply
{
    let arguments: LaunchArguments = arguments(request)?;
    let stop_on_entry = arguments.stop_on_entry;
    let signals = signal_rules(&arguments.signals)?;
    start(server, Target::Launch(launch_spec(arguments)), stop_on_entry, &signals)
}

fn attach(server: &mut Server, request: &Request) -> Reply
{
    let arguments: AttachArguments = arguments(request)?;
    let signals = signal_rules(&arguments.signals)?;
    start(server, Target::Attach(ProcessId::from(arguments.pid)), false, &signals)
}

/// The `signals` argument as signal numbers, each passed on without a stop or not.
fn signal_rules(signals: &std::collections::BTreeMap<String, SignalAction>) -> Result<Vec<(i32, bool)>, String>
{
    signals
        .iter()
        .map(|(name, action)| Ok((crate::platform::parse_signal(name)?, *action == SignalAction::Pass)))
        .collect()
}

/// The spec of a `launch`: stdin is the null device (DAP forwards no input), the program
/// leads a session and process group of its own, and the stdout and stderr specs are set
/// by the capture. Its own session lets `disconnect` with `suspendDebuggee` leave it
/// stopped: when the adapter exits its group is not orphaned, so the kernel sends it no
/// `SIGHUP` (#535).
fn launch_spec(arguments: LaunchArguments) -> LaunchSpec
{
    let cwd = arguments.cwd.map(PathBuf::from);
    let program = PathBuf::from(&arguments.program);
    let program = match &cwd {
        Some(cwd) if program.is_relative() => cwd.join(program),
        _ => crate::launch_options::absolute(&program),
    };
    let mut spec = LaunchSpec::new(program)
        .args(arguments.args)
        .environment(environment(arguments.env))
        .process_group(ProcessGroup::NewSession)
        .stdin(StdioSpec::Null);
    if let Some(cwd) = cwd {
        spec = spec.cwd(cwd);
    }
    spec
}

/// The program's environment: ours with `changes` applied. A `null` value removes the
/// variable, which [`Environment`] can only express by listing the whole environment.
fn environment(changes: std::collections::BTreeMap<String, Option<String>>) -> Environment
{
    if changes.values().all(Option::is_some) {
        return Environment {
            inherit: true,
            vars: changes.into_iter().filter_map(|(name, value)| Some((name, value?))).collect(),
        };
    }
    let mut vars: Vec<(String, String)> = std::env::vars().filter(|(name, _)| !changes.contains_key(name)).collect();
    vars.extend(changes.into_iter().filter_map(|(name, value)| Some((name, value?))));
    Environment { inherit: false, vars }
}

/// Make an engine and start `target` on it, stopped. Runs it at once when
/// `configurationDone` came first.
fn start(server: &mut Server, target: Target, stop_on_entry: bool, signals: &[(i32, bool)]) -> Reply
{
    if server.debuggee.is_some() {
        return Err("this debug session already has a process".to_owned());
    }
    let (session, capture) = (server.engine)().map_err(|error| format!("cannot start the debugger: {error}"))?;
    let source_maps = server.source_maps.clone();
    let options = ControllerOptions::new()
        .suppress_on_continue(crate::platform::terminal_signals().suppress_on_continue.to_vec())
        .event_wake_opt(server.event_wake.clone())
        .source_maps(move |image| source_maps.of_image(image))
        // This thread serves one request at a time and must still answer `pause` and
        // `disconnect` while a step runs, so an edit then is refused, not held.
        .step_edits(StepEditPolicy::Reject);
    let launched = matches!(target, Target::Launch(_));
    let target = match (target, capture.is_some()) {
        // Without capture the program would share our stdout, the protocol stream.
        (Target::Launch(spec), false) => Target::Launch(spec.stdout(StdioSpec::Null).stderr(StdioSpec::Null)),
        (target, _) => target,
    };
    let controller = match capture {
        Some(capture) => Controller::spawn_capturing(session, options, capture),
        None => Controller::spawn(session, options),
    }
    .map_err(|error| format!("cannot start the debugger: {error}"))?;
    for &(signal, pass) in signals {
        controller.set_signal_pass(signal, pass).map_err(|error| error.to_string())?;
    }
    // Install breakpoints the client set before the process existed so unresolved ones
    // stay pending in the session and resolve when libraries load later.
    let panics = super::breakpoints::install_before_start(&mut server.breakpoints, &controller);
    crate::termination::session_starts(&controller);
    let pid = match controller.start(target) {
        Ok(pid) => pid,
        Err(error) => {
            server.breakpoints.clear_logical();
            return Err(error.to_string());
        }
    };
    ferros_utils::info!("dap: {} process {pid}", if launched { "launched" } else { "attached to" });
    #[cfg(test)]
    if let Some(hook) = server.after_start.take() {
        hook(&controller);
    }
    let notices = controller.process_notices().unwrap_or_default();
    server.handles.invalidate();
    server.debuggee = Some(Debuggee {
        controller,
        launched,
        stop_on_entry,
        configured: false,
    });
    super::breakpoints::finish_install(server, panics);
    if server.configuration_done
        && let Err(error) = begin(server)
    {
        // Release the process (dropping the controller kills a launched one) so the
        // client can launch or attach again.
        server.debuggee = None;
        return Err(error);
    }
    server.terminated = false;
    server.queue_notices(&notices);
    Ok(None)
}

/// Run the program, or report its entry stop. A failure leaves startup where it was, so
/// the client can send `configurationDone` again.
fn configuration_done(server: &mut Server, _request: &Request) -> Reply
{
    if server.debuggee.is_some() {
        begin(server)?;
    }
    server.configuration_done = true;
    Ok(None)
}

/// End startup: run the program, or report its entry stop for `stopOnEntry`. The
/// controller publishes `Continued` for the run, written after the response.
fn begin(server: &mut Server) -> Result<(), String>
{
    let Some(debuggee) = &mut server.debuggee else {
        return Ok(());
    };
    if debuggee.configured {
        return Ok(());
    }
    // The threads now, before the program runs: `continued` names the focus thread and
    // `threads` answers from this list while the program runs.
    let (threads, selected) = debuggee.controller.named_threads().map_err(|error| error.to_string())?;
    let stop_on_entry = debuggee.launched && debuggee.stop_on_entry;
    if !stop_on_entry {
        debuggee
            .controller
            .resume(ResumeMode::Continue)
            .map_err(|error| error.to_string())?;
    }
    debuggee.configured = true;
    server.threads = threads;
    server.focus_thread = selected;
    if stop_on_entry {
        server.queue_event("stopped", Some(StoppedEventBody::entry(selected)));
    }
    Ok(())
}

/// The threads of the stopped process, including any discovered parked async tasks with
/// disjoint synthetic ids; while it runs, the OS threads of its last stop (the process
/// cannot be asked then). Empty without a process.
#[expect(clippy::unnecessary_wraps, reason = "every handler has the `Handler` signature")]
fn threads(server: &mut Server, _request: &Request) -> Reply
{
    let mut stopped = false;
    if let Some(debuggee) = &server.debuggee
        && let Ok((threads, _)) = debuggee.controller.named_threads()
    {
        server.threads = threads;
        stopped = true;
    }
    let mut dap_threads: Vec<Thread> = server
        .threads
        .iter()
        .map(|(thread, name)| Thread::named(*thread, name.as_deref()))
        .collect();
    if stopped {
        dap_threads.extend(super::inspect::async_task_threads(server));
    }
    let body = ThreadsResponseBody { threads: dap_threads };
    Ok(Some(to_value(body)))
}

/// End the session: kill the debuggee when `terminateDebuggee` says so (by default a
/// launched one), otherwise detach it so it keeps running, or stays stopped with
/// `suspendDebuggee` (an attached or a launched one: see [`launch_spec`]). Every event
/// the controller published up to the kill or detach (the program's last output, its
/// exit) is written, then `terminated`, then the response: a client ends the session at
/// the response and may not read what follows it.
///
/// The server stops only once the kill or detach succeeded. When stopping, killing or
/// detaching fails, the request fails and the session stays: the client may retry or
/// terminate. Stopping then would release the debuggee on the way out, and release kills
/// a launched program the client asked to keep (#609).
fn disconnect(server: &mut Server, request: &Request) -> Reply
{
    let arguments: DisconnectArguments = arguments(request)?;
    let Some(debuggee) = &server.debuggee else {
        server.finished = true;
        return Ok(None);
    };
    let status = debuggee.controller.status().map_err(|error| error.to_string())?;
    let terminate = arguments.terminate_debuggee.unwrap_or(debuggee.launched);
    let suspend = arguments.suspend_debuggee.unwrap_or(false);
    if status.pid.is_some() {
        if terminate {
            server.controller()?.kill().map_err(|error| error.to_string())?;
        } else {
            if status.running || status.state == SessionState::Running {
                stop_for_detach(server)?;
            }
            let controller = server.controller()?;
            if controller.status().map_err(|error| error.to_string())?.pid.is_some() {
                let mode = if suspend {
                    DetachMode::LeaveSuspended
                } else {
                    DetachMode::Resume
                };
                controller.detach_with(mode).map_err(|error| error.to_string())?;
            }
        }
    }
    server.finished = true;
    server
        .forward_events()
        .and_then(|()| server.terminate_session())
        .map_err(|error| format!("cannot write the session's last events: {error}"))?;
    server.debuggee = None;
    Ok(None)
}

/// Interrupt the running program and wait for its stop (or its end), so it can be
/// detached. Events published meanwhile (output, an exit) are forwarded to the client;
/// the stop the interrupt causes is not.
fn stop_for_detach(server: &mut Server) -> Result<(), String>
{
    server.controller()?.interrupt().map_err(|error| error.to_string())?;
    let deadline = Instant::now() + DETACH_STOP_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the program did not stop to be detached".to_owned());
        }
        let event = server
            .controller()?
            .next_event(Some(remaining))
            .map_err(|error| error.to_string())?;
        let Some(event) = event else {
            continue;
        };
        match event {
            // Our own interrupt: the client is leaving and sees no stop.
            ControllerEvent::Stopped(_) => return Ok(()),
            ControllerEvent::Exited(_) => {
                server.forward(event).map_err(|error| error.to_string())?;
                return Ok(());
            }
            other => server.forward(other).map_err(|error| error.to_string())?,
        }
    }
}

/// Kill the debuggee (`SIGKILL`; there is no graceful shutdown). Its end is reported as
/// `terminated` when the controller publishes it.
fn terminate(server: &mut Server, _request: &Request) -> Reply
{
    let Some(debuggee) = &server.debuggee else {
        return Err("there is no process to terminate".to_owned());
    };
    if debuggee.controller.status().map_err(|error| error.to_string())?.pid.is_none() {
        return Ok(None);
    }
    debuggee.controller.kill().map_err(|error| error.to_string())?;
    Ok(None)
}
