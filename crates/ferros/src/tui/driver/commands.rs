//! The driver's half of the `:` command line: [`Cmd::RunCommand`](crate::tui::msg::Cmd::RunCommand)
//! (`docs/design/tui.md`, "Command line and Console").
//!
//! A line runs through the REPL's command registry ([`commands::find`]) on the driver
//! thread, with the request loop's [`OutputFormat::Rpc`]: a command writes nothing itself
//! and leaves the controller's events queued, so the driver's pump still turns them into
//! updates. Its answer is rendered with the REPL's plain-text renderer
//! ([`Debugger::text`](crate::repl::Debugger)), so every command prints exactly what the
//! REPL prints, and becomes one [`Update::Console`]. A failed line carries the REPL's
//! `error: <message>` and, when its error code has a remedy, the `hint: <remedy>` line.
//!
//! Exceptions, as in `ferros rpc`:
//!
//! - A command that lets the program run ([`ReplCommand::resume_mode`]) resumes and answers
//!   at once. Its stop arrives as an event: the panes get the snapshot, and the Console gets
//!   the REPL's stop lines ([`Serve::console_stop_text`]). So does one that leaves the
//!   program running from its [`run`](ReplCommand::run) (`start`).
//! - `interrupt` while the program runs interrupts it; its stop is reported the same way.
//!
//! Commands the TUI owns update the panes instead of printing: `frame N`, `up`, `down`
//! answer with [`Update::Frame`] (and [`Update::Watches`] when there are watches), `thread N` with a new snapshot, breakpoint edits with
//! [`Update::Breakpoints`], `watch` and `unwatch` (hardware watchpoints) with [`Update::Watchpoints`], `catch panic` with [`Update::BreakOnPanic`], and `detach`
//! releases the process and ends the TUI ([`Update::Released`]). `quit` never reaches the
//! driver: the UI thread quits at once.

use std::io;
use std::sync::atomic::AtomicBool;

use ferros_controller::{SessionState, Status, StopEvent};
use ferros_protocol::payloads::Quit;
use ferros_protocol::{ErrorCode, ResponseData, Stop};

use super::{Serve, edit_hint};
use crate::repl::commands::{self, CommandError, ReplCommand};
use crate::repl::jobs::NoJobControl;
use crate::repl::{self, Ctx, OutputFormat};
use crate::tui::msg::{ConsoleText, Update};

/// What running a command line did.
pub(super) enum Ran
{
    /// It answered with this payload.
    Answered(Box<ResponseData>),
    /// It let the program run (or interrupted it); the stop comes as an event.
    Resumed,
}

impl Serve
{
    /// Run one `:` line. Its Console entry is sent at once, so it comes before the stop a
    /// resume runs into; returns what the panes need, which the caller sends after pumping
    /// events. A blank line or a comment has neither.
    pub(super) fn run_command(&mut self, line: &str) -> Vec<Update>
    {
        let Some((name, args)) = repl::split_line(line) else {
            return Vec::new();
        };
        let mut console = ConsoleText {
            input: Some(line.trim().to_owned()),
            ..ConsoleText::default()
        };
        let Some(command) = commands::find(name) else {
            console.error = Some(format!("unknown command '{name}' (try 'help')"));
            console.hint = ErrorCode::UnknownCommand.remedy().map(str::to_owned);
            self.send(Update::Console(console));
            return Vec::new();
        };
        let canonical = command.names()[0];
        let before = self.debugger.controller.status().ok();
        let mut updates = Vec::new();
        match self.dispatch(command, args) {
            Ok(Ran::Resumed) => self.send(Update::Console(console)),
            Ok(Ran::Answered(data)) => {
                if !selects(canonical, args) {
                    console.output = self.debugger.text().render(canonical, args, &data);
                }
                self.send(Update::Console(console));
                if let ResponseData::Quit(quit) = *data
                    && self.released.is_some()
                {
                    updates.push(Update::Released(quit));
                    return updates;
                }
                updates.extend(self.after(canonical, args, before.as_ref()));
            }
            Err(error) => {
                console.error = Some(error.to_string());
                console.hint = error.0.remedy().map(str::to_owned);
                self.send(Update::Console(console));
                if let Some(quit) = self.released.clone() {
                    // A failed detach that still released the process ends the session.
                    updates.push(Update::Released(quit));
                }
            }
        }
        updates
    }

    /// Run `command` with `args` as `ferros rpc` does: resume without waiting for a command
    /// that lets the program run, interrupt a running program for `interrupt`, otherwise run
    /// it as the REPL does.
    pub(super) fn dispatch(&mut self, command: &dyn ReplCommand, args: &str) -> Result<Ran, CommandError>
    {
        let interrupt = AtomicBool::new(false);
        let mut jobs = NoJobControl;
        let (mut out, mut err) = (io::sink(), io::sink());
        let mut ctx = Ctx {
            debugger: &mut self.debugger,
            out: &mut out,
            err: &mut err,
            interrupt: &interrupt,
            jobs: &mut jobs,
            suspend: None,
            quit: false,
            format: OutputFormat::Rpc,
        };
        if command.names()[0] == "interrupt" && args.is_empty() && ctx.status()?.running {
            ctx.controller().interrupt()?;
            self.console_stop = true;
            return Ok(Ran::Resumed);
        }
        if let Some(mode) = command.resume_mode(&ctx, args) {
            let mode = mode?;
            ctx.controller()
                .resume(mode)
                .map_err(|error| CommandError::new(ErrorCode::NotStopped, edit_hint(error)))?;
            self.console_stop = true;
            return Ok(Ran::Resumed);
        }
        let result = command.run(&mut ctx, args);
        // `start` lets the program run from `run` (answering with the running status): its
        // stop comes as an event, as a resume's.
        if command.names()[0] == "start" && result.is_ok() {
            self.console_stop = true;
            return Ok(Ran::Resumed);
        }
        if ctx.quit {
            // `detach` released the process (even when it then failed): the session ends.
            self.released = Some(match &result {
                Ok(ResponseData::Quit(quit)) => quit.clone(),
                _ => Quit::from(None),
            });
        }
        result.map(|data| Ran::Answered(Box::new(data)))
    }

    /// What the panes need after `canonical` ran with `args` and succeeded. `before` is the
    /// status before it ran.
    fn after(&mut self, canonical: &str, args: &str, before: Option<&Status>) -> Vec<Update>
    {
        match canonical {
            "frame" | "up" | "down" if selects(canonical, args) => match self.debugger.controller.status() {
                Ok(status) => self.select_frame(status.selected_frame),
                Err(error) => vec![Update::Failed(format!("reading the status: {error}"))],
            },
            "thread" if selects(canonical, args) => {
                let event = self.debugger.controller.status().ok().and_then(|status| status.last_stop);
                vec![self.snapshot_update(event)]
            }
            "break" | "condition" | "delete" | "enable" | "disable" => vec![self.edited(Ok(()))],
            "watch" | "unwatch" => match self.debugger.controller.watchpoints() {
                Ok(watchpoints) => vec![Update::Watchpoints(watchpoints)],
                Err(error) => vec![Update::Message(format!("cannot read watchpoints: {error}"))],
            },
            "catch" if args.starts_with("panic") => match self.debugger.controller.break_on_panic() {
                Ok(enabled) => vec![Update::BreakOnPanic(enabled)],
                Err(error) => vec![Update::Message(format!("cannot read catch panic: {error}"))],
            },
            _ => self.new_stop(before).into_iter().collect(),
        }
    }

    /// A snapshot when the command left the program in another stop without publishing one
    /// (`run` after an exit relaunches it stopped at entry).
    fn new_stop(&mut self, before: Option<&Status>) -> Option<Update>
    {
        let after = self.debugger.controller.status().ok()?;
        let same = before.is_some_and(|before| (before.pid, before.stop_generation) == (after.pid, after.stop_generation));
        if same || after.state != SessionState::Stopped || after.running {
            return None;
        }
        Some(self.snapshot_update(after.last_stop))
    }

    /// The Console entry for `event` when a `:` line resumed into it: the REPL's stop lines.
    /// `None` when no `:` line is waiting for a stop.
    pub(super) fn console_stop_text(&mut self, event: &StopEvent) -> Option<Update>
    {
        if !std::mem::take(&mut self.console_stop) {
            return None;
        }
        let stop = self
            .debugger
            .stop(event)
            .unwrap_or_else(|_| Stop::from(event).with_signal_name(crate::platform::signal_name));
        // These lines have the stop's notices: the snapshot must not log them again.
        let _ = self.shown.new_lines(&stop.notices);
        let output = self.debugger.text().render("continue", "", &ResponseData::Stop(stop));
        Some(Update::Console(ConsoleText {
            input: None,
            output,
            error: None,
            hint: None,
        }))
    }
}

/// Whether `canonical` with `args` selects a frame or a thread: the TUI shows that in its
/// panes instead of printing it.
fn selects(canonical: &str, args: &str) -> bool
{
    match canonical {
        "up" | "down" => true,
        "frame" | "thread" => !args.is_empty(),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
