//! Session lifecycle requests: `initialize`, `launch`, `attach`, `configurationDone`,
//! `threads`, `disconnect` and `terminate`.
//!
//! Startup follows DAP's order: `initialize` answers the capabilities and queues
//! `initialized`; the client then sends its configuration (breakpoints, #459) and
//! `configurationDone`. `launch` starts the program stopped at its entry and `attach`
//! stops the process wherever it is; neither runs it. `configurationDone` runs it, or
//! reports the entry stop when the launch asked for `stopOnEntry`. Clients may send
//! `configurationDone` before the `launch` response arrives, so whichever of the two comes
//! second starts the program.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use ferros_core::backend::{Environment, ProcessGroup, StdioSpec};
use ferros_core::controller::{Controller, ControllerEvent, ControllerOptions, ResumeMode, Target};
use ferros_core::{LaunchSpec, ProcessId, SessionState};
use ferros_protocol::dap::{
    AttachArguments, Capabilities, DisconnectArguments, InitializeArguments, LaunchArguments, Request, StoppedEventBody,
    Thread, ThreadsResponseBody,
};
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
/// Requests later tasks implement (function breakpoints, hover evaluation) are announced
/// now so the table is stated once.
pub(super) fn capabilities() -> Capabilities
{
    Capabilities {
        supports_configuration_done_request: true,
        supports_function_breakpoints: true,
        supports_terminate_request: true,
        supports_evaluate_for_hovers: true,
        ..Capabilities::default()
    }
}

/// Decode `request`'s arguments as `T`; absent arguments read as `{}`.
fn arguments<T: DeserializeOwned>(request: &Request) -> Result<T, String>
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
    start(server, Target::Launch(launch_spec(arguments)), stop_on_entry)
}

fn attach(server: &mut Server, request: &Request) -> Reply
{
    let arguments: AttachArguments = arguments(request)?;
    start(server, Target::Attach(ProcessId::from(arguments.pid)), false)
}

/// The spec of a `launch`: stdin is the null device (DAP forwards no input), the program
/// gets a process group of its own, and the stdout and stderr specs are set by the capture.
fn launch_spec(arguments: LaunchArguments) -> LaunchSpec
{
    let cwd = arguments.cwd.map(PathBuf::from);
    let program = PathBuf::from(&arguments.program);
    let program = match &cwd {
        Some(cwd) if program.is_relative() => cwd.join(program),
        _ => crate::absolute(&program),
    };
    let mut spec = LaunchSpec::new(program)
        .args(arguments.args)
        .environment(environment(arguments.env))
        .process_group(ProcessGroup::New)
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
fn start(server: &mut Server, target: Target, stop_on_entry: bool) -> Reply
{
    if server.debuggee.is_some() {
        return Err("this debug session already has a process".to_owned());
    }
    let (session, capture) = (server.engine)().map_err(|error| format!("cannot start the debugger: {error}"))?;
    let options = ControllerOptions {
        suppress_on_continue: crate::platform::terminal_signals().suppress_on_continue.to_vec(),
        ..ControllerOptions::default()
    };
    let launched = matches!(target, Target::Launch(_));
    let target = match (target, capture.is_some()) {
        // Without capture the program would share our stdout, the protocol stream.
        (Target::Launch(spec), false) => Target::Launch(spec.stdout(StdioSpec::Null).stderr(StdioSpec::Null)),
        (target, _) => target,
    };
    let controller = match capture {
        Some(capture) => Controller::spawn_capturing(session, options, capture),
        None => Controller::spawn(session, options),
    };
    let pid = controller.start(target).map_err(|error| error.to_string())?;
    ferros_utils::info!("dap: {} process {}", if launched { "launched" } else { "attached to" }, pid.0);
    server.debuggee = Some(Debuggee {
        controller,
        launched,
        stop_on_entry,
        configured: false,
    });
    server.terminated = false;
    if server.configuration_done {
        begin(server)?;
    }
    Ok(None)
}

fn configuration_done(server: &mut Server, _request: &Request) -> Reply
{
    server.configuration_done = true;
    if server.debuggee.is_some() {
        begin(server)?;
    }
    Ok(None)
}

/// End startup: run the program, or report its entry stop for `stopOnEntry`. The
/// controller publishes `Continued` for the run, written after the response.
fn begin(server: &mut Server) -> Result<(), String>
{
    let Some(debuggee) = &mut server.debuggee else {
        return Ok(());
    };
    if std::mem::replace(&mut debuggee.configured, true) {
        return Ok(());
    }
    // The threads now, before the program runs: `continued` names the focus thread and
    // `threads` answers from this list while the program runs.
    let (threads, selected) = debuggee.controller.threads().map_err(|error| error.to_string())?;
    let stop_on_entry = debuggee.launched && debuggee.stop_on_entry;
    if !stop_on_entry {
        debuggee
            .controller
            .resume(ResumeMode::Continue)
            .map_err(|error| error.to_string())?;
    }
    server.threads = threads;
    server.focus_thread = selected;
    if stop_on_entry {
        server.queue_event("stopped", Some(StoppedEventBody::entry(selected)));
    }
    Ok(())
}

/// The threads of the stopped process; while it runs, those of its last stop (the
/// process cannot be asked then). Empty without a process.
#[expect(clippy::unnecessary_wraps, reason = "every handler has the `Handler` signature")]
fn threads(server: &mut Server, _request: &Request) -> Reply
{
    if let Some(debuggee) = &server.debuggee
        && let Ok((threads, _)) = debuggee.controller.threads()
    {
        server.threads = threads;
    }
    let body = ThreadsResponseBody {
        threads: server.threads.iter().copied().map(Thread::from).collect(),
    };
    Ok(Some(to_value(body)))
}

/// End the session: kill the debuggee when `terminateDebuggee` says so (by default a
/// launched one), otherwise detach it so it keeps running.
fn disconnect(server: &mut Server, request: &Request) -> Reply
{
    let arguments: DisconnectArguments = arguments(request)?;
    server.finished = true;
    let Some(debuggee) = server.debuggee.take() else {
        return Ok(None);
    };
    let controller = &debuggee.controller;
    let status = controller.status().map_err(|error| error.to_string())?;
    if status.pid.is_none() {
        return Ok(None);
    }
    if arguments.terminate_debuggee.unwrap_or(debuggee.launched) {
        controller.kill().map_err(|error| error.to_string())?;
        return Ok(None);
    }
    if status.running || status.state == SessionState::Running {
        stop_for_detach(controller)?;
    }
    if controller.status().map_err(|error| error.to_string())?.pid.is_some() {
        controller.detach().map_err(|error| error.to_string())?;
    }
    Ok(None)
}

/// Interrupt the running program and wait for its stop (or its end), so it can be
/// detached.
fn stop_for_detach(controller: &Controller) -> Result<(), String>
{
    controller.interrupt().map_err(|error| error.to_string())?;
    let deadline = Instant::now() + DETACH_STOP_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("the program did not stop to be detached".to_owned());
        }
        let event = controller.next_event(Some(remaining)).map_err(|error| error.to_string())?;
        if matches!(event, Some(ControllerEvent::Stopped(_) | ControllerEvent::Exited(_))) {
            return Ok(());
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
