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
//!   [`STACK_LIMIT`] frames, the selected frame's top-level nodes, breakpoints, watchpoints, catch
//!   panic, threads with their names and stop reasons, and the watch expressions evaluated
//!   in the selected frame).
//!   [`Cmd::MoreFrames`] reads another [`STACK_LIMIT`] frames and answers with
//!   [`Update::Stack`]. [`Cmd::ThreadFrames`] reads the top [`THREAD_FRAME_LIMIT`] frames of
//!   the threads the Threads pane shows and answers with [`Update::ThreadFrames`].
//!
//! The driver keeps the watch list [`Cmd::SetWatches`] last sent (`super::watch`). A watch
//! that cannot be evaluated is a value with its error, never a failed snapshot. Selecting
//! another frame sends [`Update::Watches`] after [`Update::Frame`] when there are watches, and
//! a new list sent at a stop is answered with its values.
//!
//! Every per-stop read ([`Update::Stopped`], [`Update::Stack`], [`Update::ThreadFrames`],
//! [`Update::Frame`], [`Update::Watches`], [`Update::Children`], [`Update::StaticChildren`])
//! carries
//! the `stop_generation` it was read in, so the UI drops one that belongs to an earlier stop.
//!
//! Startup commands (`ferros launch --tui -c <line>`) run on the driver thread, as the
//! REPL runs them, before the first snapshot ([`Driver::spawn_with`]). Their text output
//! is not shown; the program output, logpoint messages and breakpoint changes they wait
//! through reach the panes in order, before the first snapshot. The first line that fails
//! becomes an [`Update::Message`] and the rest are skipped. The first snapshot then
//! carries the stop they left the program in. When they ran the program to its end there
//! is no stop to read: [`Update::Program`] (the program and pid as read before the lines
//! ran, the breakpoints, `catch panic`, the images) comes before [`Update::Exited`]. They run in
//! `startup.rs`.
//!
//! The Memory pane's reads ([`Cmd::ReadMemory`], [`Cmd::MemoryOf`]) are in `memory.rs`; the
//! picker's list ([`Cmd::Listing`]) is in `listing.rs`; watchpoint edits
//! ([`Cmd::SetWatchpoint`], [`Cmd::DeleteWatchpoint`]) are in `watchpoints.rs`; the Source
//! pane's disassembly ([`Cmd::Disassemble`]) is in `disasm.rs`.
//!
//! The Threads pane's Async Tasks view ([`Cmd::AsyncTasks`]) and inspecting a task
//! ([`Cmd::SelectTask`], [`Cmd::SelectAsyncFrame`], and [`Cmd::Expand`] of its frame's values)
//! are in `tasks.rs`. A snapshot, [`Cmd::SelectThread`] and [`Cmd::SelectFrame`] end the
//! inspection.
//!
//! `:` lines ([`Cmd::RunCommand`]) run through the REPL's command registry here
//! (`commands.rs`); their text becomes [`Update::Console`].
//!
//! Notices (warnings about the process, a stop or a frame's variables) become
//! [`Update::Console`] too, just before the update they go with (`notices.rs`).
//!
//! The controller is built with [`StepEditPolicy::Reject`](ferros_controller::StepEditPolicy::Reject)
//! ([`Debugger::start_with`]): a breakpoint edit while a step runs fails at once and becomes an
//! [`Update::Message`] ([`STEP_EDIT_REFUSED`]), so the driver never waits for a step that
//! may not stop.

mod commands;
mod disasm;
mod events;
mod listing;
mod memory;
mod notices;
mod startup;
mod tasks;
mod watchpoints;

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use ferros_controller::{
    Address, DebuggerError, Interrupter, NodeEvaluation, Path, SessionState, StopDetails, StopEvent, ThreadId, ValueChildren,
};
use ferros_protocol::payloads::Quit;
use ferros_utils::debug;

use self::events::{Next, coalesce};
use super::msg::{AwaitFrame, Cmd, Msg, StopSnapshot, ThreadStop, Update};
use super::panes::{registers, statics};
use super::watch::WatchValue;
use super::{gutter, tree};
use crate::notices::{Shown, why_not_found};
use crate::repl::Debugger;

/// The message for a breakpoint edit refused while a step runs (`docs/design/tui.md`, R5).
pub const STEP_EDIT_REFUSED: &str = "a step is running: Ctrl-C to stop it, then edit";

/// The message for `W` or `m` on a value while an async task is inspected: both name a value
/// in a thread's frame.
pub const TASK_VALUE_REFUSED: &str = "select a thread's frame first: W and m read a thread's frame, not an async task's";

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
    /// Requests sent and not yet served; the startup lines and first snapshot count as one.
    in_flight: Arc<AtomicUsize>,
    /// Wakes for controller events queued and not yet forwarded.
    event_wakes: Arc<AtomicUsize>,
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
        let in_flight = Arc::new(AtomicUsize::new(1));
        let event_wakes = Arc::new(AtomicUsize::new(0));
        {
            let event_wakes = Arc::clone(&event_wakes);
            let inbox = inbox.clone();
            let pending = Arc::clone(&pending);
            debugger.controller.set_event_wake(Some(Arc::new(move || {
                // One wake per burst: the driver drains every queued event when it wakes.
                if !pending.swap(true, Ordering::AcqRel) {
                    event_wakes.fetch_add(1, Ordering::AcqRel);
                    let _ = inbox.send(Wake::Events);
                }
            })));
        }
        let state = Serve {
            debugger,
            ui,
            pending,
            in_flight: Arc::clone(&in_flight),
            event_wakes: Arc::clone(&event_wakes),
            thread: None,
            frame: 0,
            static_handles: HashMap::new(),
            statics_generation: 0,
            stack_limit: STACK_LIMIT,
            console_stop: false,
            released: None,
            watches: Vec::new(),
            task: None,
            shown: Shown::default(),
        };
        let handle = thread::Builder::new()
            .name("ferros-tui-driver".to_owned())
            .spawn(move || state.run(&startup, &wakes))?;
        Ok(Self {
            inbox,
            interrupter,
            in_flight,
            event_wakes,
            handle: Some(handle),
        })
    }

    /// Queue `cmd` for the driver. Never blocks. Returns `false` when the driver has ended.
    pub fn send(&self, cmd: Cmd) -> bool
    {
        self.in_flight.fetch_add(1, Ordering::AcqRel);
        let sent = self.inbox.send(Wake::Cmd(cmd)).is_ok();
        if !sent {
            self.in_flight.fetch_sub(1, Ordering::AcqRel);
        }
        sent
    }

    /// Whether the driver is serving a request or has one queued: the startup lines and the
    /// first snapshot until it is sent, then every [`send`](Self::send) until its answers
    /// are. The status bar shows a spinner once this has held for a while.
    pub fn busy(&self) -> bool
    {
        self.in_flight.load(Ordering::Acquire) > 0
    }

    /// Not [`busy`](Self::busy), and every published event is forwarded (a stop's snapshot too):
    /// all the driver has to say until something new happens is in the UI's channel.
    pub fn settled(&self) -> bool
    {
        !self.busy() && self.event_wakes.load(Ordering::Acquire) == 0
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
    /// The [`Driver`]'s count of requests not yet served.
    in_flight: Arc<AtomicUsize>,
    /// The [`Driver`]'s count of event wakes whose events are not all forwarded.
    event_wakes: Arc<AtomicUsize>,
    /// The selected thread, as the last snapshot or [`Cmd::SelectThread`] left it.
    thread: Option<ThreadId>,
    /// The selected frame's index, as the last snapshot or [`Cmd::SelectFrame`] left it.
    frame: usize,
    /// How many frames the next stack read asks for. A stop resets it to [`STACK_LIMIT`];
    /// [`Cmd::MoreFrames`] adds another [`STACK_LIMIT`].
    stack_limit: usize,
    /// A `:` line resumed or interrupted the program: its stop also goes to the Console.
    console_stop: bool,
    /// A `:detach` released the process; [`release`](Self::release) reports it.
    released: Option<Quit>,
    /// The handles of the Statics section's values read in stop
    /// [`statics_generation`](Self::statics_generation), by path ([`Cmd::ExpandStatic`]).
    /// They never leave the driver.
    static_handles: HashMap<String, ValueChildren>,
    /// The stop [`static_handles`](Self::static_handles) were read in.
    statics_generation: u64,
    /// The watch expressions, as [`Cmd::SetWatches`] last sent them.
    watches: Vec<String>,
    /// The async task inspected in place of the selected thread ([`Cmd::SelectTask`]).
    task: Option<tasks::Inspected>,
    /// The notices the Console already shows.
    shown: Shown,
}

impl Serve
{
    /// Serve commands and forward events until [`Cmd::Quit`] (or every sender is gone),
    /// then release the process.
    fn run(mut self, startup: &[String], wakes: &Receiver<Wake>) -> ferros_core::Result<Quit>
    {
        self.note_process();
        // The exit clears the pid and ownership: read them before the lines run.
        let before = (!startup.is_empty()).then(|| {
            let controller = &self.debugger.controller;
            (controller.status().ok(), controller.images().unwrap_or_default())
        });
        match self.startup(startup) {
            // A startup line ended the process: there is no stop to read, only what
            // outlives it.
            Some(event) if event.is_terminal() => {
                if let Some((Some(status), images)) = before {
                    self.send_program(status, images);
                }
                self.send(Update::Exited(event));
            }
            event => self.stopped(event),
        }
        self.in_flight.fetch_sub(1, Ordering::AcqRel);
        // An event wake was taken; it counts until its events are forwarded.
        let mut woken = false;
        loop {
            self.pending.store(false, Ordering::Release);
            self.pump();
            if woken {
                woken = false;
                self.event_wakes.fetch_sub(1, Ordering::AcqRel);
            }
            match wakes.recv() {
                Ok(Wake::Events) => woken = true,
                Ok(Wake::Cmd(Cmd::Quit)) | Err(_) => return self.release(),
                Ok(Wake::Cmd(cmd)) => {
                    let answers = self.serve(cmd);
                    self.pump();
                    for answer in answers {
                        self.send(answer);
                    }
                    self.in_flight.fetch_sub(1, Ordering::AcqRel);
                }
            }
        }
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
                Next::Send(Update::Exited(event)) => {
                    let console = self.console_stop_text(&event);
                    self.send(Update::Exited(event));
                    if let Some(console) = console {
                        self.send(console);
                    }
                }
                Next::Send(update) => self.send(update),
                Next::Stop(event) => {
                    let console = self.console_stop_text(&event);
                    self.stopped(Some(event));
                    if let Some(console) = console {
                        self.send(console);
                    }
                }
                Next::WaitStopped(message) => {
                    self.stopped(None);
                    self.send(Update::Failed(message));
                }
            }
        }
    }

    /// Read and send the snapshot of the stop the process is in.
    fn stopped(&mut self, event: Option<StopEvent>)
    {
        let started = Instant::now();
        let update = self.snapshot_update(event);
        // The manual check of the stop budget (`docs/design/tui.md`, section 5); the UI
        // thread logs the rest, up to the draw.
        debug!("tui: stop snapshot read in {} us", started.elapsed().as_micros());
        self.send(update);
    }

    /// The snapshot of the stop the process is in, as an update.
    fn snapshot_update(&mut self, event: Option<StopEvent>) -> Update
    {
        match self.snapshot(event) {
            Ok(snapshot) => Update::Stopped(Box::new(snapshot)),
            Err(error @ DebuggerError::ControllerStopped) => Update::Lost(error.to_string()),
            Err(error) => Update::Failed(format!("reading the stop: {error}")),
        }
    }

    /// Everything the panes show at a stop. `event` is `None` for the stop a launch or
    /// attach starts in. A read that has nothing to show (no stack without unwind info, no
    /// locals without debug info) leaves its part empty; only a controller that stopped
    /// answering fails the snapshot.
    fn snapshot(&mut self, event: Option<StopEvent>) -> Result<StopSnapshot, DebuggerError>
    {
        // A new stop starts paging from the first page again, with the thread inspected.
        self.stack_limit = STACK_LIMIT;
        self.task = None;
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
        let watchpoints = controller.watchpoints().unwrap_or_default();
        let break_on_panic = controller.break_on_panic()?;
        let (infos, _) = controller.thread_infos().unwrap_or_default();
        let threads = infos.iter().map(|info| info.thread).collect();
        let thread_names = infos.iter().map(|info| info.name.clone()).collect();
        let thread_stops = infos
            .into_iter()
            .map(|info| {
                info.stop_reason.map(|reason| ThreadStop {
                    event: reason.event,
                    breakpoint: reason.breakpoint,
                })
            })
            .collect();
        let images = controller.images().unwrap_or_default();
        self.thread = thread;
        self.frame = selected_frame;
        self.note_stop(&details, &status);
        let watches = self.watch_values(stop_generation);
        Ok(StopSnapshot {
            stop_generation,
            status,
            event,
            details,
            frames,
            selected_frame,
            nodes,
            breakpoints,
            watchpoints,
            break_on_panic,
            threads,
            thread_names,
            thread_stops,
            selected_thread: thread,
            images,
            watches,
        })
    }

    /// Evaluate every watch in the selected thread and frame for stop `stop_generation`. A
    /// watch that does not parse, names nothing, cannot be read, or was read in another stop
    /// gets its error; the others are read as usual.
    fn watch_values(&self, stop_generation: u64) -> Vec<WatchValue>
    {
        let controller = &self.debugger.controller;
        self.watches
            .iter()
            .map(|expr| {
                let value = match (self.thread, Path::parse(expr)) {
                    (None, _) => Err("no thread is selected".to_owned()),
                    (_, Err(error)) => Err(error.to_string()),
                    (Some(thread), Ok(path)) => match controller.evaluate_node_stamped(thread, self.frame, path) {
                        Ok(read) if read.stop_generation != stop_generation => {
                            Err("read in another stop: the program moved on".to_owned())
                        }
                        Ok(read) => match read.value {
                            NodeEvaluation::Value(node) => Ok(node),
                            NodeEvaluation::NotFound => {
                                let notices = controller.lookup_notices(thread, self.frame).unwrap_or_default();
                                Err(format!("no variable '{expr}' in this frame{}", why_not_found(&notices)))
                            }
                            NodeEvaluation::Invalid(error) => Err(error.to_string()),
                        },
                        Err(error) => Err(error.to_string()),
                    },
                };
                WatchValue {
                    expr: expr.clone(),
                    value,
                }
            })
            .collect()
    }

    /// The watches' values in the selected frame as an update, when there are watches and
    /// the program is stopped.
    fn watches_update(&self) -> Option<Update>
    {
        if self.watches.is_empty() {
            return None;
        }
        let status = self.debugger.controller.status().ok()?;
        if status.state != SessionState::Stopped || status.running {
            return None;
        }
        let values = self.watch_values(status.stop_generation);
        Some(Update::Watches {
            stop_generation: status.stop_generation,
            values,
        })
    }

    /// Serve one command other than [`Cmd::Quit`] and return its answers, in order.
    ///
    /// The caller pumps events before sending the answers: a stamped read served in a new
    /// stop is answered after that stop's snapshot, never before it.
    fn serve(&mut self, cmd: Cmd) -> Vec<Update>
    {
        let controller = &self.debugger.controller;
        match cmd {
            Cmd::ToggleBreakpoint { file, line } => gutter::toggle(controller, &file, line),
            Cmd::ToggleAddressBreakpoint { address } => gutter::toggle_address(controller, address),
            Cmd::CodeLines { file, start, end } => vec![gutter::code_lines(controller, &file, start, end)],
            Cmd::RunCommand(line) => self.run_command(&line),
            Cmd::Relaunch => self.relaunch(),
            Cmd::SelectFrame(index) => self.select_frame(index),
            Cmd::SetWatchpoint(_) | Cmd::MemoryOf(_) if self.task.is_some() => {
                vec![Update::Message(TASK_VALUE_REFUSED.to_owned())]
            }
            Cmd::SetWatchpoint(path) => watchpoints::set(controller, &path),
            Cmd::DeleteWatchpoint(id) => watchpoints::delete(controller, id),
            Cmd::SetWatches(watches) => {
                self.watches = watches;
                self.watches_update().into_iter().collect()
            }
            cmd => self.serve_one(cmd).into_iter().collect(),
        }
    }

    /// [`serve`](Self::serve) for a command with at most one answer.
    fn serve_one(&mut self, cmd: Cmd) -> Option<Update>
    {
        match cmd {
            Cmd::Resume(mode) => {
                // A key's resume: its stop is not a `:` line's.
                self.console_stop = false;
                // The `Continued` event becomes `Update::Running` on the next pump.
                let resumed = self.debugger.controller.resume(mode);
                resumed
                    .err()
                    .map(|error| Update::Refused(format!("cannot resume: {}", edit_hint(error))))
            }
            Cmd::Interrupt => {
                let interrupted = self.debugger.controller.interrupt();
                interrupted
                    .err()
                    .map(|error| Update::Message(format!("cannot interrupt: {error}")))
            }
            Cmd::WriteInput(bytes) => match self.debugger.controller.write_input(&bytes) {
                Ok(written) if written < bytes.len() => Some(Update::Message(format!(
                    "the program's input is full: {} of {} bytes dropped",
                    bytes.len() - written,
                    bytes.len()
                ))),
                Ok(_) => None,
                Err(error) => Some(Update::Message(format!("cannot write input: {error}"))),
            },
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
            Cmd::ExpandStatic { path, start, count } => Some(self.expand_static(path, start, count)),
            Cmd::Registers { thread, frame } => Some(self.registers(thread, frame)),
            Cmd::DebugInfoImages => self.debug_info_images(),
            Cmd::Listing => Some(listing::read(&self.debugger.controller)),
            Cmd::AsyncTasks => Some(tasks::list(&self.debugger.controller)),
            Cmd::SelectTask(id) => Some(match tasks::select(&self.debugger.controller, id) {
                Ok((task, nodes)) => {
                    let update = Update::TaskSelected {
                        stop_generation: task.stop_generation,
                        task: id,
                        frames: task.frames.iter().map(AwaitFrame::from).collect(),
                        nodes,
                    };
                    self.task = Some(task);
                    update
                }
                Err(message) => Update::Message(message),
            }),
            Cmd::SelectAsyncFrame(index) => Some(match self.task.as_mut() {
                Some(task) => tasks::select_frame(&self.debugger.controller, task, index),
                None => Update::Message("no async task is inspected".to_owned()),
            }),
            Cmd::ReadMemory { address, len } => memory::read(&self.debugger.controller, address, len),
            Cmd::Disassemble { pc } => disasm::read(&self.debugger.controller, pc),
            Cmd::MemoryOf(path) => Some(memory::address_of(&self.debugger.controller, self.thread, self.frame, &path)),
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
            // `Quit` ends the loop; the gutter's commands and `:` lines are served by `serve`.
            Cmd::Quit
            | Cmd::Relaunch
            | Cmd::SelectFrame(_)
            | Cmd::SetWatches(_)
            | Cmd::SetWatchpoint(_)
            | Cmd::DeleteWatchpoint(_)
            | Cmd::ToggleBreakpoint { .. }
            | Cmd::ToggleAddressBreakpoint { .. }
            | Cmd::CodeLines { .. }
            | Cmd::RunCommand(_) => None,
        }
    }

    /// `r`: kill a launched program that is alive, then launch it again stopped at entry. The
    /// kill's exit is published as an event, so the UI sees it before the new stop. Every
    /// `file:line` and function breakpoint is resolved again, as the REPL's `run` does.
    fn relaunch(&mut self) -> Vec<Update>
    {
        let controller = &self.debugger.controller;
        let status = match controller.status() {
            Ok(status) => status,
            Err(error) => return vec![Update::Refused(format!("cannot relaunch: {error}"))],
        };
        if matches!(status.state, SessionState::Stopped | SessionState::Running)
            && let Err(error) = controller.kill()
        {
            return vec![Update::Refused(format!("cannot relaunch: {error}"))];
        }
        // A key's relaunch: its stop is not a `:` line's.
        self.console_stop = false;
        match controller.relaunch() {
            Ok(pid) => {
                let event = controller.status().ok().and_then(|status| status.last_stop);
                self.note_process();
                vec![
                    self.snapshot_update(event),
                    Update::Message(format!("relaunched process {pid} (stopped at entry)")),
                ]
            }
            Err(error) => vec![Update::Refused(format!("cannot relaunch: {error}"))],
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

    /// Select frame `index` of the selected thread and read its values; the watches follow
    /// the frame ([`Update::Watches`] after [`Update::Frame`], when there are watches).
    fn select_frame(&mut self, index: usize) -> Vec<Update>
    {
        let Some(thread) = self.thread else {
            return vec![Update::Message("no thread is selected".to_owned())];
        };
        let controller = &self.debugger.controller;
        let read = controller
            .select_frame(index)
            .and_then(|_| controller.frame_nodes_stamped(thread, index));
        match read {
            Ok(read) => {
                self.frame = index;
                self.task = None;
                let notices = controller.frame_notices(thread, index).unwrap_or_default();
                self.note(&notices);
                let frame = Update::Frame {
                    stop_generation: read.stop_generation,
                    index,
                    nodes: read.value,
                };
                std::iter::once(frame).chain(self.watches_update()).collect()
            }
            Err(error) => vec![Update::Message(format!("cannot select frame {index}: {error}"))],
        }
    }

    /// Read a page of the children of the value at `path` in the selected frame. Values are
    /// named by path, not by a handle the UI keeps (`docs/design/tui.md`, decision on #779),
    /// so an expansion can be asked again after a step.
    fn expand(&mut self, path: String, start: usize, count: usize) -> Update
    {
        if let Some(task) = self.task.as_mut()
            && let Some(page) = tasks::expand(&self.debugger.controller, task, &path, start, count)
        {
            return page;
        }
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

    /// Read a page of the Statics section: statics `start..start + count` for its header,
    /// or the children of the static value at `path`. A value is found by the handle its
    /// parent's page left in this stop, so its parent's page is read first; the Variables
    /// pane asks for pages top-down, as their rows appear.
    fn expand_static(&mut self, path: String, start: usize, count: usize) -> Update
    {
        let fail = |error: &dyn std::fmt::Display| Update::ChildrenFailed {
            path: path.clone(),
            start,
            message: format!("cannot expand {path}: {error}"),
        };
        let controller = &self.debugger.controller;
        let (stop_generation, total, kind, nodes) = if path == statics::HEADER {
            match controller.static_nodes_stamped(start, count) {
                Ok(read) => {
                    let (total, nodes) = read.value;
                    (read.stop_generation, Some(total), statics::KIND, nodes)
                }
                Err(error) => return fail(&error),
            }
        } else {
            let Some(children) = self.static_handles.get(&path).copied() else {
                return fail(&"its parent was not read in this stop");
            };
            match controller.expand_value_stamped(children.handle, start as u64, count) {
                Ok(page) => (page.stop_generation, None, children.kind, page.value),
                Err(error) => return fail(&error),
            }
        };
        if stop_generation != self.statics_generation {
            self.static_handles.clear();
            self.statics_generation = stop_generation;
        }
        for node in &nodes {
            if let Some(children) = node.children {
                self.static_handles
                    .insert(tree::child_path(&path, kind, &node.name), children);
            }
        }
        Update::StaticChildren {
            stop_generation,
            path,
            start,
            total,
            nodes,
        }
    }

    /// Read the registers of frame `frame` of `thread`: the thread's own for frame 0, the
    /// unwind's recovered registers for a caller (named for the thread's architecture). A
    /// failed read is answered with its error, stamped with the stop the status names.
    fn registers(&self, thread: ThreadId, frame: usize) -> Update
    {
        let controller = &self.debugger.controller;
        let read = controller.thread_registers_stamped(thread).and_then(|own| {
            if frame == 0 {
                return Ok((own.stop_generation, registers::thread_registers(thread, &own.value)));
            }
            let recovered = controller.frame_registers_stamped(thread, frame)?;
            let named = recovered
                .value
                .map(|recovered| registers::frame_registers(own.value.architecture(), &recovered));
            Ok((
                recovered.stop_generation,
                named
                    .ok_or_else(|| DebuggerError::InvalidArgument(format!("no frame {frame} on thread {}", thread.raw())))?,
            ))
        });
        let (stop_generation, registers) = match read {
            Ok((stop_generation, named)) => (stop_generation, Ok(named)),
            Err(error) => (
                controller.status().map_or(0, |status| status.stop_generation),
                Err(error.to_string()),
            ),
        };
        Update::Registers {
            stop_generation,
            thread,
            frame,
            registers,
        }
    }

    /// The load addresses of the images with source debug information, stamped with the
    /// stop they were found at; nothing once the program runs again.
    fn debug_info_images(&self) -> Option<Update>
    {
        let controller = &self.debugger.controller;
        let stop_generation = controller.status().ok()?.stop_generation;
        let images = match controller.images_with_debug_info() {
            Ok(images) => Ok(images.into_iter().map(Address::value).collect()),
            Err(DebuggerError::NotStopped) => return None,
            Err(error) => Err(error.to_string()),
        };
        Some(Update::DebugInfoImages { stop_generation, images })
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
        // A `:detach` already released the process.
        let released = match self.released.take() {
            Some(quit) => Ok(quit),
            None => self.debugger.finish(),
        };
        // The output a kill drained still reaches the Output pane; the exit is the release.
        for next in coalesce(self.debugger.controller.drain_events()) {
            match next {
                Next::Send(update @ (Update::Output(_) | Update::OutputDropped { .. } | Update::Log(_))) => {
                    self.send(update);
                }
                Next::Send(_) | Next::Stop(_) | Next::WaitStopped(_) => {}
            }
        }
        match &released {
            Ok(quit) => self.send(Update::Released(quit.clone())),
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
pub fn edit_refused(error: DebuggerError, what: &str) -> String
{
    match error {
        DebuggerError::EditDuringStep => STEP_EDIT_REFUSED.to_owned(),
        error => format!("{what}: {error}"),
    }
}

#[cfg(test)]
mod tests;
