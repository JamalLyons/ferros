//! The messages between the TUI's threads (design doc `docs/design/tui.md`, section 4).
//!
//! - [`Msg`] is everything the UI thread receives, on one `std::sync::mpsc` channel: terminal
//!   events from the input thread and [`Update`]s from the driver thread.
//! - [`Cmd`] is what the UI thread asks the driver thread to do. The UI thread never calls the
//!   controller itself.
//! - [`Update`] is what the driver reports back; per-stop reads carry the `stop_generation` they
//!   belong to, so the UI drops one that arrives after the next resume.
//! - [`StopSnapshot`] is the one update sent after each stop.
//!
//! Types only: no behavior lives here.

// The state model (#811) and the panes match the variants and read the fields the
// placeholder UI does not use yet.
#![expect(dead_code, reason = "message types the state and pane tasks build on")]

use std::path::PathBuf;

use crossterm::event::Event;
use ferros_controller::{
    AsyncFrame, AsyncTaskState, CoroutineState, DisassembledInstruction, FunctionSymbol, LoadedImage, LogicalBreakpoint,
    LogicalBreakpointId, LogpointMessage, Output, ResumeMode, SourceFile, SourceLocation, StackFrame, Status, StopDetails,
    StopEvent, ThreadId, ValueNode, Watchpoint, WatchpointId,
};
use ferros_protocol::payloads::Quit;

use super::panes::registers::Register;
use super::signals::Signal;
use super::watch::WatchValue;

/// One message for the UI thread.
#[derive(Debug)]
pub enum Msg
{
    /// A terminal event from the input thread (key presses and repeats, mouse, paste, resize,
    /// focus). Key releases are never sent.
    Input(Event),
    /// Reading the terminal failed; the input thread has ended.
    InputFailed(String),
    /// A process signal from the signal watcher (`SIGTERM`, `SIGHUP`, `SIGTSTP`, `SIGCONT`).
    Signal(Signal),
    /// A report from the driver thread.
    Engine(Update),
}

/// A request from the UI thread to the driver thread, served one at a time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd
{
    /// Resume the program: continue or one of the steps.
    Resume(ResumeMode),
    /// Write these bytes to the program's terminal (the Output pane's input mode, with
    /// `--stdin tty`). Answered only when the write fails or the terminal took fewer bytes,
    /// with an [`Update::Message`].
    WriteInput(Vec<u8>),
    /// Ask the running program to stop. The UI thread interrupts through the driver's
    /// [`Interrupter`](ferros_controller::Interrupter) instead when the driver may be busy.
    Interrupt,
    /// Select a frame of the selected thread by index (0 is innermost).
    SelectFrame(usize),
    /// Read the selected thread's stack past the frames a stop snapshot loaded.
    MoreFrames,
    /// Select a thread.
    SelectThread(ThreadId),
    /// Read the top frames of these threads (the Threads pane's rows on screen), at most
    /// [`THREAD_FRAME_LIMIT`](super::driver::THREAD_FRAME_LIMIT) each.
    ThreadFrames(Vec<ThreadId>),
    /// Read a page of the children of the value at `path` in the selected frame.
    Expand
    {
        /// The value's path, as the REPL's `print` takes it.
        path: String,
        /// The first child to read.
        start: usize,
        /// How many children to read at most.
        count: usize,
    },
    /// Read a page of the Statics section's tree: the main executable's statics when
    /// `path` is the section's header ([`HEADER`](super::panes::statics::HEADER)), otherwise
    /// the children of the value at `path` under it. Answered with
    /// [`Update::StaticChildren`] or [`Update::ChildrenFailed`].
    ExpandStatic
    {
        /// The header, or a value's path under it.
        path: String,
        /// The first child to read.
        start: usize,
        /// How many children to read at most.
        count: usize,
    },
    /// Read `len` bytes at `address` (the Memory pane's rows on screen). Answered with
    /// [`Update::Memory`]; nothing when the program is not stopped.
    ReadMemory
    {
        /// The first byte, a multiple of [`ROW`](super::panes::memory::ROW).
        address: u64,
        /// How many bytes, a multiple of [`ROW`](super::panes::memory::ROW).
        len: usize,
    },
    /// Find the address the value at `path` in the selected frame points at (`m` on a
    /// Variables row, `:memory <path>`): a pointer's, a reference's or a `Box`'s target, a
    /// slice's or a `Vec`'s elements, or a `String`'s or `&str`'s bytes. Answered with [`Update::MemoryAddress`], or an [`Update::Message`] for
    /// a value with no address to show.
    MemoryOf(String),
    /// Add a breakpoint at a source line, or remove the one there (`b`/`F9`). A line without
    /// code slides to the line the breakpoint would land on first. Answered with
    /// [`Update::Breakpoints`] and an [`Update::Message`] confirming the edit.
    ToggleBreakpoint
    {
        /// The source file.
        file: PathBuf,
        /// The 1-based line.
        line: u32,
    },
    /// Add a breakpoint at an instruction, or remove the ones there (`b`/`F9` in the
    /// Source pane's disassembly). Answered as [`Cmd::ToggleBreakpoint`] is.
    ToggleAddressBreakpoint
    {
        /// The instruction's address.
        address: u64,
    },
    /// Decode the instructions around `pc`: from the start of its function (when that is
    /// near) to past it (the Source pane's disassembly). Answered with
    /// [`Update::Disassembly`]; nothing when the program is not stopped.
    Disassemble
    {
        /// The selected frame's pc.
        pc: u64,
    },
    /// Which lines of a source window can take a breakpoint (the gutter's dots).
    CodeLines
    {
        /// The source file, as the debug info names it.
        file: String,
        /// The first 1-based line.
        start: u32,
        /// The last line, inclusive.
        end: u32,
    },
    /// Enable or disable a breakpoint (the Breakpoints pane's `Space`).
    SetBreakpointEnabled
    {
        /// The breakpoint.
        id: LogicalBreakpointId,
        /// Whether it traps.
        enabled: bool,
    },
    /// Delete a breakpoint (the Breakpoints pane's `x`).
    DeleteBreakpoint(LogicalBreakpointId),
    /// Watch the value at this path in the selected frame with a hardware watchpoint that
    /// stops on a write (`W` on a Variables row). Answered with [`Update::Watchpoints`] and
    /// an [`Update::Message`] naming it, or an [`Update::Message`] saying why not.
    SetWatchpoint(String),
    /// Delete a watchpoint (the Breakpoints pane's `x` on a watchpoint row). Answered with
    /// [`Update::Watchpoints`] and an [`Update::Message`].
    DeleteWatchpoint(WatchpointId),
    /// Turn stopping on a panic on or off (`P`).
    SetBreakOnPanic(bool),
    /// Run one REPL command line (the `:` line) and report its text output as
    /// [`Update::Console`]. A command that lets the program run answers at once; its stop
    /// arrives as an event, and its REPL text follows as another [`Update::Console`].
    RunCommand(String),
    /// Kill a launched program that is alive, launch it again stopped at entry with its
    /// breakpoints resolved again (`r`), and answer with the new stop's
    /// [`Update::Stopped`] and an [`Update::Message`]; a refusal is an [`Update::Message`].
    Relaunch,
    /// The watch list changed: keep these expressions, evaluate them at every stop, and,
    /// at a stop, answer with their values ([`Update::Watches`]).
    SetWatches(Vec<String>),
    /// Read the registers of frame `frame` of `thread` (the Registers pane): the thread's
    /// registers for frame 0, the unwind's recovered registers for a caller. Answered with
    /// [`Update::Registers`].
    Registers
    {
        /// The thread.
        thread: ThreadId,
        /// The frame's index (0 is innermost).
        frame: usize,
    },
    /// Find which loaded images have source debug information (the Images pane).
    /// Answered with [`Update::DebugInfoImages`].
    DebugInfoImages,
    /// Read every source file and function with line information (`o`'s picker,
    /// [`super::picker`]). Answered with [`Update::Listing`], or an [`Update::Message`] when
    /// the program is not stopped.
    Listing,
    /// Read the live tasks of the program's async runtime and each task's innermost await
    /// point (the Threads pane's Async Tasks view). Answered with [`Update::AsyncTasks`], or
    /// an [`Update::Message`] when the program is not stopped.
    AsyncTasks,
    /// Inspect the async task with this id (`AsyncTask::id`): Stack, Source and Variables
    /// show its await chain, from its innermost frame. Answered with
    /// [`Update::TaskSelected`], or an [`Update::Message`] saying why not. Selecting a thread
    /// or a frame of the thread, or the next stop, returns to the thread.
    SelectTask(u64),
    /// Select frame `index` of the selected async task's await chain (0 is innermost).
    /// Answered with [`Update::AsyncFrame`], or an [`Update::Message`].
    SelectAsyncFrame(usize),
    /// Release the process (kill a launch, detach an attach) and end the driver.
    Quit,
}

/// A report from the driver thread to the UI thread.
#[derive(Debug)]
pub enum Update
{
    /// A resume succeeded: the program runs. `thread` is the thread a step resumed; `None`
    /// when every thread resumed.
    Running
    {
        /// The stepped thread, if any.
        thread: Option<ThreadId>,
    },
    /// The program stopped; everything the panes show at a stop.
    Stopped(Box<StopSnapshot>),
    /// The program ended.
    Exited(StopEvent),
    /// What the panes can show of a program the startup lines ran to its end, sent just
    /// before its [`Update::Exited`] in place of the first stop (`--tui -c continue`). It
    /// records no stop.
    Program(Box<ProgramSnapshot>),
    /// Captured program output, coalesced from consecutive output events.
    Output(Vec<Output>),
    /// The controller dropped this many bytes of output at this position.
    OutputDropped
    {
        /// Bytes dropped.
        bytes: u64,
    },
    /// A logpoint printed its message; the program did not stop.
    Log(LogpointMessage),
    /// A breakpoint changed without a request (a pending one resolved).
    BreakpointChanged(Box<LogicalBreakpoint>),
    /// The answer to a breakpoint edit ([`Cmd::ToggleBreakpoint`],
    /// [`Cmd::SetBreakpointEnabled`], [`Cmd::DeleteBreakpoint`]): every breakpoint, in id order.
    Breakpoints(Vec<LogicalBreakpoint>),
    /// The answer to a watchpoint edit ([`Cmd::SetWatchpoint`], [`Cmd::DeleteWatchpoint`]):
    /// every watchpoint, in id order.
    Watchpoints(Vec<Watchpoint>),
    /// The answer to [`Cmd::CodeLines`]: the lines it could tell about, each with whether
    /// it has code. Fewer than asked when the program resumed meanwhile.
    CodeLines
    {
        /// The source file, as asked.
        file: String,
        /// The first line asked about.
        start: u32,
        /// The last line asked about.
        end: u32,
        /// `(line, has code)`, in line order.
        lines: Vec<(u32, bool)>,
    },
    /// The answer to [`Cmd::SetBreakOnPanic`]: whether a panic stops the program now.
    BreakOnPanic(bool),
    /// The answer to [`Cmd::MoreFrames`]: the selected thread's frames, innermost first.
    Stack
    {
        /// The stop the read belongs to.
        stop_generation: u64,
        /// The thread's frames, innermost first.
        frames: Vec<StackFrame>,
        /// The read filled its limit, so another page may exist.
        truncated: bool,
    },
    /// The answer to [`Cmd::ThreadFrames`]: each asked thread's top frames, innermost first.
    /// A thread whose stack could not be read has no frames.
    ThreadFrames
    {
        /// The stop the reads belong to.
        stop_generation: u64,
        /// Each thread and its top frames, in the order asked.
        frames: Vec<(ThreadId, Vec<StackFrame>)>,
    },
    /// The answer to [`Cmd::SelectFrame`]: the frame's top-level values.
    Frame
    {
        /// The stop the read belongs to.
        stop_generation: u64,
        /// The selected frame's index.
        index: usize,
        /// The frame's arguments and locals, top level.
        nodes: Vec<ValueNode>,
    },
    /// The watches evaluated in the selected frame: the answer to [`Cmd::SetWatches`] at a
    /// stop, and sent after [`Update::Frame`] when there are watches.
    Watches
    {
        /// The stop the reads belong to.
        stop_generation: u64,
        /// Each watch's value or error, in list order.
        values: Vec<WatchValue>,
    },
    /// The answer to a [`Cmd::Expand`] or [`Cmd::ExpandStatic`] that failed: the page can be
    /// asked for again.
    ChildrenFailed
    {
        /// The expanded value's path.
        path: String,
        /// The first child's index asked for.
        start: usize,
        /// What went wrong, for the message line.
        message: String,
    },
    /// The answer to [`Cmd::Expand`]: one page of children.
    Children
    {
        /// The stop the read belongs to.
        stop_generation: u64,
        /// The expanded value's path.
        path: String,
        /// The first child's index.
        start: usize,
        /// The children read.
        nodes: Vec<ValueNode>,
    },
    /// The answer to [`Cmd::ExpandStatic`]: one page of the Statics section's tree.
    StaticChildren
    {
        /// The stop the read belongs to.
        stop_generation: u64,
        /// The header, or the expanded value's path under it.
        path: String,
        /// The first child's index.
        start: usize,
        /// How many statics the main executable has, for a page of the header.
        total: Option<usize>,
        /// The children read.
        nodes: Vec<ValueNode>,
    },
    /// The answer to [`Cmd::Registers`]: the frame's registers, named, or why they could
    /// not be read.
    Registers
    {
        /// The stop the read belongs to.
        stop_generation: u64,
        /// The thread asked for.
        thread: ThreadId,
        /// The frame asked for.
        frame: usize,
        /// The registers, in display order, or the read's error.
        registers: Result<Vec<Register>, String>,
    },
    /// The answer to [`Cmd::DebugInfoImages`]: the load addresses of the images with
    /// source debug information, or why they could not be found.
    DebugInfoImages
    {
        /// The stop the answer belongs to.
        stop_generation: u64,
        /// The load addresses, or the error.
        images: Result<Vec<u64>, String>,
    },
    /// The answer to [`Cmd::Listing`]: the files and functions, or why they could not be
    /// read.
    Listing
    {
        /// The stop the list was read at.
        stop_generation: u64,
        /// The files and functions (at most [`LIMIT`](super::picker::LIMIT) of each) and
        /// how many of both the controller has, or the error.
        listing: Result<Listing, String>,
    },
    /// The answer to [`Cmd::ReadMemory`]: the bytes of each [`ROW`](super::panes::memory::ROW)
    /// asked for, `None` for a row that could not be read.
    Memory
    {
        /// The stop the read belongs to.
        stop_generation: u64,
        /// The first row's address.
        address: u64,
        /// Each row's bytes, in address order.
        rows: Vec<Option<Vec<u8>>>,
    },
    /// The answer to [`Cmd::Disassemble`]: the instructions around `pc`, in address order,
    /// or why they could not be decoded.
    Disassembly
    {
        /// The stop the listing belongs to.
        stop_generation: u64,
        /// The pc it was decoded around.
        pc: u64,
        /// The instructions, or the error.
        instructions: Result<Vec<DisassembledInstruction>, String>,
    },
    /// Show memory at `address` in the Memory pane and focus it: the answer to
    /// [`Cmd::MemoryOf`], and what `:memory <address>` applies.
    MemoryAddress
    {
        /// The value it was found from; `None` for an address typed in.
        path: Option<String>,
        /// The address.
        address: u64,
    },
    /// The answer to [`Cmd::AsyncTasks`]: the live tasks, each with its innermost await
    /// point.
    AsyncTasks
    {
        /// The stop the list was read at.
        stop_generation: u64,
        /// The tasks, by id, and why the list is empty or incomplete.
        tasks: TaskList,
    },
    /// The answer to [`Cmd::SelectTask`]: the task's await chain and the values of its
    /// innermost frame.
    TaskSelected
    {
        /// The stop the reads belong to.
        stop_generation: u64,
        /// The task's id.
        task: u64,
        /// Its await chain, innermost first.
        frames: Vec<AwaitFrame>,
        /// Frame 0's upvars, then its locals, top level.
        nodes: Vec<ValueNode>,
    },
    /// The answer to [`Cmd::SelectAsyncFrame`]: the frame's values.
    AsyncFrame
    {
        /// The stop the read belongs to.
        stop_generation: u64,
        /// The frame's index in the task's await chain.
        index: usize,
        /// The frame's upvars, then its locals, top level.
        nodes: Vec<ValueNode>,
    },
    /// Text for the Console transcript: a [`Cmd::RunCommand`] line and what it printed, or
    /// the stop a command line resumed into.
    Console(ConsoleText),
    /// A one-line message for the status line (a refused edit, a hint).
    Message(String),
    /// A [`Cmd::Resume`] or [`Cmd::Relaunch`] failed; the message says why. The key may be
    /// pressed again.
    Refused(String),
    /// A request failed in a way that leaves the program as it was (a stop could not be
    /// read, the release failed); the message line shows it.
    Failed(String),
    /// The debugger lost the program: waiting for it failed or the controller stopped. The
    /// UI shows the lost-program modal (`modal.rs`); the terminal stays usable.
    Lost(String),
    /// The process was released; the driver has ended.
    Released(Quit),
}

/// The async tasks [`Cmd::AsyncTasks`] read.
#[derive(Debug, Clone, Default)]
pub struct TaskList
{
    /// The runtime the tasks belong to (`tokio`); `None` when no supported runtime is linked.
    pub runtime: Option<&'static str>,
    /// Each task with its innermost await point, by id.
    pub tasks: Vec<TaskRow>,
    /// Why the list is empty or may be incomplete, for the user.
    pub diagnostic: Option<String>,
}

/// One task of a [`TaskList`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskRow
{
    /// The task's id (`AsyncTask::id`).
    pub id: u64,
    /// Its scheduling state.
    pub state: AsyncTaskState,
    /// The thread polling it, when one is.
    pub thread: Option<ThreadId>,
    /// The function of its innermost coroutine, else of its root future; `None` when
    /// neither could be read.
    pub function: Option<String>,
    /// The `.await` its innermost coroutine waits at.
    pub await_location: Option<SourceLocation>,
}

/// One frame of an inspected task's await chain, as Stack and Source show it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AwaitFrame
{
    /// The function the coroutine runs (`app::fetch`, `app::main::{async_block#0}`).
    pub function: String,
    /// The coroutine's state.
    pub state: CoroutineState,
    /// The `.await` a suspended coroutine waits at.
    pub await_location: Option<SourceLocation>,
    /// A thread is polling the coroutine now ([`AsyncFrame::polling`]).
    pub polling: bool,
}

impl From<&AsyncFrame> for AwaitFrame
{
    fn from(frame: &AsyncFrame) -> Self
    {
        Self {
            function: frame.function.clone(),
            state: frame.state,
            await_location: frame.await_location.clone(),
            polling: frame.polling,
        }
    }
}

/// The files and functions [`Cmd::Listing`] read.
#[derive(Debug, Default)]
pub struct Listing
{
    /// Source files, in path order.
    pub files: Vec<SourceFile>,
    /// Functions, in name order.
    pub functions: Vec<FunctionSymbol>,
    /// How many files and functions the controller has, those past the limit included.
    pub total: usize,
}

/// One entry of the Console transcript, as the REPL prints it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConsoleText
{
    /// The command line, echoed after the prompt; `None` for text no line printed (the stop
    /// a command line resumed into).
    pub input: Option<String>,
    /// The REPL's text output, every line ending with a newline; may be empty.
    pub output: String,
    /// The error the REPL prints as `error: <message>`, if the command failed.
    pub error: Option<String>,
    /// What to do next, which the REPL prints as `hint: <remedy>` after the error: the
    /// error code's [`ErrorObject::remedy`](ferros_protocol::ErrorObject::remedy), if any.
    pub hint: Option<String>,
}

/// Why one thread is stopped, as the Threads pane marks it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadStop
{
    /// Its stop event.
    pub event: StopEvent,
    /// For a breakpoint stop, the logical breakpoint it is at; `None` for other stops and
    /// for a trap no breakpoint owns.
    pub breakpoint: Option<LogicalBreakpointId>,
}

/// The parts of a [`StopSnapshot`] that outlive the process: who it was, its breakpoints,
/// `catch panic` and its images ([`Update::Program`]).
#[derive(Debug)]
pub struct ProgramSnapshot
{
    /// The session's status before the startup lines ran: the program, its pid and
    /// whether it was launched or attached, which the exit clears.
    pub status: Status,
    /// Every breakpoint, in id order.
    pub breakpoints: Vec<LogicalBreakpoint>,
    /// Whether a panic stops the program (`catch panic`).
    pub break_on_panic: bool,
    /// The images loaded before the startup lines ran; empty when they could not be read.
    pub images: Vec<LoadedImage>,
}

/// What the panes show after a stop, read with stamped reads of one stop.
#[derive(Debug)]
pub struct StopSnapshot
{
    /// The stop every read belongs to.
    pub stop_generation: u64,
    /// The session's status at the stop.
    pub status: Status,
    /// The stop itself; `None` for the stop a launch or attach starts in, which publishes
    /// no event.
    pub event: Option<StopEvent>,
    /// The hit breakpoint, pc and source position of the stop.
    pub details: StopDetails,
    /// The selected thread's frames, innermost first.
    pub frames: Vec<StackFrame>,
    /// The selected frame's index in `frames`.
    pub selected_frame: usize,
    /// The selected frame's arguments and locals, top level.
    pub nodes: Vec<ValueNode>,
    /// Every breakpoint, in id order.
    pub breakpoints: Vec<LogicalBreakpoint>,
    /// Every hardware watchpoint, in id order.
    pub watchpoints: Vec<Watchpoint>,
    /// Whether a panic stops the program (`catch panic`).
    pub break_on_panic: bool,
    /// Every thread, in the backend's order.
    pub threads: Vec<ThreadId>,
    /// Each thread's name, by index into `threads`; `None` for an unnamed thread. Shorter
    /// than `threads` (empty in tests) when the names were not read.
    pub thread_names: Vec<Option<String>>,
    /// Why each thread stopped, by index into `threads`: with several threads stopped
    /// together (two workers at one breakpoint) each carries its own. `None` for a thread
    /// that is only suspended; shorter than `threads` when the reasons were not read.
    pub thread_stops: Vec<Option<ThreadStop>>,
    /// The selected thread.
    pub selected_thread: Option<ThreadId>,
    /// The main executable and the loaded libraries; empty when the backend cannot list
    /// them. Source compares a file's mtime with the image that holds the frame.
    pub images: Vec<LoadedImage>,
    /// The watches evaluated in the selected frame, in list order.
    pub watches: Vec<WatchValue>,
}
