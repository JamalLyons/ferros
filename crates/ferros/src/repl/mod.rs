//! The command loop: one [`Session`], owned by a controller thread
//! ([`ferros_controller`]), driven by lines of commands.
//!
//! Commands come from one of three [`Input`] sources:
//!
//! - [`Input::Editor`]: an interactive terminal (rustyline, [`mod@editor`]). Tab completes
//!   command names; Enter on a blank line runs the last `next`, `step`, `finish`,
//!   `stepi`, `continue`, `up`, or `down` again ([`commands::REPEATABLE`]). The history file is
//!   `$FERROS_HISTORY` when that is set and not empty, otherwise the config file's
//!   `repl.history`, otherwise `~/.ferros_history` (see [`crate::config::history`]).
//! - [`Input::Reader`]: plain lines from a reader (stdin that is not a terminal). The
//!   prompt `(ferros) ` is printed before each line is read and the line is echoed after
//!   it, so a driver can wait for the prompt before sending the next command.
//! - [`Input::Lines`]: a fixed list (`--batch` and `--command`). Each command is printed
//!   as `(ferros) <command>` before its output; stdin is not read.
//!
//! Otherwise empty lines and lines starting with `#` are skipped. A failed command prints
//! `error: <message>` on the error stream and the loop continues; [`run`] reports
//! whether any command failed. At `quit` or the end of input a launched process is
//! killed and an attached one is detached; `detach [--suspended]` detaches either (left
//! stopped with `--suspended`, which a launch sharing ferros's session refuses) and ends
//! the loop too. `SIGTERM` and `SIGHUP` release it as `quit` does ([`crate::termination`]).
//!
//! By default a launched program shares ferros's stdout and stderr. With a
//! [`StdioCapture`] ([`Debugger::start_with`], `launch --capture-output`) its output comes
//! through the controller instead, and the loop writes both of its streams to
//! [`Ctx::err`], in the order published: ferros's stdout then carries only ferros's own
//! lines, as the JSON and DAP front ends will need. Output written before an exit is
//! printed before the exit line.
//!
//! In JSON mode ([`run_json`], `launch --json` / `attach --json` with `--batch` or
//! `--command`), prompts and command echoes are suppressed, command responses, lifecycle
//! events and errors are emitted as contract v1 JSON lines on [`Ctx::out`], and captured
//! program stdout/stderr becomes `output` (and `output_dropped`) JSON events on
//! [`Ctx::out`].

pub mod bundle;
pub mod commands;
pub mod editor;
pub mod interrupt;
pub mod jobs;
pub mod json;
pub mod output;

use std::collections::{HashMap, VecDeque};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

pub use ferros_controller::Target;
use ferros_controller::{
    Controller, ControllerEvent, ControllerOptions, FormatOptions, Output, ResumeMode, Status, StdioCapture, StepEditPolicy,
    StepFilter, ValueChildren, ValueHandle,
};
use ferros_core::backend::ProcessGroup;
use ferros_core::{AsyncFrame, BreakpointLocation, ProcessId, ProcessOwnership, Session, StopEvent};
use ferros_protocol::payloads::Quit;
use ferros_protocol::{ErrorCode, ResponseData, Stop};
use ferros_utils::warn;

use self::commands::CommandError;
use self::jobs::JobControl;
use self::output::{AsyncRenderContext, Text};
use crate::termination;

/// How the command loop formats its output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputFormat
{
    /// Plain-text REPL lines and prompts.
    Text,
    /// Contract v1 JSON lines on `out`, no prompts or command echoes.
    Json,
    /// The request loop of interactive JSON-lines and JSON-RPC ([`crate::rpc`]), which
    /// reads the controller's events itself: commands leave them queued and write nothing.
    Rpc,
}

/// The prompt printed before each command.
pub const PROMPT: &str = "(ferros) ";

/// Signal numbers for terminal events on the target platform.
#[derive(Debug, Clone, Copy)]
pub struct TerminalSignals
{
    /// Signals held when Ctrl-C or Ctrl-Z reaches the program under `launch --terminal`.
    pub suppress_on_continue: &'static [i32],
    /// Signals held when the program reads or writes the terminal from the background.
    pub background_io: &'static [i32],
}

/// A registered value-tree child handle for the current stop.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ValueHandleEntry
{
    /// The engine's stop-scoped handle.
    pub handle: ValueHandle,
    /// The total number of children this handle expands to.
    pub count: u64,
}

/// Wire handle table mapping monotonically increasing `u64` ids to engine [`ValueHandle`]s
/// for the current stop generation.
#[derive(Debug)]
struct ValueHandles
{
    next: u64,
    stop_generation: Option<u64>,
    entries: HashMap<u64, ValueHandleEntry>,
    /// The variable each handle of a `locals` row expands, for `print <stop>.<handle>`.
    paths: HashMap<u64, String>,
}

impl Default for ValueHandles
{
    fn default() -> Self
    {
        Self {
            next: 1,
            stop_generation: None,
            entries: HashMap::new(),
            paths: HashMap::new(),
        }
    }
}

/// A session's starting settings, which `step-filter`, `catch` and `handle` change later.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SessionDefaults
{
    /// Which callees `step` runs over.
    pub step_filter: StepFilter,
    /// Whether a panic stops the program (`catch panic`).
    pub catch_panic: bool,
    /// Signals to pass on without a stop (`true`) or stop for (`false`); any other keeps
    /// the platform's default (`handle`).
    pub signals: Vec<(i32, bool)>,
    /// The depth and width limits of rendered values.
    pub format: FormatOptions,
}

/// The async task currently selected in the REPL, scoped to one stop generation.
#[derive(Debug, Clone)]
pub(crate) struct SelectedAsyncTask
{
    /// The stop generation in which this task was selected.
    pub stop_generation: u64,
    /// The selected task's runtime id (`AsyncTask::id`).
    pub task_id: u64,
    /// The selected frame index in [`Self::frames`] (`0` is innermost).
    pub frame_index: usize,
    /// The task's cached async frames for this stop, innermost first.
    pub frames: Vec<AsyncFrame>,
}

/// The interactive line REPL's line under `launched process <pid>`: a launch stops at the
/// program's entry point, before `main` runs, so nothing has happened yet.
pub const ENTRY_STOP_HINT: &str =
    "The program is stopped at its entry point, before main. Try 'break main', then 'continue'.";

/// The controller that owns the session, and what the loop needs from the platform.
///
/// No front-end struct holds the [`Session`]: commands reach it through the controller's
/// typed requests ([`Ctx::controller`]), served on the controller thread.
#[allow(clippy::large_stack_arrays, reason = "derived Debug builds a field table on the stack")]
#[derive(Debug)]
pub struct Debugger
{
    /// The handle of the controller thread.
    pub controller: Controller,
    terminal_signals: TerminalSignals,
    value_handles: ValueHandles,
    selected_task: Option<SelectedAsyncTask>,
    task_await_points: Option<(u64, HashMap<u64, ferros_protocol::AsyncFrame>)>,
    pub(crate) has_pins: bool,
}

impl Debugger
{
    /// [`Debugger::start_with`] with the built-in session defaults.
    ///
    /// # Errors
    ///
    /// The launch or attach error of the session.
    #[cfg(test)]
    pub fn start(
        session: Session,
        target: Target,
        terminal_signals: TerminalSignals,
        capture: Option<Box<dyn StdioCapture>>,
    ) -> ferros_core::Result<(Self, String)>
    {
        Self::start_with(session, target, terminal_signals, capture, SessionDefaults::default())
    }

    /// Move `session`, which has no process yet, to a controller thread, then launch or
    /// attach to `target`. With `capture`, a launched program's stdout and stderr are
    /// captured ([`Controller::spawn_capturing`]) and printed by the loop.
    ///
    /// `defaults` are the session's starting settings (the config file's `[session]` and
    /// `[values]`): the step filter, value limits and signals are set on the controller before the
    /// start, break-on-panic right after it.
    ///
    /// Returns the debugger and the line to print (`launched process <pid>` or
    /// `attached to process <pid>`).
    ///
    /// A breakpoint edit sent while a step runs is refused
    /// ([`StepEditPolicy::Reject`]): the request loop ([`crate::rpc`]) serves one request
    /// at a time and must still answer `interrupt` and `quit`. The command loop waits for
    /// each step's stop, so it never sends one.
    ///
    /// # Errors
    ///
    /// The launch or attach error of the session, or the controller's error setting
    /// break-on-panic.
    pub fn start_with(
        session: Session,
        target: Target,
        terminal_signals: TerminalSignals,
        capture: Option<Box<dyn StdioCapture>>,
        defaults: SessionDefaults,
    ) -> ferros_core::Result<(Self, String)>
    {
        let options = ControllerOptions::new()
            .suppress_on_continue(terminal_signals.suppress_on_continue.to_vec())
            .step_edits(StepEditPolicy::Reject)
            .step_filter(defaults.step_filter)
            .format(defaults.format);
        let controller = match capture {
            Some(capture) => Controller::spawn_capturing(session, options, capture)?,
            None => Controller::spawn(session, options)?,
        };
        for &(signal, pass) in &defaults.signals {
            controller.set_signal_pass(signal, pass)?;
        }
        let launched = matches!(target, Target::Launch(_));
        termination::session_starts(&controller);
        let pid = controller.start(target)?;
        if defaults.catch_panic {
            controller.set_break_on_panic(true)?;
        }
        let message = if launched {
            format!("launched process {pid}")
        } else {
            format!("attached to process {pid}")
        };
        Ok((
            Self {
                controller,
                terminal_signals,
                value_handles: ValueHandles::default(),
                selected_task: None,
                task_await_points: None,
                has_pins: false,
            },
            message,
        ))
    }

    /// Synchronize the wire value-handle table with `stop_generation`, clearing handles
    /// from any earlier stop.
    pub(crate) fn sync_value_handles(&mut self, stop_generation: u64)
    {
        if self.value_handles.stop_generation != Some(stop_generation) {
            self.value_handles.entries.clear();
            self.value_handles.paths.clear();
            self.value_handles.stop_generation = Some(stop_generation);
        }
    }

    /// Register `children` under a new monotonically increasing wire handle id, or return
    /// `None` for a leaf.
    pub(crate) fn register_value_children(&mut self, children: Option<ValueChildren>) -> Option<u64>
    {
        let children = children?;
        let id = self.value_handles.next;
        self.value_handles.next = self.value_handles.next.saturating_add(1);
        self.value_handles.entries.insert(
            id,
            ValueHandleEntry {
                handle: children.handle,
                count: children.count,
            },
        );
        Some(id)
    }

    /// Record that handle `id` expands the variable named `path`, for `print`.
    pub(crate) fn name_value_handle(&mut self, id: Option<u64>, path: &str)
    {
        if let Some(id) = id {
            self.value_handles.paths.insert(id, path.to_owned());
        }
    }

    /// The variable handle `id` of the current stop expands, when it is a `locals` row's.
    pub(crate) fn value_handle_path(&self, id: u64) -> Option<&str>
    {
        self.value_handles.paths.get(&id).map(String::as_str)
    }

    /// Look up a wire handle id in the current stop's table.
    pub(crate) fn lookup_value_handle(&self, id: u64) -> Option<ValueHandleEntry>
    {
        self.value_handles.entries.get(&id).copied()
    }

    /// Select async task `task_id` with its `frames` for `stop_generation`, starting at
    /// frame `0`.
    pub(crate) fn select_async_task(&mut self, stop_generation: u64, task_id: u64, frames: Vec<AsyncFrame>)
    {
        self.selected_task = Some(SelectedAsyncTask {
            stop_generation,
            task_id,
            frame_index: 0,
            frames,
        });
    }

    /// Clear the selected async task, returning inspection commands to the selected OS
    /// thread.
    pub(crate) fn clear_selected_task(&mut self)
    {
        self.selected_task = None;
    }

    /// The selected async task when it belongs to `stop_generation`.
    pub(crate) fn selected_task(&self, stop_generation: u64) -> Option<&SelectedAsyncTask>
    {
        self.selected_task
            .as_ref()
            .filter(|task| task.stop_generation == stop_generation)
    }

    /// Mutable access to the selected async task when it belongs to `stop_generation`.
    pub(crate) fn selected_task_mut(&mut self, stop_generation: u64) -> Option<&mut SelectedAsyncTask>
    {
        self.selected_task
            .as_mut()
            .filter(|task| task.stop_generation == stop_generation)
    }

    /// Record each task's innermost async frame for `stop_generation`, so `tasks` can
    /// render each task's current await point.
    pub(crate) fn set_task_await_points(
        &mut self,
        stop_generation: u64,
        await_points: HashMap<u64, ferros_protocol::AsyncFrame>,
    )
    {
        self.task_await_points = Some((stop_generation, await_points));
    }

    /// Render `data` for `command` and `args` using this debugger's async selection and
    /// await-point context.
    pub(crate) fn render_text(&self, command: &str, args: &str, data: &ResponseData) -> String
    {
        let async_ctx = AsyncRenderContext {
            selected_async_frame: self.selected_task.as_ref().map(|task| (task.task_id, task.frame_index)),
            task_await_points: self.task_await_points.as_ref().map(|(_, map)| map),
        };
        self.text().render_with_async(command, args, data, &async_ctx)
    }

    /// Release the process: kill it if it was launched, detach if attached.
    ///
    /// Returns what that did, as the `quit` payload.
    ///
    /// # Errors
    ///
    /// The kill or detach error of the session.
    pub fn finish(&mut self) -> ferros_core::Result<Quit>
    {
        // The loop never leaves an attached process running (the controller's drop would release it).
        Ok(Quit::from(self.controller.release()?))
    }

    /// The `stop` object for `event`, with what the session knows about it (the hit
    /// breakpoint, the pc, the source position and its text) and whether continuing
    /// passes its signal on.
    ///
    /// # Errors
    ///
    /// The controller thread has stopped.
    pub fn stop(&self, event: &StopEvent) -> Result<Stop, CommandError>
    {
        let details = self.controller.stop_details(event.clone())?;
        let suppressed = match event {
            StopEvent::Signal { signal, .. } => self.terminal_signals.suppress_on_continue.contains(signal),
            _ => false,
        };
        Ok(Stop::from(event)
            .with_details(&details)
            .with_suppressed(suppressed)
            .with_source_line(output::source_text(&details.position).as_deref()))
    }

    /// The plain-text renderer for this platform's signals.
    pub(crate) fn text(&self) -> Text<'static>
    {
        Text {
            background_io: self.terminal_signals.background_io,
        }
    }

    /// Write the captured output already published (late bytes after a stop, the output
    /// before a kill) to `err`; other queued events are dropped.
    fn print_queued_output(&self, err: &mut dyn Write)
    {
        for event in self.controller.drain_events() {
            print_text_event(&event, err);
        }
    }
}

/// Write a non-terminal controller event in plain-text mode (`Output`, `OutputDropped`
/// and logpoint `Log` messages) to `err`.
fn print_text_event(event: &ControllerEvent, err: &mut dyn Write)
{
    match event {
        ControllerEvent::Output(output) => print_output(output, err),
        ControllerEvent::Log(message) => {
            if message.dropped_before > 0 {
                let _ = writeln!(err, "[ferros: {} log messages dropped]", message.dropped_before);
            }
            let _ = writeln!(err, "log {}: {}", message.id.raw(), message.text);
            let _ = err.flush();
        }
        ControllerEvent::LogReport(report) => {
            let _ = write!(err, "{}", output::format_log_report(report));
            let _ = err.flush();
        }
        ControllerEvent::OutputDropped { bytes } => {
            let _ = writeln!(err, "[ferros: {bytes} bytes of program output dropped]");
            let _ = err.flush();
        }
        _ => {}
    }
}

/// Write captured `output`, from either program stream, to `err`.
fn print_output(output: &Output, err: &mut dyn Write)
{
    let _ = err.write_all(output.text.as_bytes());
    let _ = err.flush();
}

/// What a command can reach.
pub struct Ctx<'a>
{
    /// The controller and its settings.
    pub debugger: &'a mut Debugger,
    /// Standard output of the command.
    pub out: &'a mut dyn Write,
    /// Where captured program output goes (command errors are printed by the loop).
    pub err: &'a mut dyn Write,
    /// Set by the Ctrl-C handler.
    pub interrupt: &'a AtomicBool,
    /// Ctrl-Z and the terminal foreground while the program runs.
    pub jobs: &'a mut dyn JobControl,
    /// What job control said when the program stopped: `Ok(true)` when Ctrl-Z stopped it,
    /// so ferros stops itself once the command's stop is printed. An error is reported
    /// after the stop too.
    pub suspend: Option<io::Result<bool>>,
    /// Set by `quit` once it starts releasing the process, and by `detach` once the
    /// process is released: the loop ends after this command, even when the release
    /// failed.
    pub quit: bool,
    /// How this session formats its output.
    pub format: OutputFormat,
}

impl Ctx<'_>
{
    /// The controller that owns the session.
    pub fn controller(&self) -> &Controller
    {
        &self.debugger.controller
    }

    /// The controller's status snapshot.
    ///
    /// # Errors
    ///
    /// The controller thread has stopped.
    pub fn status(&self) -> Result<Status, CommandError>
    {
        Ok(self.debugger.controller.status()?)
    }

    /// The `status` payload: the controller's snapshot with its last stop described as
    /// [`stop`](Self::stop) describes it.
    ///
    /// # Errors
    ///
    /// The controller thread has stopped.
    pub fn status_data(&self) -> Result<ferros_protocol::payloads::Status, CommandError>
    {
        let status = self.status()?;
        let mut data = ferros_protocol::payloads::Status::from(&status);
        data.last_stop = status.last_stop.as_ref().map(|event| self.stop(event)).transpose()?;
        Ok(data)
    }

    /// Drain captured output already published and write it to `out` (JSON) or `err`
    /// (plain text).
    pub fn emit_queued_output(&mut self)
    {
        match self.format {
            OutputFormat::Json => json::emit_queued(&self.debugger.controller, self.out),
            OutputFormat::Text => self.debugger.print_queued_output(self.err),
            OutputFormat::Rpc => {}
        }
    }

    /// Release the process ([`Debugger::finish`]) and emit any output it drained.
    ///
    /// # Errors
    ///
    /// The kill or detach error, as `releasing the process: <error>`.
    pub fn release(&mut self) -> Result<Quit, CommandError>
    {
        release_with_format(self.debugger, self.out, self.err, self.format)
    }

    /// Let the program run with `mode` (a resume or a step) and wait for the next stop.
    ///
    /// A held `SIGINT` or `SIGTSTP` is not passed back to the program on a continue, any
    /// other held signal is (the controller's `suppress_on_continue`). A fault holds no
    /// signal, so continuing after one delivers nothing for it (signals still held for
    /// other threads are passed on) and the program retries the faulting instruction.
    ///
    /// A pending Ctrl-C from before the start is forgotten; one pressed while the process
    /// runs interrupts it. Ctrl-Z while it runs interrupts it too and sets
    /// [`suspend`](Self::suspend): once the stop is printed the loop stops ferros; after
    /// `fg` the program is still stopped. With `launch --terminal` the program holds the
    /// terminal foreground until it stops.
    ///
    /// # Errors
    ///
    /// The error of the resume or of the wait, or a job control error.
    pub fn run_program(&mut self, mode: ResumeMode) -> Result<Stop, CommandError>
    {
        self.run_program_with(|controller| controller.resume(mode))
    }

    /// Let the program run to `location` once ([`Requester::run_to`](ferros_controller::Requester::run_to)) and wait for its
    /// stop, as [`run_program`](Self::run_program) does for a continue: the breakpoint
    /// set there is gone when this returns, wherever the program stopped.
    ///
    /// # Errors
    ///
    /// As for [`run_program`](Self::run_program).
    pub fn run_program_to(&mut self, location: BreakpointLocation) -> Result<Stop, CommandError>
    {
        self.run_program_with(|controller| controller.run_to(location))
    }

    /// Run the program with `resume` and wait for its stop ([`run_program`](Self::run_program)).
    fn run_program_with(&mut self, resume: impl FnOnce(&Controller) -> ferros_core::Result<()>)
    -> Result<Stop, CommandError>
    {
        self.out.flush()?;
        self.interrupt.store(false, Ordering::SeqCst);
        let group = self.program_group()?;
        self.jobs.program_runs(group).map_err(|error| job_error(&error))?;
        // Events of earlier requests (a kill) are not this run's stop; their output is
        // still printed.
        self.emit_queued_output();
        self.debugger.clear_selected_task();
        self.debugger.task_await_points = None;
        if let Err(error) = resume(&self.debugger.controller) {
            let _ = self.jobs.program_stopped();
            return Err(error.into());
        }
        let out = &mut *self.out;
        let err = &mut *self.err;
        let format = self.format;
        let waited =
            interrupt::wait_for_stop_with_events(&self.debugger.controller, self.interrupt, &*self.jobs, &mut |event| {
                match format {
                    OutputFormat::Json => {
                        let _ = json::write_controller_event(out, &event);
                    }
                    OutputFormat::Text => print_text_event(&event, err),
                    // The request loop resumes through `ReplCommand::resume_mode` and never
                    // waits here.
                    OutputFormat::Rpc => {}
                }
            });
        let suspend = self.jobs.program_stopped();
        let event = waited?;
        let stop = self.stop(&event)?;
        self.suspend = Some(suspend);
        Ok(stop)
    }

    /// The program's own process group: a launched program in a new group leads it.
    fn program_group(&self) -> Result<Option<ProcessId>, CommandError>
    {
        let status = self.status()?;
        Ok(match (&status.target, status.ownership) {
            (Some(Target::Launch(spec)), Some(ProcessOwnership::Launched))
                if matches!(spec.process_group, Some(ProcessGroup::New | ProcessGroup::NewSession)) =>
            {
                status.pid
            }
            _ => None,
        })
    }

    /// The `stop` object for `event`, with what the session knows about it (the hit
    /// breakpoint, the pc, the source position and its text) and whether continuing
    /// passes its signal on.
    ///
    /// # Errors
    ///
    /// The controller thread has stopped.
    pub fn stop(&self, event: &StopEvent) -> Result<Stop, CommandError>
    {
        self.debugger.stop(event)
    }
}

/// A job control failure as a command error.
fn job_error(error: &io::Error) -> CommandError
{
    CommandError::new(ErrorCode::OsError, format!("job control: {error}"))
}

/// Where commands come from. See the [module documentation](self).
pub enum Input<R>
{
    /// A fixed list of commands (batch mode).
    Lines(VecDeque<String>),
    /// Lines read from a reader, with prompt and echo.
    Reader(R),
    /// An interactive line editor and its history file.
    Editor(Box<editor::LineEditor>, Option<PathBuf>),
}

impl<R: BufRead> Input<R>
{
    /// The next command line, or `None` at the end of input.
    fn next_line(&mut self, out: &mut dyn Write, echo: bool) -> io::Result<Option<String>>
    {
        match self {
            Self::Lines(lines) => {
                // Skipped lines are not echoed: the transcript shows only what ran.
                while let Some(line) = lines.pop_front() {
                    if !is_skipped(&line) {
                        if echo {
                            writeln!(out, "{PROMPT}{line}")?;
                        }
                        return Ok(Some(line));
                    }
                }
                Ok(None)
            }
            Self::Reader(reader) => {
                write!(out, "{PROMPT}")?;
                out.flush()?;
                let mut line = String::new();
                if reader.read_line(&mut line)? == 0 {
                    writeln!(out)?;
                    return Ok(None);
                }
                let line = line.trim_end_matches(['\n', '\r']).to_owned();
                writeln!(out, "{line}")?;
                Ok(Some(line))
            }
            Self::Editor(editor, _) => loop {
                match editor.readline(PROMPT) {
                    Ok(line) => return Ok(Some(line)),
                    // Ctrl-C at the prompt discards the line.
                    Err(rustyline::error::ReadlineError::Interrupted) => {}
                    Err(rustyline::error::ReadlineError::Eof) => return Ok(None),
                    Err(error) => return Err(io::Error::other(error)),
                }
            },
        }
    }

    /// Save the editor history, if any.
    fn finish(&mut self)
    {
        if let Self::Editor(editor, Some(path)) = self
            && let Err(error) = editor.save_history(path)
        {
            warn!("could not save the history to {}: {error}", path.display());
        }
    }
}

/// An interactive editor with the history loaded from `history` ([`crate::config::history`]:
/// `FERROS_HISTORY`, then `repl.history`, then `~/.ferros_history`), or none.
///
/// # Errors
///
/// The editor's initialisation error.
pub fn editor<R>(history: Option<PathBuf>) -> rustyline::Result<Input<R>>
{
    let editor = editor::LineEditor::new(history.as_deref())?;
    Ok(Input::Editor(Box::new(editor), history))
}

/// Whether `line` is blank or a `#` comment.
fn is_skipped(line: &str) -> bool
{
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// A command line's name and its arguments, both trimmed; `None` for a line that is
/// skipped (blank or a `#` comment).
#[must_use]
pub fn split_line(line: &str) -> Option<(&str, &str)>
{
    if is_skipped(line) {
        return None;
    }
    let line = line.trim();
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    Some((name, args.trim()))
}

/// One command line, run.
pub struct Ran<'a>
{
    /// The canonical name of the command, when the line named one.
    pub command: Option<&'static str>,
    /// The arguments after the name, trimmed.
    pub args: &'a str,
    /// What the command answered.
    pub result: Result<ResponseData, CommandError>,
}

/// Run one command line. Returns `None` for a line that is skipped.
pub fn run_line<'a>(ctx: &mut Ctx<'_>, line: &'a str) -> Option<Ran<'a>>
{
    let (name, args) = split_line(line)?;
    Some(match commands::find(name) {
        Some(command) => Ran {
            command: Some(command.names()[0]),
            args,
            result: command.run(ctx, args),
        },
        None => Ran {
            command: None,
            args,
            result: Err(CommandError::new(
                ErrorCode::UnknownCommand,
                format!("unknown command '{name}' (try 'help')"),
            )),
        },
    })
}

/// Release the process ([`Debugger::finish`]) and emit any drained output according to
/// `format`.
fn release_with_format(
    debugger: &mut Debugger,
    out: &mut dyn Write,
    err: &mut dyn Write,
    format: OutputFormat,
) -> Result<Quit, CommandError>
{
    let finished = debugger.finish();
    match format {
        OutputFormat::Text => debugger.print_queued_output(err),
        OutputFormat::Json => json::emit_queued(&debugger.controller, out),
        OutputFormat::Rpc => {}
    }
    finished.map_err(|error| {
        let mut error = CommandError::from(error);
        error.0.message = format!("releasing the process: {}", error.0.message);
        error
    })
}

/// After a command's text is printed: when Ctrl-Z stopped the program, say so and stop
/// ferros.
fn suspend_after(out: &mut dyn Write, jobs: &mut dyn JobControl) -> Result<(), CommandError>
{
    writeln!(out, "ferros suspended; after 'fg' the program is still stopped")?;
    out.flush()?;
    jobs.suspend().map_err(|error| job_error(&error))
}

/// Read and run commands until `quit` or the end of input, then release the process.
///
/// Returns `true` when every command succeeded (and the process was released cleanly).
pub fn run<R: BufRead>(
    debugger: &mut Debugger,
    input: Input<R>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    interrupt: &AtomicBool,
    jobs: &mut dyn JobControl,
) -> bool
{
    run_with_format(debugger, input, out, err, interrupt, jobs, OutputFormat::Text)
}

/// Read and run commands in JSON-lines mode until `quit` or the end of input, then
/// release the process.
///
/// Returns `true` when every command succeeded (and the process was released cleanly).
pub fn run_json<R: BufRead>(
    debugger: &mut Debugger,
    input: Input<R>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    interrupt: &AtomicBool,
    jobs: &mut dyn JobControl,
) -> bool
{
    run_with_format(debugger, input, out, err, interrupt, jobs, OutputFormat::Json)
}

/// `ferros launch --stop-at-main`: run the program just launched to the first line of
/// `main` ([`commands::run_to_main`]) and print its stop as `start` does, in `format` (Text or
/// Json). Without a `main` the program stays at its entry and a `warning:` line on `err`
/// says so (an `error` line for `start` in JSON mode); that does not fail the session.
/// With [`OutputFormat::Rpc`] (the request loop) it only lets the program run: the loop
/// publishes the stop. Returns whether the program left its entry stop.
pub fn stop_at_main(
    debugger: &mut Debugger,
    out: &mut dyn Write,
    err: &mut dyn Write,
    interrupt: &AtomicBool,
    jobs: &mut dyn JobControl,
    format: OutputFormat,
) -> bool
{
    if format == OutputFormat::Rpc {
        let ran = commands::main_location_in(&debugger.controller)
            .and_then(|location| debugger.controller.run_to(location).map_err(CommandError::from));
        if let Err(error) = &ran {
            let _ = writeln!(err, "warning: {}", error.0.message);
        }
        return ran.is_ok();
    }
    let mut ctx = Ctx {
        debugger,
        out,
        err,
        interrupt,
        jobs,
        suspend: None,
        quit: false,
        format,
    };
    let ran = commands::run_to_main(&mut ctx);
    termination::hold();
    let suspend = ctx.suspend.take();
    let left_entry = ran.is_ok() || ctx.status().is_ok_and(|status| !status.at_entry);
    let written = match ran {
        Ok(stop) => match format {
            OutputFormat::Text => out
                .write_all(debugger.render_text("start", "", &ResponseData::Stop(stop)).as_bytes())
                .map_err(CommandError::from),
            OutputFormat::Json | OutputFormat::Rpc => {
                json::write_response(out, "start", ResponseData::Stop(stop)).map_err(CommandError::from)
            }
        },
        Err(error) if format == OutputFormat::Text && error.0.code == ErrorCode::SourceLookup => {
            let _ = writeln!(err, "warning: {}", error.0.message);
            Ok(())
        }
        Err(error) => Err(error),
    };
    let suspended = match (suspend, format) {
        (Some(Ok(true)), OutputFormat::Text) => suspend_after(out, jobs),
        (Some(Ok(true)), OutputFormat::Json | OutputFormat::Rpc) => jobs.suspend().map_err(|error| job_error(&error)),
        (Some(Err(error)), _) => Err(job_error(&error)),
        (Some(Ok(false)) | None, _) => Ok(()),
    };
    if let Err(error) = written {
        report_failure(format, out, err, Some("start"), error);
    }
    if let Err(error) = suspended {
        report_failure(format, out, err, Some("start"), error);
    }
    let _ = out.flush();
    left_entry
}

/// Read and run commands with the given [`OutputFormat`] until `quit` or the end of
/// input, then release the process.
fn run_with_format<R: BufRead>(
    debugger: &mut Debugger,
    mut input: Input<R>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    interrupt: &AtomicBool,
    jobs: &mut dyn JobControl,
    format: OutputFormat,
) -> bool
{
    let json_batch = format == OutputFormat::Json && matches!(input, Input::Lines(_));
    let mut batch_skip = json::BatchSkip::new(json_batch, &debugger.controller);
    let mut ok = true;
    let mut quit = false;
    loop {
        let echo = format == OutputFormat::Text;
        let line = match input.next_line(out, echo) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                let error = CommandError::new(ErrorCode::IoError, format!("reading commands: {error}"));
                report_failure(format, out, err, None, error);
                ok = false;
                break;
            }
        };
        if batch_skip.intercept(&line, out, &mut ok) {
            continue;
        }
        let mut ctx = Ctx {
            debugger,
            out,
            err,
            interrupt,
            jobs: &mut *jobs,
            suspend: None,
            quit: false,
            format,
        };
        let ran = run_line(&mut ctx, &line);
        termination::hold();
        let suspend = ctx.suspend.take();
        quit = ctx.quit;
        let Some(ran) = ran else { continue };
        batch_skip.update(&ran.result, &debugger.controller);
        let mut outcome: Result<(), CommandError> = match (ran.result, ran.command) {
            (Ok(data), Some(command)) => match format {
                OutputFormat::Text => out
                    .write_all(debugger.render_text(command, ran.args, &data).as_bytes())
                    .map_err(CommandError::from),
                OutputFormat::Json | OutputFormat::Rpc => {
                    json::write_response(out, command, data).map_err(CommandError::from)
                }
            },
            (Ok(_), None) => Ok(()),
            (Err(error), _) => Err(error),
        };
        let suspended = match (suspend, format) {
            (Some(Ok(true)), OutputFormat::Text) => suspend_after(out, jobs),
            (Some(Ok(true)), OutputFormat::Json | OutputFormat::Rpc) => jobs.suspend().map_err(|error| job_error(&error)),
            (Some(Err(error)), _) => Err(job_error(&error)),
            (Some(Ok(false)) | None, _) => Ok(()),
        };
        if let Err(error) = suspended {
            outcome = Err(error);
        }
        let _ = out.flush();
        if let Err(error) = outcome {
            ok = false;
            report_failure(format, out, err, ran.command, error);
        }
        if quit {
            break;
        }
    }
    batch_skip.finish(out, &mut ok);
    input.finish();
    termination::hold();
    if !quit {
        match release_with_format(debugger, out, err, format) {
            Ok(data) => {
                if format == OutputFormat::Text {
                    let _ = out.write_all(debugger.render_text("quit", "", &ResponseData::Quit(data)).as_bytes());
                }
            }
            Err(error) => {
                ok = false;
                report_failure(format, out, err, None, error);
            }
        }
    }
    let _ = out.flush();
    let _ = err.flush();
    ok
}

/// Report a failed command (named `command` when known): an `error` JSON line on `out`,
/// or `error: <message>` on `err`, followed by `hint: <remedy>` when the error has one.
fn report_failure(format: OutputFormat, out: &mut dyn Write, err: &mut dyn Write, command: Option<&str>, error: CommandError)
{
    match format {
        OutputFormat::Json | OutputFormat::Rpc => {
            let _ = json::write_error(out, command, error.0);
        }
        OutputFormat::Text => {
            let _ = writeln!(err, "error: {error}");
            if let Some(remedy) = error.0.remedy() {
                let _ = writeln!(err, "hint: {remedy}");
            }
            let _ = err.flush();
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
