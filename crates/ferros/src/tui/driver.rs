//! The driver thread: the only owner of the [`Debugger`] (and so the controller) while the
//! TUI runs (`docs/design/tui.md`, section 4, "Threads and the event loop").
//!
//! The UI thread never calls the controller. It sends [`Cmd`]s with [`Driver::send`], which
//! never blocks, and receives [`Update`]s as [`Msg::Engine`] on its one channel. The driver
//! serves one command at a time; a slow one (a resume that first steps over breakpoints, a
//! large frame read) delays only the driver, never the UI thread. `Ctrl-C` reaches the
//! program through [`Driver::interrupter`], which the UI thread holds, even while the driver
//! waits on a slow request.
//!
//! The driver sleeps on its own channel. It wakes for a command, or when the controller
//! publishes events (the controller's `event_wake` hook, as `ferros rpc` uses it). On every
//! wake it drains the controller's events before serving anything, so the UI sees a stop
//! before the answer to a command sent after it. Each event becomes one update, except:
//!
//! - consecutive `Output` events become one [`Update::Output`];
//! - a stop becomes one [`Update::Stopped`] with a [`StopSnapshot`] read with stamped reads
//!   right after it (status, stop details, the selected thread's stack up to
//!   [`STACK_LIMIT`] frames, the selected frame's top-level nodes, breakpoints, catch
//!   panic, threads).
//!   [`Cmd::MoreFrames`] reads another [`STACK_LIMIT`] frames and answers with
//!   [`Update::Stack`]. [`Cmd::ThreadFrames`] reads the top [`THREAD_FRAME_LIMIT`] frames of
//!   the threads the Threads pane shows and answers with [`Update::ThreadFrames`].
//!
//! Every per-stop read ([`Update::Stopped`], [`Update::Stack`], [`Update::ThreadFrames`],
//! [`Update::Frame`], [`Update::Children`]) carries
//! the `stop_generation` it was read in, so the UI drops one that belongs to an earlier stop.
//!
//! Startup commands (`ferros launch --tui -c <line>`) run on the driver thread, as the
//! REPL runs them, before the first snapshot ([`Driver::spawn_with`]). Their text output
//! and the program output they wait through are not shown; the first line that fails
//! becomes an [`Update::Message`] and the rest are skipped. The first snapshot then
//! carries the stop they left the program in.
//!
//! The controller is built with [`StepEditPolicy::Reject`](ferros_controller::StepEditPolicy::Reject)
//! ([`Debugger::start`]): a breakpoint edit while a step runs fails at once and becomes an
//! [`Update::Message`] ([`STEP_EDIT_REFUSED`]), so the driver never waits for a step that
//! may not stop.

use std::io;
use std::path::Path as FilePath;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};

use ferros_controller::{
    BreakpointLocation, ControllerEvent, DebuggerError, Interrupter, LogicalBreakpoint, LogicalBreakpointId, NodeEvaluation,
    Output, Path, StopDetails, StopEvent, ThreadId,
};
use ferros_protocol::payloads::Quit;

use super::msg::{Cmd, Msg, StopSnapshot, Update};
use crate::repl::jobs::NoJobControl;
use crate::repl::{self, Ctx, Debugger, OutputFormat, Ran};

/// The message for a breakpoint edit refused while a step runs (`docs/design/tui.md`, R5).
pub const STEP_EDIT_REFUSED: &str = "a step is running: Ctrl-C to stop it, then edit";

/// The most frames a stop snapshot reads for the selected thread.
pub const STACK_LIMIT: usize = 64;

/// The most frames [`Cmd::ThreadFrames`] reads per thread: enough for the top frame and the
/// first frame with source of a thread waiting in the system (`docs/design/tui.md`, section 5).
pub const THREAD_FRAME_LIMIT: usize = 8;

/// What wakes the driver.
enum Wake
{
    /// A command from the UI thread.
    Cmd(Cmd),
    /// The controller published events.
    Events,
}

/// The running driver thread. [`quit`](Self::quit) releases the process and ends it;
/// dropping it does the same.
pub struct Driver
{
    inbox: Sender<Wake>,
    interrupter: Interrupter,
    handle: Option<JoinHandle<ferros_core::Result<Quit>>>,
}

impl Driver
{
    /// Move `debugger` to a new driver thread that sends its updates to `ui`.
    ///
    /// The first update is a [`Update::Stopped`] for the stop the process starts in (at
    /// entry after a launch, where the attach stopped it), which publishes no event.
    ///
    /// # Errors
    ///
    /// The thread could not be spawned; `debugger` is dropped, which releases the process.
    #[cfg_attr(not(test), expect(dead_code, reason = "the TUI starts with `spawn_with`"))]
    pub fn spawn(debugger: Debugger, ui: Sender<Msg>) -> io::Result<Self>
    {
        Self::spawn_with(debugger, ui, Vec::new())
    }

    /// [`spawn`](Self::spawn), first running the REPL command lines in `startup` on the
    /// driver thread (`ferros launch --tui -c 'break f' -c continue`). The first update is
    /// then the snapshot of the stop they leave the program in, after an
    /// [`Update::Message`] naming the first line that failed, if one did.
    ///
    /// # Errors
    ///
    /// As for [`spawn`](Self::spawn).
    pub fn spawn_with(debugger: Debugger, ui: Sender<Msg>, startup: Vec<String>) -> io::Result<Self>
    {
        let (inbox, wakes) = mpsc::channel();
        let interrupter = debugger.controller.interrupter();
        let pending = Arc::new(AtomicBool::new(false));
        {
            let inbox = inbox.clone();
            let pending = Arc::clone(&pending);
            debugger.controller.set_event_wake(Some(Arc::new(move || {
                // One wake per burst: the driver drains every queued event when it wakes.
                if !pending.swap(true, Ordering::AcqRel) {
                    let _ = inbox.send(Wake::Events);
                }
            })));
        }
        let state = Serve {
            debugger,
            ui,
            pending,
            thread: None,
            frame: 0,
            stack_limit: STACK_LIMIT,
        };
        let handle = thread::Builder::new()
            .name("ferros-tui-driver".to_owned())
            .spawn(move || state.run(&startup, &wakes))?;
        Ok(Self {
            inbox,
            interrupter,
            handle: Some(handle),
        })
    }

    /// Queue `cmd` for the driver. Never blocks. Returns `false` when the driver has ended.
    pub fn send(&self, cmd: Cmd) -> bool
    {
        self.inbox.send(Wake::Cmd(cmd)).is_ok()
    }

    /// A handle that interrupts the running program from the UI thread, even while the
    /// driver waits on a slow request.
    pub fn interrupter(&self) -> Interrupter
    {
        self.interrupter.clone()
    }

    /// Release the process (kill a launch, detach an attach), wait for the driver to end,
    /// and return what the release did. The driver also sends it as [`Update::Released`].
    ///
    /// # Errors
    ///
    /// The kill or detach error, or [`DebuggerError::ControllerStopped`] when the driver
    /// thread panicked.
    pub fn quit(mut self) -> ferros_core::Result<Quit>
    {
        self.join()
    }

    fn join(&mut self) -> ferros_core::Result<Quit>
    {
        let Some(handle) = self.handle.take() else {
            return Err(DebuggerError::ControllerStopped);
        };
        let _ = self.inbox.send(Wake::Cmd(Cmd::Quit));
        handle.join().unwrap_or(Err(DebuggerError::ControllerStopped))
    }
}

impl Drop for Driver
{
    fn drop(&mut self)
    {
        let _ = self.join();
    }
}

/// The driver thread's state.
struct Serve
{
    debugger: Debugger,
    ui: Sender<Msg>,
    /// A wake is queued and not yet taken.
    pending: Arc<AtomicBool>,
    /// The selected thread, as the last snapshot or [`Cmd::SelectThread`] left it.
    thread: Option<ThreadId>,
    /// The selected frame's index, as the last snapshot or [`Cmd::SelectFrame`] left it.
    frame: usize,
    /// How many frames the next stack read asks for. A stop resets it to [`STACK_LIMIT`];
    /// [`Cmd::MoreFrames`] adds another [`STACK_LIMIT`].
    stack_limit: usize,
}

impl Serve
{
    /// Serve commands and forward events until [`Cmd::Quit`] (or every sender is gone),
    /// then release the process.
    fn run(mut self, startup: &[String], wakes: &Receiver<Wake>) -> ferros_core::Result<Quit>
    {
        match self.startup(startup) {
            // A startup line ended the process: there is no stop to read.
            Some(event) if event.is_terminal() => self.send(Update::Exited(event)),
            event => self.stopped(event),
        }
        loop {
            self.pending.store(false, Ordering::Release);
            self.pump();
            match wakes.recv() {
                Ok(Wake::Events) => {}
                Ok(Wake::Cmd(Cmd::Quit)) | Err(_) => return self.release(),
                Ok(Wake::Cmd(cmd)) => {
                    let answer = self.serve(cmd);
                    self.pump();
                    if let Some(answer) = answer {
                        self.send(answer);
                    }
                }
            }
        }
    }

    /// Run the startup command lines in order, stopping at the first that fails (it
    /// becomes an [`Update::Message`]). Returns the stop they left the program in, or
    /// `None` when no line ran (the launch or attach stop publishes no event).
    fn startup(&mut self, lines: &[String]) -> Option<StopEvent>
    {
        if lines.is_empty() {
            return None;
        }
        let interrupt = AtomicBool::new(false);
        let mut jobs = NoJobControl;
        let (mut out, mut err) = (io::sink(), io::sink());
        for line in lines {
            // These end the session or give the process up; reject them before they run.
            let verb = line.split_whitespace().next().unwrap_or_default();
            if matches!(verb, "quit" | "q" | "exit" | "detach") {
                self.send(Update::Message(format!(
                    "startup command `{line}` failed: `{verb}` is not a startup command"
                )));
                break;
            }
            let mut ctx = Ctx {
                debugger: &mut self.debugger,
                out: &mut out,
                err: &mut err,
                interrupt: &interrupt,
                jobs: &mut jobs,
                suspend: None,
                quit: false,
                format: OutputFormat::Text,
            };
            let failed = match repl::run_line(&mut ctx, line) {
                Some(Ran { result: Err(error), .. }) => Some(error.to_string()),
                _ => None,
            };
            if let Some(error) = failed {
                self.send(Update::Message(format!("startup command `{line}` failed: {error}")));
                break;
            }
        }
        // The stops the lines waited for were consumed; anything else they left queued
        // (output, a `continued`) is not shown.
        let _ = self.debugger.controller.drain_events();
        self.debugger.controller.status().ok().and_then(|status| status.last_stop)
    }

    fn send(&self, update: Update)
    {
        // The UI thread may be gone (the terminal failed); the driver still serves `Quit`.
        let _ = self.ui.send(Msg::Engine(update));
    }

    /// Forward every event published so far.
    fn pump(&mut self)
    {
        for next in coalesce(self.debugger.controller.drain_events()) {
            match next {
                Next::Send(update) => self.send(update),
                Next::Stop(event) => self.stopped(Some(event)),
            }
        }
    }

    /// Read and send the snapshot of the stop the process is in.
    fn stopped(&mut self, event: Option<StopEvent>)
    {
        let update = self.snapshot_update(event);
        self.send(update);
    }

    /// The snapshot of the stop the process is in, as an update.
    fn snapshot_update(&mut self, event: Option<StopEvent>) -> Update
    {
        match self.snapshot(event) {
            Ok(snapshot) => Update::Stopped(Box::new(snapshot)),
            Err(error) => Update::Failed(format!("reading the stop: {error}")),
        }
    }

    /// Everything the panes show at a stop. `event` is `None` for the stop a launch or
    /// attach starts in. A read that has nothing to show (no stack without unwind info, no
    /// locals without debug info) leaves its part empty; only a controller that stopped
    /// answering fails the snapshot.
    fn snapshot(&mut self, event: Option<StopEvent>) -> Result<StopSnapshot, DebuggerError>
    {
        // A new stop starts paging from the first page again.
        self.stack_limit = STACK_LIMIT;
        let controller = &self.debugger.controller;
        let status = controller.status()?;
        let details = match &event {
            Some(event) => controller.stop_details(event.clone())?,
            None => StopDetails::default(),
        };
        let thread = status.selected_thread;
        let selected_frame = status.selected_frame;
        let mut stop_generation = status.stop_generation;
        let mut frames = Vec::new();
        let mut nodes = Vec::new();
        if let Some(thread) = thread {
            if let Ok(trace) = controller.stack_trace_stamped(thread, self.stack_limit) {
                stop_generation = trace.stop_generation;
                frames = trace.value.frames().to_vec();
            }
            if let Ok(read) = controller.frame_nodes_stamped(thread, selected_frame)
                && read.stop_generation == stop_generation
            {
                nodes = read.value;
            }
        }
        let breakpoints = controller.breakpoints()?;
        let break_on_panic = controller.break_on_panic()?;
        let (threads, _) = controller.threads().unwrap_or_default();
        self.thread = thread;
        self.frame = selected_frame;
        Ok(StopSnapshot {
            stop_generation,
            status,
            event,
            details,
            frames,
            selected_frame,
            nodes,
            breakpoints,
            break_on_panic,
            threads,
            selected_thread: thread,
        })
    }

    /// Serve one command other than [`Cmd::Quit`] and return its answer, if any.
    ///
    /// The caller pumps events before sending the answer: a stamped read served in a new
    /// stop is answered after that stop's snapshot, never before it.
    fn serve(&mut self, cmd: Cmd) -> Option<Update>
    {
        match cmd {
            Cmd::Resume(mode) => {
                // The `Continued` event becomes `Update::Running` on the next pump.
                let resumed = self.debugger.controller.resume(mode);
                resumed
                    .err()
                    .map(|error| Update::Message(format!("cannot resume: {}", edit_hint(error))))
            }
            Cmd::Interrupt => {
                let interrupted = self.debugger.controller.interrupt();
                interrupted
                    .err()
                    .map(|error| Update::Message(format!("cannot interrupt: {error}")))
            }
            Cmd::SelectFrame(index) => Some(self.select_frame(index)),
            Cmd::MoreFrames => Some(self.more_frames()),
            Cmd::SelectThread(thread) => match self.debugger.controller.select_thread(thread) {
                // A new thread has its own stack and locals: send them as one snapshot of
                // the same stop.
                Ok(()) => {
                    let event = self.debugger.controller.status().ok().and_then(|status| status.last_stop);
                    Some(self.snapshot_update(event))
                }
                Err(error) => Some(Update::Message(format!("cannot select thread {}: {error}", thread.raw()))),
            },
            Cmd::ThreadFrames(threads) => Some(self.thread_frames(threads)),
            Cmd::Expand { path, start, count } => Some(self.expand(path, start, count)),
            Cmd::ToggleBreakpoint { file, line } => Some(self.toggle_breakpoint(&file, line)),
            Cmd::SetBreakpointEnabled { id, enabled } => {
                let controller = &self.debugger.controller;
                let edited = if enabled {
                    controller.enable_breakpoint(id)
                } else {
                    controller.disable_breakpoint(id)
                };
                Some(self.edited(edited))
            }
            Cmd::DeleteBreakpoint(id) => {
                let deleted = self.debugger.controller.delete_breakpoint(id);
                Some(self.edited(deleted))
            }
            Cmd::SetBreakOnPanic(enabled) => {
                let controller = &self.debugger.controller;
                Some(
                    match controller
                        .set_break_on_panic(enabled)
                        .and_then(|()| controller.break_on_panic())
                    {
                        Ok(enabled) => Update::BreakOnPanic(enabled),
                        Err(error) => Update::Message(edit_refused(error, "cannot change catch panic")),
                    },
                )
            }
            // The Console pane's task (#824) runs REPL lines here; until then the driver says so.
            Cmd::RunCommand(line) => Some(Update::Console(format!("not available yet: {line}"))),
            Cmd::Quit => None,
        }
    }

    /// Read another page of the selected thread's stack. A failed read leaves the limit
    /// where it was, so the next `more` asks for the same page again.
    fn more_frames(&mut self) -> Update
    {
        let Some(thread) = self.thread else {
            return Update::Message("no thread is selected".to_owned());
        };
        let limit = self.stack_limit.saturating_add(STACK_LIMIT);
        match self.debugger.controller.stack_trace_stamped(thread, limit) {
            Ok(trace) => {
                let frames = trace.value.frames().to_vec();
                let truncated = frames.len() >= limit;
                self.stack_limit = limit;
                Update::Stack {
                    stop_generation: trace.stop_generation,
                    frames,
                    truncated,
                }
            }
            Err(error) => Update::Message(format!("cannot read the stack: {error}")),
        }
    }

    /// Read the top [`THREAD_FRAME_LIMIT`] frames of each of `threads`, all in one stop.
    /// A thread whose stack cannot be read (it has no unwind info) gets no frames; a read of
    /// a later stop than the first is dropped, so every row belongs to one stop.
    fn thread_frames(&self, threads: Vec<ThreadId>) -> Update
    {
        let controller = &self.debugger.controller;
        let mut stop_generation = None;
        let mut frames = Vec::with_capacity(threads.len());
        for thread in threads {
            let top = match controller.stack_trace_stamped(thread, THREAD_FRAME_LIMIT) {
                Ok(trace) if *stop_generation.get_or_insert(trace.stop_generation) == trace.stop_generation => {
                    trace.value.frames().to_vec()
                }
                Ok(_) => break,
                Err(DebuggerError::NotStopped) => return Update::Message("the program is running".to_owned()),
                Err(_) => Vec::new(),
            };
            frames.push((thread, top));
        }
        let stop_generation = match stop_generation {
            Some(generation) => generation,
            None => match controller.status() {
                Ok(status) => status.stop_generation,
                Err(error) => return Update::Message(format!("cannot read the threads: {error}")),
            },
        };
        Update::ThreadFrames { stop_generation, frames }
    }

    fn select_frame(&mut self, index: usize) -> Update
    {
        let Some(thread) = self.thread else {
            return Update::Message("no thread is selected".to_owned());
        };
        let controller = &self.debugger.controller;
        let read = controller
            .select_frame(index)
            .and_then(|_| controller.frame_nodes_stamped(thread, index));
        match read {
            Ok(read) => {
                self.frame = index;
                Update::Frame {
                    stop_generation: read.stop_generation,
                    index,
                    nodes: read.value,
                }
            }
            Err(error) => Update::Message(format!("cannot select frame {index}: {error}")),
        }
    }

    /// Read a page of the children of the value at `path` in the selected frame. Values are
    /// named by path, not by a handle the UI keeps (`docs/design/tui.md`, decision on #779),
    /// so an expansion can be asked again after a step.
    fn expand(&self, path: String, start: usize, count: usize) -> Update
    {
        let fail = |error: &dyn std::fmt::Display| Update::ChildrenFailed {
            path: path.clone(),
            start,
            message: format!("cannot expand {path}: {error}"),
        };
        let Some(thread) = self.thread else {
            return fail(&"no thread is selected");
        };
        let parsed = match Path::parse(&path) {
            Ok(parsed) => parsed,
            Err(error) => return fail(&error),
        };
        let controller = &self.debugger.controller;
        let node = match controller.evaluate_node_stamped(thread, self.frame, parsed) {
            Ok(read) => read,
            Err(error) => return fail(&error),
        };
        let children = match node.value {
            NodeEvaluation::Value(node) => node.children,
            NodeEvaluation::NotFound => return fail(&"no such variable"),
            NodeEvaluation::Invalid(error) => return fail(&error),
        };
        let Some(children) = children else {
            // A leaf has no children: an empty page of the stop it was read in.
            return Update::Children {
                stop_generation: node.stop_generation,
                path,
                start,
                nodes: Vec::new(),
            };
        };
        match controller.expand_value_stamped(children.handle, start as u64, count) {
            Ok(page) => Update::Children {
                stop_generation: page.stop_generation,
                path,
                start,
                nodes: page.value,
            },
            Err(error) => fail(&error),
        }
    }

    /// Delete the breakpoints at `file:line`, or add one there when there is none, and
    /// answer with every breakpoint. A refused edit (a step runs) answers with a message.
    fn toggle_breakpoint(&self, file: &FilePath, line: u32) -> Update
    {
        let controller = &self.debugger.controller;
        let breakpoints = match controller.breakpoints() {
            Ok(breakpoints) => breakpoints,
            Err(error) => return Update::Message(format!("cannot read breakpoints: {error}")),
        };
        let here: Vec<LogicalBreakpointId> = breakpoints
            .iter()
            .filter(|breakpoint| at_line(breakpoint, file, line))
            .map(|breakpoint| breakpoint.id)
            .collect();
        let add = if here.is_empty() {
            vec![BreakpointLocation::Line {
                file: file.display().to_string(),
                line,
            }]
        } else {
            Vec::new()
        };
        let edits = match controller.edit_breakpoints(here, add) {
            Ok(edits) => edits,
            Err(error) => return Update::Message(edit_refused(error, "cannot change breakpoints")),
        };
        let failure = edits
            .deleted
            .iter()
            .flatten()
            .chain(edits.added.iter().filter_map(|added| added.as_ref().err()))
            .next();
        match (failure, controller.breakpoints()) {
            (Some(error), _) => Update::Message(format!("cannot change the breakpoint at line {line}: {error}")),
            (None, Ok(breakpoints)) => Update::Breakpoints(breakpoints),
            (None, Err(error)) => Update::Message(format!("cannot read breakpoints: {error}")),
        }
    }

    /// The answer to a one-breakpoint edit: every breakpoint, or why the edit failed.
    fn edited(&self, edit: Result<(), DebuggerError>) -> Update
    {
        if let Err(error) = edit {
            return Update::Message(edit_refused(error, "cannot change the breakpoint"));
        }
        match self.debugger.controller.breakpoints() {
            Ok(breakpoints) => Update::Breakpoints(breakpoints),
            Err(error) => Update::Message(format!("cannot read breakpoints: {error}")),
        }
    }

    /// Stop serving, release the process and report what that did.
    fn release(mut self) -> ferros_core::Result<Quit>
    {
        self.debugger.controller.set_event_wake(None);
        let released = self.debugger.finish();
        // The output a kill drained still reaches the Output pane; the exit is the release.
        for next in coalesce(self.debugger.controller.drain_events()) {
            match next {
                Next::Send(update @ (Update::Output(_) | Update::OutputDropped { .. } | Update::Log(_))) => {
                    self.send(update);
                }
                Next::Send(_) | Next::Stop(_) => {}
            }
        }
        match &released {
            Ok(quit) => self.send(Update::Released(*quit)),
            Err(error) => self.send(Update::Failed(format!("releasing the process: {error}"))),
        }
        released
    }
}

/// `error`, saying what to do when it is the controller refusing a breakpoint edit or
/// another resume while a step runs.
fn edit_hint(error: DebuggerError) -> String
{
    match error {
        DebuggerError::EditDuringStep => "a step is running; wait for its stop or interrupt it first".to_owned(),
        error => error.to_string(),
    }
}

/// What the message line says when an edit fails: [`STEP_EDIT_REFUSED`] when a step
/// runs (the controller's [`StepEditPolicy::Reject`](ferros_controller::StepEditPolicy::Reject)),
/// otherwise `what` and the error.
fn edit_refused(error: DebuggerError, what: &str) -> String
{
    match error {
        DebuggerError::EditDuringStep => STEP_EDIT_REFUSED.to_owned(),
        error => format!("{what}: {error}"),
    }
}

/// Whether `breakpoint` was asked for at `file:line` or has a site there.
fn at_line(breakpoint: &LogicalBreakpoint, file: &FilePath, line: u32) -> bool
{
    let asked = matches!(
        &breakpoint.location,
        BreakpointLocation::Line { file: asked, line: at } if *at == line && FilePath::new(asked) == file
    );
    asked
        || breakpoint.sites.iter().any(|site| {
            site.position.line == Some(line) && site.position.file.as_deref().is_some_and(|at| FilePath::new(at) == file)
        })
}

/// What one drained event, or run of events, becomes.
#[derive(Debug)]
enum Next
{
    /// This update, as is.
    Send(Update),
    /// A stop: send its snapshot.
    Stop(StopEvent),
}

/// Turn drained controller events into what the driver sends, in order: consecutive
/// `Output` events become one [`Update::Output`], a stop becomes [`Next::Stop`].
fn coalesce(events: Vec<ControllerEvent>) -> Vec<Next>
{
    let mut next = Vec::new();
    let mut output: Vec<Output> = Vec::new();
    for event in events {
        let update = match event {
            ControllerEvent::Output(chunk) => {
                output.push(chunk);
                continue;
            }
            ControllerEvent::Continued { thread } => Next::Send(Update::Running { thread }),
            ControllerEvent::Stopped(stop) => Next::Stop(stop),
            ControllerEvent::Exited(stop) => Next::Send(Update::Exited(stop)),
            ControllerEvent::WaitFailed(error) => {
                Next::Send(Update::Failed(format!("waiting for the program failed: {error}")))
            }
            ControllerEvent::Log(message) => Next::Send(Update::Log(message)),
            ControllerEvent::BreakpointChanged(breakpoint) => Next::Send(Update::BreakpointChanged(breakpoint)),
            ControllerEvent::OutputDropped { bytes } => Next::Send(Update::OutputDropped { bytes }),
            // A later event kind: nothing to show yet.
            _ => continue,
        };
        if !output.is_empty() {
            next.push(Next::Send(Update::Output(std::mem::take(&mut output))));
        }
        next.push(update);
    }
    if !output.is_empty() {
        next.push(Next::Send(Update::Output(output)));
    }
    next
}

#[cfg(test)]
mod tests;
