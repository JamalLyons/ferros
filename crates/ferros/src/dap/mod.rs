//! `ferros dap`: a Debug Adapter Protocol server over stdio (or one TCP connection with
//! `--port`, for debugging the adapter itself).
//!
//! The protocol types are hand-written in `ferros_protocol::dap`; [`transport`] frames
//! them. The engine handle is the same [`Controller`] the REPL uses, spawned with stdio
//! capture so the program's output becomes `output` events instead of corrupting the
//! protocol stream on our stdout.
//!
//! ## Threads
//!
//! One reader thread reads frames from the client and passes them over a channel. The
//! server thread owns the [`Controller`] and the writer: it blocks on that channel for
//! either a client frame or a wake from the controller's event hook, forwards the
//! controller's pending events, serves the next request, then forwards the events it
//! caused. A request therefore never runs ahead of a stop the controller already
//! published. Every message is written from that one thread, so `seq` numbers are in
//! order and a response is written before the events its request caused.
//!
//! ## Dispatch
//!
//! [`Server::dispatch`] looks a request's `command` up in each handler module in turn
//! ([`lifecycle::handler`], [`breakpoints::handler`], [`execution::handler`],
//! [`inspect::handler`], [`disassemble::handler`]); a module answers `Some(handler)` for the commands it owns. A
//! command no module owns gets a failed response naming it.
//!
//! ## Notices
//!
//! A warning about the process, a stop or a frame's variables ([`Notice`]) is an `output`
//! event of the `console` category: after the `launch` or `attach` response, before
//! `stopped`, and after the `variables` response for `Locals`. Each is sent once per session.
//!
//! ## Handles
//!
//! `frameId`s and `variablesReference`s are stop-scoped ([`handles`]): they belong to the
//! engine stop the controller's `Status::stop_generation` names, so a later stop (even an
//! internal one that publishes nothing) makes them stale. The server also forgets them
//! when a process starts, on every resume it asks for, and on every `continued` and end
//! of the process it forwards. An id from an earlier stop fails with `stale_handle`
//! instead of answering with the current stop's data.
//!
//! A handler returns the response body or a failure message. Events it causes that must
//! follow its response (`initialized` after `initialize`, `stopped` after
//! `configurationDone`) are queued with [`Server::queue_event`] and written after the
//! response.

mod breakpoints;
mod disassemble;
mod execution;
mod handles;
mod inspect;
mod lifecycle;
#[cfg(test)]
mod tests;
pub mod transport;

use std::io::{self, BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvError, Sender};
use std::thread;

use ferros_controller::{Controller, ControllerEvent, Notice, StdioCapture};
use ferros_core::{Session, StopEvent, ThreadId};
use ferros_protocol::dap::events::thread_id;
use ferros_protocol::dap::{
    ContinuedEventBody, Event, ExitedEventBody, OutputCategory, OutputEventBody, ProtocolMessage, Request, Response,
    StoppedEventBody,
};
use ferros_protocol::stop::describe_signal;
use ferros_utils::{debug, info, warn};
use serde::Serialize;
use serde_json::Value;

use crate::source_map::SourceMaps;
use crate::{notices, platform};

/// Makes the engine for one `launch` or `attach`: a fresh [`Session`] and, where the
/// platform supports it, the capture of a launched program's stdout and stderr.
pub type Engine = Box<dyn FnMut() -> io::Result<(Session, Option<Box<dyn StdioCapture>>)>>;

/// The production engine: the platform's session and stdio capture.
fn platform_engine() -> Engine
{
    Box::new(|| {
        let session = crate::platform::create_session().map_err(io::Error::other)?;
        let capture = crate::platform::stdio_capture()?;
        Ok((session, Some(capture)))
    })
}

/// Run `ferros dap` to the end of the client's session: over stdin and stdout, or over
/// the first TCP connection to `127.0.0.1:<port>` (the address is printed on stderr;
/// port 0 picks a free one). `source_maps` says where source files with replaced paths are.
///
/// # Errors
///
/// A transport error (an unreadable frame, a closed output), or the listener's error.
pub fn run(port: Option<u16>, source_maps: SourceMaps) -> io::Result<()>
{
    let _termination = crate::termination::Watch::start();
    match port {
        None => {
            let server = Server::new(Box::new(io::stdout()), platform_engine()).with_source_maps(source_maps);
            server.serve(BufReader::new(io::stdin()))
        }
        Some(port) => {
            let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
            eprintln!("ferros dap: listening on {}", listener.local_addr()?);
            let (stream, peer) = listener.accept()?;
            info!("dap client connected from {peer}");
            let reader = BufReader::new(stream.try_clone()?);
            Server::new(Box::new(stream), platform_engine())
                .with_source_maps(source_maps)
                .serve(reader)
        }
    }
}

/// What a handler answers: the response body, or why the request failed.
type Reply = Result<Option<Value>, String>;

/// A request handler.
type Handler = fn(&mut Server, &Request) -> Reply;

/// The handler of `command`, from the first module that owns it.
fn find_handler(command: &str) -> Option<Handler>
{
    lifecycle::handler(command)
        .or_else(|| breakpoints::handler(command))
        .or_else(|| execution::handler(command))
        .or_else(|| inspect::handler(command))
        .or_else(|| disassemble::handler(command))
}

/// What wakes the DAP server loop.
enum Input
{
    /// One frame's payload from the client.
    Frame(Vec<u8>),
    /// The client closed the stream.
    End,
    /// The stream failed or a header was malformed.
    Failed(io::Error),
    /// The controller published one or more events (or stopped).
    Event,
}

/// Work a test runs with the controller at a fixed point of a request.
#[cfg(test)]
type StatusHook = Box<dyn FnOnce(&Controller)>;

/// The process the client asked for and how far its startup has got.
struct Debuggee
{
    controller: Controller,
    /// Launched (`true`) or attached (`false`).
    launched: bool,
    /// `stopOnEntry` of the launch: report the entry stop at `configurationDone`
    /// instead of running.
    stop_on_entry: bool,
    /// `configurationDone` has started it (or reported its entry stop).
    configured: bool,
}

/// The DAP server: one client session.
pub struct Server
{
    writer: Box<dyn Write>,
    engine: Engine,
    /// Where source files with replaced paths are.
    source_maps: SourceMaps,
    /// The `seq` of the next message written.
    seq: i64,
    debuggee: Option<Debuggee>,
    /// `configurationDone` arrived before `launch` or `attach`.
    configuration_done: bool,
    /// The thread the client last saw stop, named by `continued` events of a
    /// whole-process resume.
    focus_thread: Option<ThreadId>,
    /// The threads of the last stop with their names, answered to `threads` while the
    /// program runs.
    threads: Vec<(ThreadId, Option<String>)>,
    /// `terminated` was sent.
    terminated: bool,
    /// The client disconnected; the server stops after this response.
    finished: bool,
    /// Events to write after the current response.
    queued: Vec<Event>,
    /// The client's breakpoints, kept across launches.
    breakpoints: breakpoints::Table,
    /// The frame ids and variable references of the current stop.
    handles: handles::Handles,
    /// The notices the client's debug console already has.
    notices: notices::Shown,
    /// Wake callback installed on each spawned [`Controller`] while [`Server::serve`] runs.
    event_wake: Option<Arc<dyn Fn() + Send + Sync>>,
    /// Coalesces multiple controller event wakes into a single [`Input::Event`] in flight.
    event_pending: Arc<AtomicBool>,
    /// Run once, right after the next inspection request sampled the controller's
    /// status: lets a test make the program stop between that sample and the read.
    #[cfg(test)]
    after_status: Option<StatusHook>,
    /// Run once, right after the process started: lets a test attach notices to it.
    #[cfg(test)]
    after_start: Option<StatusHook>,
}

impl Server
{
    /// A server writing its messages to `writer` and making engines with `engine`.
    #[must_use]
    pub fn new(writer: Box<dyn Write>, engine: Engine) -> Self
    {
        Self {
            writer,
            engine,
            source_maps: SourceMaps::default(),
            seq: 1,
            debuggee: None,
            configuration_done: false,
            focus_thread: None,
            threads: Vec::new(),
            terminated: false,
            finished: false,
            queued: Vec::new(),
            breakpoints: breakpoints::Table::default(),
            handles: handles::Handles::default(),
            notices: notices::Shown::default(),
            event_wake: None,
            event_pending: Arc::new(AtomicBool::new(false)),
            #[cfg(test)]
            after_status: None,
            #[cfg(test)]
            after_start: None,
        }
    }

    /// This server with `source_maps` for every program it debugs.
    #[must_use]
    fn with_source_maps(mut self, source_maps: SourceMaps) -> Self
    {
        self.source_maps = source_maps;
        self
    }

    /// Serve requests read from `reader` until the client disconnects or closes the
    /// stream. The debuggee is released on the way out (a launched one is killed).
    ///
    /// # Errors
    ///
    /// The transport error that ended the session, or a failure to start the reader
    /// thread.
    pub fn serve(mut self, reader: impl BufRead + Send + 'static) -> io::Result<()>
    {
        let (tx, inputs) = mpsc::channel();
        self.event_pending.store(false, Ordering::Release);
        {
            let wake_tx = tx.clone();
            let pending = Arc::clone(&self.event_pending);
            self.event_wake = Some(Arc::new(move || {
                if !pending.swap(true, Ordering::AcqRel) {
                    let _ = wake_tx.send(Input::Event);
                }
            }));
        }
        spawn_reader(reader, tx)?;
        let result = self.serve_inputs(&inputs);
        self.event_wake = None;
        if let Some(debuggee) = self.debuggee.take()
            && let Err(error) = debuggee.controller.release()
        {
            warn!("dap: releasing the debuggee failed: {error}");
        }
        result
    }

    /// The debuggee's controller.
    fn controller(&self) -> Result<&Controller, String>
    {
        self.debuggee
            .as_ref()
            .map(|debuggee| &debuggee.controller)
            .ok_or_else(|| "there is no process".to_owned())
    }

    fn serve_inputs(&mut self, inputs: &Receiver<Input>) -> io::Result<()>
    {
        while !self.finished {
            match inputs.recv() {
                Ok(Input::Frame(payload)) => {
                    // A stop published while the frame waited is reported first, so the
                    // request sees (and its ids belong to) the stop the client is told of.
                    self.event_pending.store(false, Ordering::Release);
                    self.forward_events()?;
                    self.handle_frame(&payload)?;
                }
                Ok(Input::Event) => {
                    self.event_pending.store(false, Ordering::Release);
                }
                Ok(Input::End) | Err(RecvError) => {
                    info!("dap: the client closed the stream");
                    return Ok(());
                }
                Ok(Input::Failed(error)) => return Err(error),
            }
            if !self.finished {
                self.forward_events()?;
            }
        }
        Ok(())
    }

    /// Serve one frame. A payload that is not a request is answered on the console
    /// (there is no request to fail).
    fn handle_frame(&mut self, payload: &[u8]) -> io::Result<()>
    {
        match ProtocolMessage::from_bytes(payload) {
            Ok(ProtocolMessage::Request(request)) => self.dispatch(&request),
            Ok(other) => {
                debug!("dap: ignoring a client message that is not a request: {other:?}");
                Ok(())
            }
            Err(error) => self.console(&format!("ferros dap: unreadable message: {error}\n")),
        }
    }

    /// Answer `request` with its handler, then write the events it queued.
    fn dispatch(&mut self, request: &Request) -> io::Result<()>
    {
        debug!("dap request {} ({})", request.command, request.seq);
        let reply = match find_handler(&request.command) {
            Some(handler) => handler(self, request),
            None => Err(format!("unsupported request: {}", request.command)),
        };
        let seq = self.next_seq();
        let response = match reply {
            Ok(body) => Response::success(seq, request, body),
            Err(message) => {
                self.queued.clear();
                Response::failure(seq, request, message)
            }
        };
        self.write(ProtocolMessage::Response(response))?;
        for event in std::mem::take(&mut self.queued) {
            self.write(ProtocolMessage::Event(event))?;
        }
        Ok(())
    }

    /// Queue event `name` with `body`, written after the current response.
    fn queue_event(&mut self, name: &str, body: Option<impl Serialize>)
    {
        let event = Event {
            seq: 0,
            event: name.to_owned(),
            body: body.map(to_value),
        };
        self.queued.push(event);
    }

    /// Write event `name` with `body` now.
    fn send_event(&mut self, name: &str, body: Option<impl Serialize>) -> io::Result<()>
    {
        let event = Event {
            seq: 0,
            event: name.to_owned(),
            body: body.map(to_value),
        };
        self.write(ProtocolMessage::Event(event))
    }

    /// Write `text` to the client's debug console.
    fn console(&mut self, text: &str) -> io::Result<()>
    {
        self.send_event("output", Some(console_output(text.to_owned())))
    }

    /// Queue the `notices` the client's debug console does not have yet, written there after
    /// the current response.
    fn queue_notices(&mut self, notices: &[Notice])
    {
        let text = self.notices.new_lines(notices);
        if !text.is_empty() {
            self.queue_event("output", Some(console_output(text)));
        }
    }

    /// Write `message`, numbering it. Taken by value so numbering an event does not copy
    /// its body.
    fn write(&mut self, mut message: ProtocolMessage) -> io::Result<()>
    {
        match &mut message {
            ProtocolMessage::Event(event) => event.seq = self.next_seq(),
            ProtocolMessage::Response(_) | ProtocolMessage::Request(_) => {}
        }
        crate::termination::hold();
        transport::write_frame(&mut self.writer, &message.to_bytes())
    }

    fn next_seq(&mut self) -> i64
    {
        let seq = self.seq;
        self.seq += 1;
        seq
    }

    /// Forward every event the controller published since the last call.
    fn forward_events(&mut self) -> io::Result<()>
    {
        let Some(debuggee) = &self.debuggee else {
            return Ok(());
        };
        for event in debuggee.controller.drain_events() {
            self.forward(event)?;
        }
        Ok(())
    }

    /// Turn one controller event into DAP events.
    fn forward(&mut self, event: ControllerEvent) -> io::Result<()>
    {
        // A stop does not clear the handles: the resume before it did, and ids are keyed by
        // the engine's stop generation, so ids handed out for this stop stay valid.
        if matches!(event, ControllerEvent::Continued { .. } | ControllerEvent::Exited(_)) {
            self.handles.invalidate();
        }
        match event {
            ControllerEvent::Output(output) => self.send_event("output", Some(OutputEventBody::from(&output))),
            ControllerEvent::Continued { thread } => {
                let body = ContinuedEventBody {
                    thread_id: thread.or(self.focus_thread).map_or(0, thread_id),
                    all_threads_continued: thread.is_none(),
                };
                self.send_event("continued", Some(body))
            }
            ControllerEvent::Stopped(stop) => self.stopped(&stop),
            ControllerEvent::Exited(stop) => self.exited(&stop),
            ControllerEvent::WaitFailed(error) => self.console(&format!(
                "ferros dap: waiting for the program failed; the program can no longer be followed: {error}\n"
            )),
            ControllerEvent::WaitStopped(error) => self.console(&format!(
                "ferros dap: waiting for the program failed; the program is stopped: {error}\n"
            )),
            ControllerEvent::OutputDropped { bytes } => {
                self.console(&format!("[ferros: {bytes} bytes of program output dropped]\n"))
            }
            ControllerEvent::Log(message) => {
                if message.dropped_before > 0 {
                    self.console(&format!("[ferros: {} log messages dropped]\n", message.dropped_before))?;
                }
                self.console(&format!("{}\n", message.text))
            }
            ControllerEvent::BreakpointChanged(logical) => {
                if let Some(body) = breakpoints::update(&mut self.breakpoints, &logical) {
                    self.send_event("breakpoint", Some(body))
                } else {
                    Ok(())
                }
            }
            other => {
                debug!("dap: no DAP event for {other:?}");
                Ok(())
            }
        }
    }

    /// Report a non-terminal stop, remembering its thread and the thread list. The
    /// `description` names the function and `file:line` the REPL reports for the stop
    /// (for a breakpoint or a step). A breakpoint stop names the client's id of the
    /// breakpoint hit; a stop that names no
    /// thread (a pause) names the focus thread, so the client has a thread to show.
    /// Breakpoints whose sites changed are reported first, as `breakpoint` events, then the
    /// stop's new notices, on the debug console.
    fn stopped(&mut self, stop: &StopEvent) -> io::Result<()>
    {
        if let Some(thread) = stop.thread() {
            self.focus_thread = Some(thread);
        }
        let mut hit = None;
        let mut description = None;
        let mut pc = None;
        let mut notices = String::new();
        if let Some(debuggee) = &self.debuggee {
            if let Ok((threads, selected)) = debuggee.controller.named_threads() {
                // A focus thread that has exited gives way to the selected one.
                self.focus_thread = self
                    .focus_thread
                    .filter(|focus| threads.iter().any(|(thread, _)| thread == focus))
                    .or(selected);
                self.threads = threads;
            }
            if !stop.is_terminal()
                && let Ok(details) = debuggee.controller.stop_details(stop.clone())
            {
                hit = details.breakpoint.and_then(|hit| self.breakpoints.dap_id(hit.id));
                pc = details.pc;
                let position = ferros_protocol::stop::SourcePosition::from(&details.position);
                notices = self.notices.new_lines(&details.notices);
                description = Some(crate::repl::output::describe_position(&position)).filter(|text| !text.is_empty());
            }
        }
        for changed in breakpoints::refresh(self) {
            self.send_event("breakpoint", Some(changed))?;
        }
        if !notices.is_empty() {
            self.console(&notices)?;
        }
        match StoppedEventBody::from_stop(stop, platform::signal_name, pc) {
            Some(mut body) => {
                body.thread_id = body.thread_id.or_else(|| self.focus_thread.map(thread_id));
                body.hit_breakpoint_ids = hit.map(|id| vec![id]);
                body.description = description;
                self.send_event("stopped", Some(body))
            }
            None => self.exited(stop),
        }
    }

    /// Report the end of the process: `exited` with its code (a kill has none), then
    /// `terminated`, once.
    fn exited(&mut self, stop: &StopEvent) -> io::Result<()>
    {
        self.threads.clear();
        if let StopEvent::Killed {
            signal,
            detail: Some(why),
        } = stop
        {
            let signal = describe_signal(*signal, platform::signal_name(*signal));
            self.console(&format!("ferros: the program was killed by {signal}: {why}\n"))?;
        }
        if let StopEvent::Exited { code } = stop {
            self.send_event(
                "exited",
                Some(ExitedEventBody {
                    exit_code: i64::from(*code),
                }),
            )?;
        }
        self.terminate_session()
    }

    /// Send `terminated` unless it was sent already.
    fn terminate_session(&mut self) -> io::Result<()>
    {
        if self.terminated {
            return Ok(());
        }
        self.terminated = true;
        self.send_event("terminated", None::<Value>)
    }
}

/// `text` for the client's debug console.
fn console_output(text: String) -> OutputEventBody
{
    OutputEventBody {
        category: OutputCategory::Console,
        output: text,
    }
}

/// Read frames from `reader` on a thread of their own and send them on `send`.
fn spawn_reader(mut reader: impl BufRead + Send + 'static, send: Sender<Input>) -> io::Result<()>
{
    thread::Builder::new().name("ferros-dap-reader".into()).spawn(move || {
        loop {
            let input = match transport::read_frame(&mut reader) {
                Ok(Some(payload)) => Input::Frame(payload),
                Ok(None) => Input::End,
                Err(error) => Input::Failed(error),
            };
            let last = !matches!(input, Input::Frame(_));
            if send.send(input).is_err() || last {
                return;
            }
        }
    })?;
    Ok(())
}

/// `value` as JSON.
///
/// # Panics
/// Never: the DAP body types serialize to JSON.
fn to_value(value: impl Serialize) -> Value
{
    serde_json::to_value(value).expect("DAP bodies always serialize")
}
