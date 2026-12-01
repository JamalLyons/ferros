//! The command loop: one [`Session`], owned by a controller thread
//! ([`ferros_core::controller`]), driven by lines of commands.
//!
//! Commands come from one of three [`Input`] sources:
//!
//! - [`Input::Editor`]: an interactive terminal (rustyline). The history file is
//!   `$FERROS_HISTORY` when that is set and not empty, otherwise `~/.ferros_history`
//!   (see [`history_path`]).
//! - [`Input::Reader`]: plain lines from a reader (stdin that is not a terminal). The
//!   prompt `(ferros) ` is printed before each line is read and the line is echoed after
//!   it, so a driver can wait for the prompt before sending the next command.
//! - [`Input::Lines`]: a fixed list (`--batch` and `--command`). Each command is printed
//!   as `(ferros) <command>` before its output; stdin is not read.
//!
//! Empty lines and lines starting with `#` are skipped. A failed command prints
//! `error: <message>` on the error stream and the loop continues; [`run`] reports
//! whether any command failed. At `quit` or the end of input a launched process is
//! killed and an attached one is detached.

pub mod commands;
pub mod interrupt;
pub mod jobs;
pub mod output;

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use ferros_core::backend::ProcessGroup;
pub use ferros_core::controller::Target;
use ferros_core::controller::{Controller, ControllerOptions, Released, ResumeMode, Status};
use ferros_core::{ProcessId, ProcessOwnership, Session, StopEvent, ThreadId};
use ferros_utils::warn;

use self::commands::{CommandError, Flow};
use self::jobs::JobControl;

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

/// The controller that owns the session, and what the loop needs from the platform.
///
/// No front-end struct holds the [`Session`]: commands reach it through
/// [`Ctx::with_session`], which runs on the controller thread.
#[derive(Debug)]
pub struct Debugger
{
    /// The handle of the controller thread.
    pub controller: Controller,
    terminal_signals: TerminalSignals,
}

impl Debugger
{
    /// Move `session`, which has no process yet, to a controller thread, then launch or
    /// attach to `target`.
    ///
    /// Returns the debugger and the line to print (`launched process <pid>` or
    /// `attached to process <pid>`).
    ///
    /// # Errors
    ///
    /// The launch or attach error of the session.
    pub fn start(session: Session, target: Target, terminal_signals: TerminalSignals)
    -> ferros_core::Result<(Self, String)>
    {
        let options = ControllerOptions {
            suppress_on_continue: terminal_signals.suppress_on_continue.to_vec(),
            ..ControllerOptions::default()
        };
        let controller = Controller::spawn(session, options);
        let launched = matches!(target, Target::Launch(_));
        let pid = controller.start(target)?;
        let message = if launched {
            format!("launched process {}", pid.0)
        } else {
            format!("attached to process {}", pid.0)
        };
        Ok((
            Self {
                controller,
                terminal_signals,
            },
            message,
        ))
    }

    /// Release the process: kill it if it was launched, detach if attached.
    ///
    /// Returns the line to print, if there was a process.
    ///
    /// # Errors
    ///
    /// The kill or detach error of the session.
    pub fn finish(&mut self) -> ferros_core::Result<Option<String>>
    {
        // A running attached process is interrupted and released when the controller is
        // dropped; the loop never leaves one running.
        Ok(self.controller.release()?.map(|released| match released {
            Released::Killed(pid) => format!("killed process {}", pid.0),
            Released::Detached(pid) => format!("detached from process {}", pid.0),
        }))
    }
}

/// What a command can reach.
pub struct Ctx<'a>
{
    /// The controller and its settings.
    pub debugger: &'a mut Debugger,
    /// Standard output of the command.
    pub out: &'a mut dyn Write,
    /// Set by the Ctrl-C handler.
    pub interrupt: &'a AtomicBool,
    /// Ctrl-Z and the terminal foreground while the program runs.
    pub jobs: &'a mut dyn JobControl,
}

impl Ctx<'_>
{
    /// The controller that owns the session.
    pub fn controller(&self) -> &Controller
    {
        &self.debugger.controller
    }

    /// Run `task` with the session on the controller thread and return its result.
    ///
    /// # Errors
    ///
    /// The controller thread has stopped.
    pub fn with_session<R: Send + 'static>(
        &self,
        task: impl FnOnce(&mut Session) -> R + Send + 'static,
    ) -> Result<R, CommandError>
    {
        Ok(self.debugger.controller.with_session(task)?)
    }

    /// Run the fallible session call `task` on the controller thread.
    ///
    /// # Errors
    ///
    /// The error of `task`, or the controller thread has stopped.
    pub fn session<R: Send + 'static>(
        &self,
        task: impl FnOnce(&mut Session) -> ferros_core::Result<R> + Send + 'static,
    ) -> Result<R, CommandError>
    {
        Ok(self.with_session(task)??)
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

    /// Resume the stopped process (or step `step`), wait for the next stop and print it.
    ///
    /// A held `SIGINT` or `SIGTSTP` is not passed back to the program, any other held
    /// signal is (the controller's `suppress_on_continue`). A fault holds no signal, so
    /// continuing after one delivers nothing for it (signals still held for other threads
    /// are passed on) and the program retries the faulting instruction. See
    /// [`run_program`](Self::run_program) for Ctrl-C and Ctrl-Z.
    ///
    /// # Errors
    ///
    /// The session's resume, step or wait error.
    pub fn resume_and_wait(&mut self, step: Option<ThreadId>) -> Result<StopEvent, CommandError>
    {
        self.run_program(step.map_or(ResumeMode::Continue, ResumeMode::StepInstruction))
    }

    /// Let the program run with `mode` (a resume or a step), wait for the next stop and
    /// print it.
    ///
    /// A pending Ctrl-C from before the start is forgotten; one pressed while the process
    /// runs interrupts it. Ctrl-Z while it runs interrupts it too, and once the stop is
    /// printed ferros stops itself; after `fg` the program is still stopped. With
    /// `launch --terminal` the program holds the terminal foreground until it stops.
    ///
    /// # Errors
    ///
    /// The error of the resume or of the wait, or a job control error.
    pub fn run_program(&mut self, mode: ResumeMode) -> Result<StopEvent, CommandError>
    {
        self.out.flush()?;
        self.interrupt.store(false, Ordering::SeqCst);
        let group = self.program_group()?;
        self.jobs.program_runs(group).map_err(|error| job_error(&error))?;
        // Events of earlier requests (a kill) are not this run's stop.
        let _ = self.debugger.controller.drain_events();
        if let Err(error) = self.debugger.controller.resume(mode) {
            let _ = self.jobs.program_stopped();
            return Err(error.into());
        }
        let waited = interrupt::wait_for_stop(&self.debugger.controller, self.interrupt, &*self.jobs);
        let suspend = self.jobs.program_stopped();
        let event = waited?;
        self.print_stop(&event)?;
        if suspend.map_err(|error| job_error(&error))? {
            writeln!(self.out, "ferros suspended; after 'fg' the program is still stopped")?;
            self.out.flush()?;
            self.jobs.suspend().map_err(|error| job_error(&error))?;
        }
        Ok(event)
    }

    /// The program's own process group: a launched program in a new group leads it.
    fn program_group(&self) -> Result<Option<ProcessId>, CommandError>
    {
        let status = self.status()?;
        Ok(match (&status.target, status.ownership) {
            (Some(Target::Launch(spec)), Some(ProcessOwnership::Launched))
                if spec.process_group == Some(ProcessGroup::New) =>
            {
                status.pid
            }
            _ => None,
        })
    }

    /// Print one line describing `event`.
    ///
    /// # Errors
    ///
    /// An output error.
    pub fn print_stop(&mut self, event: &StopEvent) -> Result<(), CommandError>
    {
        let described = event.clone();
        let line = self.with_session(move |session| output::describe_stop(session, &described))?;
        writeln!(self.out, "{line}")?;
        if let StopEvent::Signal { signal, .. } = event
            && self.debugger.terminal_signals.background_io.contains(signal)
        {
            writeln!(
                self.out,
                "  the program used the terminal from its background process group; relaunch with `--stdin FILE`, or with \
                 `--terminal` to type its input"
            )?;
        }
        Ok(())
    }
}

/// A job control failure as a command error.
fn job_error(error: &io::Error) -> CommandError
{
    CommandError::new(format!("job control: {error}"))
}

/// Where commands come from. See the [module documentation](self).
pub enum Input<R>
{
    /// A fixed list of commands (batch mode).
    Lines(VecDeque<String>),
    /// Lines read from a reader, with prompt and echo.
    Reader(R),
    /// An interactive line editor and its history file.
    Editor(Box<rustyline::DefaultEditor>, Option<PathBuf>),
}

impl<R: BufRead> Input<R>
{
    /// The next command line, or `None` at the end of input.
    fn next_line(&mut self, out: &mut dyn Write) -> io::Result<Option<String>>
    {
        match self {
            Self::Lines(lines) => {
                // Skipped lines are not echoed: the transcript shows only what ran.
                while let Some(line) = lines.pop_front() {
                    if !is_skipped(&line) {
                        writeln!(out, "{PROMPT}{line}")?;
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
                    Ok(line) => {
                        if !line.trim().is_empty() {
                            let _ = editor.add_history_entry(line.as_str());
                        }
                        return Ok(Some(line));
                    }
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

/// An interactive editor with the history loaded from [`history_path`].
///
/// # Errors
///
/// The editor's initialisation error.
pub fn editor<R>() -> rustyline::Result<Input<R>>
{
    let mut editor = rustyline::DefaultEditor::new()?;
    let history = history_path(std::env::var_os("FERROS_HISTORY"), std::env::var_os("HOME"));
    if let Some(path) = &history {
        let _ = editor.load_history(path);
    }
    Ok(Input::Editor(Box::new(editor), history))
}

/// The history file of the interactive editor, from the values of `FERROS_HISTORY` and
/// `HOME`: `$FERROS_HISTORY` when it is set and not empty, otherwise
/// `$HOME/.ferros_history`, or no history at all when neither is set.
#[must_use]
pub fn history_path(ferros_history: Option<OsString>, home: Option<OsString>) -> Option<PathBuf>
{
    match ferros_history {
        Some(path) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => home.map(|home| PathBuf::from(home).join(".ferros_history")),
    }
}

/// Whether `line` is blank or a `#` comment.
fn is_skipped(line: &str) -> bool
{
    let line = line.trim();
    line.is_empty() || line.starts_with('#')
}

/// Run one command line. Returns `None` for a line that is skipped.
fn run_line(ctx: &mut Ctx<'_>, line: &str) -> Option<Result<Flow, CommandError>>
{
    if is_skipped(line) {
        return None;
    }
    let line = line.trim();
    let (name, args) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
    Some(match commands::find(name) {
        Some(command) => command.run(ctx, args.trim()),
        None => Err(CommandError::new(format!("unknown command '{name}' (try 'help')"))),
    })
}

/// Read and run commands until `quit` or the end of input, then release the process.
///
/// Returns `true` when every command succeeded (and the process was released cleanly).
pub fn run<R: BufRead>(
    debugger: &mut Debugger,
    mut input: Input<R>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    interrupt: &AtomicBool,
    jobs: &mut dyn JobControl,
) -> bool
{
    let mut ok = true;
    loop {
        let line = match input.next_line(out) {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(error) => {
                let _ = writeln!(err, "error: reading commands: {error}");
                ok = false;
                break;
            }
        };
        let mut ctx = Ctx {
            debugger,
            out,
            interrupt,
            jobs: &mut *jobs,
        };
        let result = run_line(&mut ctx, &line);
        let _ = out.flush();
        match result {
            None | Some(Ok(Flow::Continue)) => {}
            Some(Ok(Flow::Quit)) => break,
            Some(Err(error)) => {
                ok = false;
                let _ = writeln!(err, "error: {error}");
                let _ = err.flush();
            }
        }
    }
    input.finish();
    match debugger.finish() {
        Ok(Some(line)) => {
            let _ = writeln!(out, "{line}");
        }
        Ok(None) => {}
        Err(error) => {
            ok = false;
            let _ = writeln!(err, "error: releasing the process: {error}");
        }
    }
    let _ = out.flush();
    let _ = err.flush();
    ok
}

#[cfg(test)]
mod tests;
