//! [`Model`]: the engine data every pane reads, kept from the driver's
//! [`Update`]s.
//!
//! The model holds what the program looks like (state, last stop, selected thread and
//! frame, the frame's values, breakpoints, threads). Display state (focus, scroll
//! positions, what is expanded) lives in [`AppState`](super::AppState) and the panes.

use ferros_controller::{
    LoadedImage, LogicalBreakpoint, ProcessOwnership, StackFrame, Status, StopDetails, StopEvent, ThreadId, ValueNode,
    Watchpoint,
};

use super::super::msg::{AwaitFrame, ProgramSnapshot, StopSnapshot, ThreadStop, Update};
use super::super::ring::OutputRing;
use super::super::watch::{WatchValue, Watches};

/// Where the program is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RunState
{
    /// No stop has been reported yet.
    #[default]
    Starting,
    /// A resume succeeded; the stop has not arrived.
    Running,
    /// Stopped; the panes show this stop.
    Stopped,
    /// The program ended.
    Exited,
}

/// The async task Stack, Source and Variables show instead of the selected thread
/// ([`Cmd::SelectTask`](crate::tui::msg::Cmd::SelectTask)), for one stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedTask
{
    /// The task's id (`AsyncTask::id`).
    pub id: u64,
    /// Its await chain, innermost first.
    pub frames: Vec<AwaitFrame>,
    /// The selected frame's index in `frames`.
    pub frame: usize,
}

impl SelectedTask
{
    /// The selected await frame, if the chain has it.
    #[must_use]
    pub fn selected(&self) -> Option<&AwaitFrame>
    {
        self.frames.get(self.frame)
    }
}

/// The engine data the panes show.
#[derive(Debug, Default)]
pub struct Model
{
    /// Where the program is.
    pub run: RunState,
    /// The stop every per-stop field belongs to. Reads stamped with another generation are
    /// dropped.
    pub stop_generation: u64,
    /// The session's status at the last stop.
    pub status: Option<Status>,
    /// The last stop, or the exit; `None` before any, and for the stop a launch or attach
    /// starts in, which publishes no event.
    pub event: Option<StopEvent>,
    /// The hit breakpoint, pc and source position of the last stop.
    pub details: StopDetails,
    /// The selected thread's frames, innermost first.
    pub frames: Vec<StackFrame>,
    /// The selected thread.
    pub selected_thread: Option<ThreadId>,
    /// The selected frame's index in `frames`.
    pub selected_frame: usize,
    /// At a `catch panic` stop, the frame the engine selected: the user's frame that
    /// panicked. Every frame above it is the panic machinery.
    pub panic_frame: Option<usize>,
    /// The selected frame's arguments and locals, top level.
    pub nodes: Vec<ValueNode>,
    /// Every breakpoint, in id order.
    pub breakpoints: Vec<LogicalBreakpoint>,
    /// Every hardware watchpoint, in id order. They end with the process.
    pub watchpoints: Vec<Watchpoint>,
    /// Whether a panic stops the program (`catch panic`).
    pub break_on_panic: bool,
    /// Every thread.
    pub threads: Vec<ThreadId>,
    /// Each thread's name, by index into [`threads`](Self::threads); may be shorter.
    pub thread_names: Vec<Option<String>>,
    /// Why each thread stopped at the last stop, by index into [`threads`](Self::threads);
    /// may be shorter.
    pub thread_stops: Vec<Option<ThreadStop>>,
    /// The loaded images at the last stop.
    pub images: Vec<LoadedImage>,
    /// Captured program output, logpoint lines and dropped markers.
    pub output: OutputRing,
    /// `:output colors off` (or `output_colors = false` in the config file): the Output pane
    /// shows program output without its ANSI colors and styles.
    pub plain_output: bool,
    /// The program's stdin is a terminal ferros holds (`--stdin tty`): the Output pane's
    /// input mode writes to it ([`Cmd::WriteInput`](crate::tui::msg::Cmd::WriteInput)).
    pub program_input: bool,
    /// The watch list, kept across stops and relaunches, with the last values read.
    pub watches: Watches,
    /// The async task inspected in place of the selected thread, at this stop: Stack lists
    /// its await frames, Source shows the selected frame's `.await`, and
    /// [`nodes`](Self::nodes) are that frame's upvars and locals. A stop, selecting a thread
    /// and selecting a thread's frame end it.
    pub task: Option<SelectedTask>,
}

impl Model
{
    /// A resume succeeded: the program runs.
    pub fn running(&mut self)
    {
        self.run = RunState::Running;
    }

    /// The program ended with `event`. The last stop's data stays for the panes to dim.
    pub fn exited(&mut self, event: StopEvent)
    {
        self.run = RunState::Exited;
        self.event = Some(event);
        // A watchpoint watches the process's memory: it ends with it.
        self.watchpoints.clear();
    }

    /// Take what outlives a program the startup lines ran to its end: who it was, its
    /// breakpoints, `catch panic` and its images. No stop is taken; the run state is left
    /// for the [`exited`](Self::exited) that follows.
    pub fn program(&mut self, program: ProgramSnapshot)
    {
        let ProgramSnapshot {
            status,
            breakpoints,
            break_on_panic,
            images,
        } = program;
        self.status = Some(status);
        self.breakpoints = breakpoints;
        self.break_on_panic = break_on_panic;
        self.images = images;
    }

    /// The selected thread's frames, read for `stop_generation`. Returns `false` (and changes
    /// nothing) for a read of an earlier stop. The selected frame stays.
    pub fn frames_read(&mut self, stop_generation: u64, frames: Vec<StackFrame>) -> bool
    {
        if stop_generation != self.stop_generation {
            return false;
        }
        self.frames = frames;
        true
    }

    /// The selected frame's values, read for `stop_generation`. Returns `false` (and changes
    /// nothing) for a read of an earlier stop.
    pub fn frame_read(&mut self, stop_generation: u64, index: usize, nodes: Vec<ValueNode>) -> bool
    {
        if stop_generation != self.stop_generation {
            return false;
        }
        self.selected_frame = index;
        self.nodes = nodes;
        self.task = None;
        true
    }

    /// A frame's values: a thread's ([`Update::Frame`]), an async task's first
    /// ([`Update::TaskSelected`]) or another of its frames ([`Update::AsyncFrame`]). Returns
    /// whether the model changed.
    pub fn frame_update(&mut self, update: Update) -> bool
    {
        match update {
            Update::Frame {
                stop_generation,
                index,
                nodes,
            } => self.frame_read(stop_generation, index, nodes),
            Update::TaskSelected {
                stop_generation,
                task,
                frames,
                nodes,
            } => self.task_selected(stop_generation, task, frames, nodes),
            Update::AsyncFrame {
                stop_generation,
                index,
                nodes,
            } => self.async_frame_read(stop_generation, index, nodes),
            _ => false,
        }
    }

    /// Async task `id` selected at `stop_generation`, with its await chain and frame 0's
    /// values. Returns `false` (and changes nothing) for a read of another stop.
    pub fn task_selected(&mut self, stop_generation: u64, id: u64, frames: Vec<AwaitFrame>, nodes: Vec<ValueNode>) -> bool
    {
        if stop_generation != self.stop_generation || self.run != RunState::Stopped {
            return false;
        }
        self.task = Some(SelectedTask { id, frames, frame: 0 });
        self.nodes = nodes;
        true
    }

    /// Frame `index` of the selected async task, read at `stop_generation`. Returns `false`
    /// (and changes nothing) for a read of another stop or with no task selected.
    pub fn async_frame_read(&mut self, stop_generation: u64, index: usize, nodes: Vec<ValueNode>) -> bool
    {
        if stop_generation != self.stop_generation {
            return false;
        }
        let Some(task) = self.task.as_mut() else {
            return false;
        };
        task.frame = index;
        self.nodes = nodes;
        true
    }

    /// Take the stop: the selection moves to the stopped thread and the frame the engine
    /// selected.
    pub fn stopped(&mut self, snapshot: StopSnapshot)
    {
        let StopSnapshot {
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
            selected_thread,
            images,
            watches,
        } = snapshot;
        self.run = RunState::Stopped;
        self.stop_generation = stop_generation;
        self.selected_thread = selected_thread.or_else(|| event.as_ref().and_then(StopEvent::thread));
        self.selected_frame = selected_frame;
        self.panic_frame = matches!(event, Some(StopEvent::Panic { .. })).then_some(selected_frame);
        self.status = Some(status);
        self.event = event;
        self.details = details;
        self.frames = frames;
        self.nodes = nodes;
        self.breakpoints = breakpoints;
        self.watchpoints = watchpoints;
        self.break_on_panic = break_on_panic;
        self.threads = threads;
        self.thread_names = thread_names;
        self.thread_stops = thread_stops;
        self.images = images;
        self.watches.read(watches);
        self.task = None;
    }

    /// The watches evaluated for `stop_generation`. Returns `false` (and changes nothing)
    /// for a read of another stop.
    pub fn watches_read(&mut self, stop_generation: u64, values: Vec<WatchValue>) -> bool
    {
        stop_generation == self.stop_generation && self.watches.read(values)
    }

    /// Replace the breakpoint with `breakpoint`'s id, or add it in id order. Returns the
    /// message for a pending breakpoint that resolved (`breakpoint 5 resolved in
    /// libplugin.dylib`).
    pub fn breakpoint_changed(&mut self, breakpoint: LogicalBreakpoint) -> Option<String>
    {
        let resolved = |known: &LogicalBreakpoint| known.pending.is_some() && breakpoint.pending.is_none();
        match self.breakpoints.binary_search_by_key(&breakpoint.id, |known| known.id) {
            Ok(index) => {
                let message = resolved(&self.breakpoints[index]).then(|| resolved_message(&breakpoint));
                self.breakpoints[index] = breakpoint;
                message
            }
            Err(index) => {
                let message = breakpoint.pending.is_none().then(|| resolved_message(&breakpoint));
                self.breakpoints.insert(index, breakpoint);
                message
            }
        }
    }

    /// Whether the process was attached rather than launched.
    #[must_use]
    pub fn attached(&self) -> bool
    {
        self.status
            .as_ref()
            .is_some_and(|status| status.ownership == Some(ProcessOwnership::Attached))
    }

    /// The thread's 1-based position in [`threads`](Self::threads) (the REPL's thread
    /// number), or its id when it is not listed. Ids change from run to run; positions do not.
    #[must_use]
    pub fn thread_number(&self, thread: ThreadId) -> String
    {
        self.threads
            .iter()
            .position(|known| *known == thread)
            .map_or_else(|| thread.to_string(), |index| (index + 1).to_string())
    }

    /// The name of the thread at `index` in [`threads`](Self::threads), if it has one.
    #[must_use]
    pub fn thread_name(&self, index: usize) -> Option<&str>
    {
        self.thread_names.get(index).and_then(Option::as_deref)
    }

    /// Why the thread at `index` in [`threads`](Self::threads) stopped at the last stop, if
    /// it stopped on its own.
    #[must_use]
    pub fn thread_stop(&self, index: usize) -> Option<&ThreadStop>
    {
        self.thread_stops.get(index).and_then(Option::as_ref)
    }

    /// Whether the last stop is a `catch panic` stop the program has not left.
    #[must_use]
    pub const fn panicked(&self) -> bool
    {
        matches!(self.run, RunState::Stopped) && self.panic_frame.is_some()
    }

    /// The selected frame, if the stack has it.
    #[must_use]
    pub fn frame(&self) -> Option<&StackFrame>
    {
        self.frames.get(self.selected_frame)
    }
}

/// `breakpoint 5 resolved in libplugin.dylib`, naming the image of its first site, or
/// `breakpoint 5 resolved` when the site names no image.
fn resolved_message(breakpoint: &LogicalBreakpoint) -> String
{
    let image = breakpoint
        .sites
        .first()
        .and_then(|site| site.image.as_deref())
        .and_then(|image| image.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    match image {
        Some(image) => format!("breakpoint {} resolved in {image}", breakpoint.id),
        None => format!("breakpoint {} resolved", breakpoint.id),
    }
}
