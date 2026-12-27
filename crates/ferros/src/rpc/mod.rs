//! The long-lived request loop of interactive JSON-lines (`launch --json` / `attach --json`
//! without `--batch` or `--command`) and JSON-RPC 2.0 (`ferros rpc launch|attach`).
//!
//! A reader thread reads stdin one line at a time and hands each line to the loop over a
//! channel. The loop owns the [`Debugger`] and stdout: between requests it writes the
//! events the controller published, so requests are served while the program runs and
//! events interleave with responses, one whole JSON object per line. Both framings
//! ([`wire::Framing`]) run the REPL's command layer ([`crate::repl::commands`]); only the
//! envelopes differ.
//!
//! ## What answers what
//!
//! - **Commands that let the program run** (`continue`, `run` from the entry stop, `next`,
//!   `step`, `finish`, `stepi`; [`ReplCommand::resume_mode`](crate::repl::commands::ReplCommand::resume_mode)) resume and answer at once
//!   with a `status` payload (`"state": "running"`). The stop arrives later as a `stopped`
//!   or `exited` event, after a `continued` event.
//!   Batch `--json` answers the same commands with the `stop` itself, as it waits for it:
//!   one rule per execution model, documented in `docs/design/interface-layer.md` (#669).
//! - **`interrupt` while the program runs** answers with the `stop` it caused, when that
//!   stop arrives; that stop is not also sent as an event. Requests that come in meanwhile
//!   are served in order. While the program is stopped, `interrupt` answers `status`.
//! - **Breakpoint edits** (`break`, `delete`, `enable`, `disable`) work while the program
//!   runs under `continue`: the controller interrupts, edits and resumes without
//!   publishing that stop. While a step (`next`, `step`, `finish`, `stepi`) runs they fail
//!   at once with `not_stopped`: the [`Debugger`]'s controller rejects them
//!   ([`StepEditPolicy::Reject`](ferros_controller::StepEditPolicy::Reject)), since holding
//!   the edit until the step stops can take forever and the loop would stop serving
//!   `interrupt` and `quit`.
//! - **Other commands** answer as in batch mode; one that needs a stopped program fails
//!   with `not_stopped` while it runs.
//! - **`kill`, `quit` and `detach`** answer with what they did. The `exited` the controller publishes
//!   for them is not sent again as an event.
//! - **A malformed line** gets a `parse_error` (JSON-RPC `-32700`, `id: null`), an invalid
//!   request an `invalid_request`, and the loop goes on.
//! - **A JSON-RPC notification** (no `id`) is never answered, not even with an error.
//!   It never owns a stop either: the stop an `interrupt` or `kill` notification causes is
//!   written as a `stopped` or `exited` event.
//!
//! Events the controller published before a request line was taken are written before
//! that request is served, so a reply never precedes the event of a stop it describes.
//!
//! The loop ends at `quit`, a successful `detach`, or the end of stdin (which releases the process as `quit`
//! does, and answers no `interrupt` still waiting for its stop), or when stdout is closed. Ctrl-C while the program runs interrupts it (the stop
//! is a `stopped` event); it never ends ferros. `SIGTERM` and `SIGHUP` do, after releasing the
//! process as `quit` does ([`crate::termination`]); nothing more is written then.

pub mod wire;

use std::io::{self, BufRead, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvError, Sender};
use std::thread;

use ferros_controller::ControllerEvent;
use ferros_core::{DebuggerError, StopEvent};
use ferros_protocol::params::AsyncBacktraceParams;
use ferros_protocol::payloads::{Exited, State};
use ferros_protocol::{AsyncBacktrace, ErrorCode, ErrorObject, EventData, ResponseData, Stop};
use ferros_utils::warn;

use self::wire::{Args, Framing, Incoming};
use crate::repl::bundle::{self, ResumeOptions};
use crate::repl::commands::{self, CommandError};
use crate::repl::jobs::NoJobControl;
use crate::repl::{Ctx, Debugger, OutputFormat};
use crate::{platform, termination};

/// What wakes the request loop.
enum Signal
{
    /// One line from stdin, without its line terminator.
    Text(String),
    /// Stdin reached end of file; nothing follows.
    End,
    /// Reading stdin failed; nothing follows.
    Failed(io::Error),
    /// The controller published one or more events (or stopped).
    Event,
    /// Ctrl-C was received.
    Interrupt,
}

/// Start the thread that reads `input` line by line and sends each line (or [`Signal::End`]
/// at EOF) on `sender`.
fn spawn_reader(mut input: impl BufRead + Send + 'static, sender: Sender<Signal>) -> io::Result<()>
{
    thread::Builder::new().name("ferros-stdin".to_owned()).spawn(move || {
        loop {
            let mut line = String::new();
            match input.read_line(&mut line) {
                Ok(0) => {
                    let _ = sender.send(Signal::End);
                    return;
                }
                Ok(_) => {
                    let line = line.trim_end_matches(['\n', '\r']).to_owned();
                    if sender.send(Signal::Text(line)).is_err() {
                        return;
                    }
                }
                Err(error) => {
                    let _ = sender.send(Signal::Failed(error));
                    return;
                }
            }
        }
    })?;
    Ok(())
}

/// A request waiting for the program to stop (an `interrupt` sent while it ran).
struct Waiting
{
    request: Incoming,
}

/// The loop's state.
struct Loop<'a>
{
    debugger: &'a mut Debugger,
    framing: Framing,
    out: &'a mut dyn Write,
    /// Requests answered by the next stop, oldest first.
    waiting: Vec<Waiting>,
    /// The output failed (the client went away); the loop ends.
    broken: bool,
    /// What the next stop brings along, from the resume that leads to it (`show`, `view`).
    pending: Option<ResumeOptions>,
}

impl<'a> Loop<'a>
{
    fn new(debugger: &'a mut Debugger, framing: Framing, out: &'a mut dyn Write) -> Self
    {
        Self {
            debugger,
            framing,
            out,
            waiting: Vec::new(),
            broken: false,
            pending: None,
        }
    }

    fn write(&mut self, line: Option<String>)
    {
        let Some(line) = line else { return };
        if self.broken {
            return;
        }
        termination::hold();
        let written = writeln!(self.out, "{line}").and_then(|()| self.out.flush());
        if let Err(error) = written {
            warn!("cannot write to stdout, ending the session: {error}");
            self.broken = true;
        }
    }

    fn write_event(&mut self, event: EventData)
    {
        let line = self.framing.event(event.with_signal_name(platform::signal_name));
        self.write(Some(line));
    }

    fn write_error(&mut self, request: Option<&Incoming>, command: Option<&str>, error: ErrorObject)
    {
        let line = match request {
            Some(request) => self.framing.error(request.id.as_ref(), request.notification, command, error),
            None => self.framing.error(None, false, command, error),
        };
        self.write(line);
    }

    /// The `stop` object for `event`, with what the session knows about it and the
    /// bundle, delta and pins the resume that led to it asked for.
    fn stop(&mut self, event: &StopEvent) -> Stop
    {
        let stop = self
            .debugger
            .stop(event)
            .unwrap_or_else(|_| Stop::from(event).with_signal_name(platform::signal_name));
        let options = self.pending.take().unwrap_or_default();
        self.debugger.with_bundle(stop, &options)
    }

    /// Write every event published so far. With `answered`, a terminal stop is the one the
    /// command being answered reports (`kill`, `quit`) and is not written as an event; a
    /// waiting `interrupt` is still answered with it.
    fn pump_events(&mut self, answered: bool)
    {
        for event in self.debugger.controller.drain_events() {
            self.forward(event, answered);
        }
    }

    /// Write the events the request caused (a `continued`, the output a kill drained),
    /// then `reply`, then the rest: a stop published after the request is reported after
    /// its answer, as the client sees it happen.
    fn reply_after_events(&mut self, reply: Option<String>, answered: bool)
    {
        let mut events = self.debugger.controller.drain_events().into_iter();
        for event in events.by_ref() {
            if matches!(
                event,
                ControllerEvent::Stopped(_)
                    | ControllerEvent::Exited(_)
                    | ControllerEvent::WaitFailed(_)
                    | ControllerEvent::WaitStopped(_)
            ) {
                self.write(reply);
                self.forward(event, answered);
                for event in events {
                    self.forward(event, answered);
                }
                return;
            }
            self.forward(event, answered);
        }
        self.write(reply);
    }

    fn forward(&mut self, event: ControllerEvent, answered: bool)
    {
        match event {
            ControllerEvent::Stopped(stop) | ControllerEvent::Exited(stop) => {
                if self.waiting.is_empty() {
                    let data = if stop.is_terminal() {
                        self.pending = None;
                        if answered {
                            None
                        } else {
                            Exited::from_stop(&stop).map(EventData::Exited)
                        }
                    } else {
                        Some(EventData::Stopped(self.stop(&stop)))
                    };
                    if let Some(data) = data {
                        self.write_event(data);
                    }
                } else {
                    let data = self.stop(&stop);
                    for waiting in std::mem::take(&mut self.waiting) {
                        let line = self
                            .framing
                            .response(&waiting.request, "interrupt", ResponseData::Stop(data.clone()));
                        self.write(line);
                    }
                }
            }
            ControllerEvent::WaitFailed(error) | ControllerEvent::WaitStopped(error) => {
                let error = ErrorObject::from(&error);
                if self.waiting.is_empty() {
                    self.write_error(None, None, error);
                } else {
                    for waiting in std::mem::take(&mut self.waiting) {
                        self.write_error(Some(&waiting.request), Some("interrupt"), error.clone());
                    }
                }
            }
            event => {
                if let Some(data) = EventData::from_controller(&event) {
                    self.write_event(data);
                }
            }
        }
    }

    /// Serve one request line. Returns `true` when it was `quit`.
    fn serve(&mut self, line: &str) -> bool
    {
        // A stop published before this line was read is reported before it is answered.
        self.pump_events(false);
        if line.trim().is_empty() {
            return false;
        }
        let request = match self.framing.parse(line) {
            Ok(request) => request,
            Err(rejected) => {
                let line = self
                    .framing
                    .error(rejected.id.as_ref(), rejected.notification, None, rejected.error);
                self.write(line);
                return false;
            }
        };
        let args = match &request.args {
            Args::Text(text) => Args::Text(text.trim().to_owned()),
            structured @ Args::Structured(_) => structured.clone(),
        };

        let (name, result, quit) = if let Some(command) = commands::find(&request.command) {
            let name = command.names()[0];
            let mut sink = io::sink();
            let mut err = io::sink();
            let flag = AtomicBool::new(false);
            let mut jobs = NoJobControl;
            let mut ctx = Ctx {
                debugger: self.debugger,
                out: &mut sink,
                err: &mut err,
                interrupt: &flag,
                jobs: &mut jobs,
                suspend: None,
                quit: false,
                format: OutputFormat::Rpc,
            };
            let result = run_request(&mut ctx, command, &args, &mut self.pending);
            (name, result, ctx.quit)
        } else if let Some(rpc_command) = RpcCommand::find(&request.command) {
            let result = rpc_command.run(self.debugger, &args).map(|data| Answer::Now(Box::new(data)));
            (rpc_command.name(), result, false)
        } else {
            let error = ErrorObject::new(
                ErrorCode::UnknownCommand,
                format!("unknown command '{}' (try 'help')", request.command),
            );
            self.write_error(Some(&request), None, error);
            return false;
        };
        // A notification gets no reply, so it cannot carry the stop or exit it caused:
        // that is written as an event.
        let replied = !request.notification;
        // Events the request caused (a `continued`, the output a kill drained) go before
        // its answer, as in batch mode.
        match result {
            Ok(Answer::Now(data)) => {
                let answered = replied && matches!(*data, ResponseData::Stop(_) | ResponseData::Quit(_));
                let line = self.framing.response(&request, name, *data);
                self.reply_after_events(line, answered);
            }
            Ok(Answer::AtStop) => {
                if replied {
                    self.waiting.push(Waiting { request });
                }
                self.pump_events(false);
            }
            Err(error) => {
                let line = self.framing.error(
                    request.id.as_ref(),
                    request.notification,
                    Some(name),
                    edit_during_step(name, error.0),
                );
                self.reply_after_events(line, quit && replied);
            }
        }
        quit
    }
}

/// `error` for request `name`, with the message that says what to do when it is the
/// controller refusing a breakpoint edit during a step ([`DebuggerError::EditDuringStep`]:
/// the [`Debugger`] is spawned with [`StepEditPolicy::Reject`]).
///
/// [`StepEditPolicy::Reject`]: ferros_controller::StepEditPolicy::Reject
fn edit_during_step(name: &str, error: ErrorObject) -> ErrorObject
{
    if error.code != ErrorCode::NotStopped || error.message != DebuggerError::EditDuringStep.to_string() {
        return error;
    }
    ErrorObject {
        message: format!("cannot '{name}' while a step runs; wait for its stop or send 'interrupt' first"),
        ..error
    }
}

/// Commands served by the JSON-lines and JSON-RPC request loop that are not in the REPL
/// command registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RpcCommand
{
    /// `async_backtrace`: read a task's logical async call chain.
    AsyncBacktrace,
}

impl RpcCommand
{
    fn find(name: &str) -> Option<Self>
    {
        match name {
            "async_backtrace" => Some(Self::AsyncBacktrace),
            _ => None,
        }
    }

    const fn name(self) -> &'static str
    {
        match self {
            Self::AsyncBacktrace => "async_backtrace",
        }
    }

    fn run(self, debugger: &mut Debugger, args: &Args) -> commands::CommandResult
    {
        match self {
            Self::AsyncBacktrace => {
                let task_id = match args {
                    Args::Text(text) => {
                        if text.is_empty() {
                            return Err(CommandError::invalid("usage: async_backtrace <task_id>"));
                        }
                        commands::parse_number(text)?
                    }
                    Args::Structured(map) => commands::decode::<AsyncBacktraceParams>("async_backtrace", map)?.task_id,
                };
                let frames = debugger.controller.async_backtrace(task_id)?;
                Ok(ResponseData::AsyncBacktrace(AsyncBacktrace::new(task_id, &frames)))
            }
        }
    }
}

/// How a request is answered.
enum Answer
{
    /// Now, with this payload.
    Now(Box<ResponseData>),
    /// With the next stop (an `interrupt` of the running program).
    AtStop,
}

/// Run `command` without waiting for the program: resume for a command that lets it run,
/// interrupt for `interrupt` while it runs, otherwise run the command as the REPL does.
/// Structured arguments go to [`ReplCommand::run_structured`](commands::ReplCommand::run_structured);
/// no command that resumes takes them.
fn run_request(
    ctx: &mut Ctx<'_>,
    command: &dyn commands::ReplCommand,
    args: &Args,
    pending: &mut Option<ResumeOptions>,
) -> Result<Answer, CommandError>
{
    let takes_options = bundle::TAKES_OPTIONS.contains(&command.names()[0]);
    let (options, args) = match args {
        Args::Structured(map) if takes_options => (
            ResumeOptions::from_params(&commands::decode(command.names()[0], map)?)?,
            String::new(),
        ),
        Args::Structured(map) => return command.run_structured(ctx, map).map(|data| Answer::Now(Box::new(data))),
        Args::Text(text) => commands::resume_options(command, text)?,
    };
    let args = args.as_str();
    if command.names()[0] == "interrupt" && args.is_empty() && ctx.status()?.running {
        ctx.controller().interrupt()?;
        return Ok(Answer::AtStop);
    }
    match command.resume_mode(ctx, args) {
        Some(mode) => {
            let mode = mode?;
            // The answer is the session as the resume left it: running, past its entry,
            // with the stop it resumed from. Read before the resume, so a stop that comes
            // at once does not change it; that stop follows as an event.
            let mut status = ctx.status_data()?;
            // The stop this resume leads to brings the bundle along.
            *pending = Some(options);
            if let Err(error) = ctx.controller().resume(mode) {
                *pending = None;
                return Err(error.into());
            }
            status.state = State::Running;
            status.at_entry = false;
            Ok(Answer::Now(Box::new(ResponseData::Status(status))))
        }
        None => command.run(ctx, args).map(|data| Answer::Now(Box::new(data))),
    }
}

/// Run the request loop on `input` and `out` until `quit`, the end of input or a closed
/// output, then release the process. `interrupt` is the Ctrl-C flag.
///
/// The `launched` or `attached` event is written first by the caller. Returns `true` when
/// the input was read to its end without error and the process was released cleanly;
/// failed requests are reported in band and do not count.
pub fn run(
    debugger: &mut Debugger,
    framing: Framing,
    input: impl BufRead + Send + 'static,
    out: &mut dyn Write,
    interrupt: &AtomicBool,
) -> bool
{
    let mut state = Loop::new(debugger, framing, out);
    let (tx, signals) = mpsc::channel();
    if let Err(error) = spawn_reader(input, tx.clone()) {
        state.write_error(
            None,
            None,
            ErrorObject::new(ErrorCode::IoError, format!("cannot start the stdin reader: {error}")),
        );
        return false;
    }
    let event_pending = Arc::new(AtomicBool::new(false));
    {
        let wake_tx = tx.clone();
        let pending = Arc::clone(&event_pending);
        state.debugger.controller.set_event_wake(Some(Arc::new(move || {
            if !pending.swap(true, Ordering::AcqRel) {
                let _ = wake_tx.send(Signal::Event);
            }
        })));
    }
    let _interrupt_wake = crate::repl::interrupt::WakeGuard::install(Arc::new(move || {
        let _ = tx.send(Signal::Interrupt);
    }));
    let mut ok = true;
    let mut quit = false;
    while !state.broken {
        event_pending.store(false, Ordering::Release);
        state.pump_events(false);
        if state.broken {
            break;
        }
        if interrupt.swap(false, Ordering::SeqCst)
            && state.debugger.controller.status().is_ok_and(|status| status.running)
            && let Err(error) = state.debugger.controller.interrupt()
        {
            warn!("interrupt failed: {error}");
        }
        match signals.recv() {
            Ok(Signal::Text(line)) => {
                if state.serve(&line) {
                    quit = true;
                    break;
                }
            }
            Ok(Signal::Event | Signal::Interrupt) => {}
            Ok(Signal::Failed(error)) => {
                state.write_error(
                    None,
                    None,
                    ErrorObject::new(ErrorCode::IoError, format!("reading requests: {error}")),
                );
                ok = false;
                break;
            }
            Ok(Signal::End) | Err(RecvError) => break,
        }
    }
    state.debugger.controller.set_event_wake(None);
    if !quit {
        // The end of input, or a client that went away: release as `quit` does. Requests
        // still waiting for a stop get no reply; the release's stop is not an event.
        state.waiting.clear();
        let released = state.debugger.finish();
        state.pump_events(true);
        if let Err(error) = released {
            let mut error = CommandError::from(error);
            error.0.message = format!("releasing the process: {}", error.0.message);
            state.write_error(None, None, error.0);
            ok = false;
        }
    }
    ok && !state.broken
}

#[cfg(test)]
mod tests;
