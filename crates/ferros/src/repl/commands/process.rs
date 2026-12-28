//! Process control: `run`, `start`, `continue`, `interrupt`, `kill`, `status`, `detach`, `quit`.

use ferros_core::backend::ProcessGroup;
use ferros_core::{BreakpointLocation, DetachMode, ProcessOwnership, ResolvedLocation, SessionState};
use ferros_controller::{Controller, ResumeMode};
use ferros_protocol::payloads::State;
use ferros_protocol::{ResponseData, Stop};
use ferros_protocol::payloads::{Quit as QuitData, QuitAction, Started};

use ferros_protocol::ErrorCode;

use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, no_args, run_resuming, run_resuming_structured};
use crate::repl::{Ctx, OutputFormat, Target};

/// `run`: start the program, or restart it after it exited.
pub struct Run;

impl ReplCommand for Run
{
    fn names(&self) -> &'static [&'static str]
    {
        &["run", "r"]
    }

    fn summary(&self) -> &'static str
    {
        "start the program from its entry stop; after it exited, relaunch it stopped at entry"
    }

    fn help(&self) -> &'static str
    {
        "run (alias: r)\n\nResume a just-launched program from its entry stop and wait for the next stop \
         (as 'continue' does). After the program exited or was killed, launch it again with the same \
         arguments and stop at its entry, with every file:line and function breakpoint resolved again \
         (address breakpoints are deleted, since addresses change between runs); then 'run' (or \
         'continue') starts it. An attached process cannot be restarted."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        if self.resume_mode(ctx, args).is_some() {
            return run_resuming(self, ctx, args);
        }
        let status = ctx.status()?;
        match status.state {
            SessionState::Stopped | SessionState::Running => {
                Err(CommandError::invalid("the program has already started (use 'continue')"))
            }
            SessionState::NotStarted | SessionState::Exited => {
                if !matches!(status.target, Some(Target::Launch(_))) {
                    return Err(CommandError::invalid("an attached process cannot be restarted"));
                }
                let pid = ctx.controller().relaunch()?;
                let pending: Vec<_> = ctx
                    .controller()
                    .breakpoints()?
                    .into_iter()
                    .filter(|breakpoint| breakpoint.pending.is_some())
                    .collect();
                let notices = ctx.debugger.process_notices();
                Ok(ResponseData::Launched(Started::new(pid, &pending).with_notices(notices)))
            }
        }
    }

    /// From the entry stop, a continue; otherwise `run` does not resume (it relaunches or
    /// fails), so `None`.
    fn resume_mode(&self, ctx: &Ctx<'_>, args: &str) -> Option<Result<ResumeMode, CommandError>>
    {
        if let Err(error) = no_args("run", args) {
            return Some(Err(error));
        }
        match ctx.status() {
            Ok(status) if status.state == SessionState::Stopped && status.at_entry && !status.running => {
                Some(Ok(ResumeMode::Continue))
            }
            Ok(_) => None,
            Err(error) => Some(Err(error)),
        }
    }
}

/// `start`: run the program to the first line of `main`, relaunching it after it exited.
pub struct Start;

/// The function [`Start`] and `ferros launch --stop-at-main` run to.
const MAIN: &str = "main";

impl ReplCommand for Start
{
    fn names(&self) -> &'static [&'static str]
    {
        &["start"]
    }

    fn summary(&self) -> &'static str
    {
        "run the program to the first line of main; after it exited, relaunch it first"
    }

    fn help(&self) -> &'static str
    {
        "start\n\nRun the program from its entry stop to the first line of its main function and stop there, \
         as 'break main' then 'continue' would, without keeping that breakpoint: it is deleted when the program \
         stops, wherever it stops (an earlier breakpoint, an exit). After the program exited or was killed, it is \
         launched again first, as 'run' does. When the program has no main function, it stays stopped at its \
         entry point and 'start' says so. A program already past its entry ('kill' it first) or an attached \
         process cannot be started again. 'ferros launch --stop-at-main' does this at launch."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("start", args)?;
        let status = ctx.status()?;
        match status.state {
            SessionState::Running => return Err(CommandError::invalid("the program is running")),
            SessionState::Stopped if !status.at_entry => {
                return Err(CommandError::invalid(
                    "the program has already started ('kill' it, then 'start' runs it again to main)",
                ));
            }
            SessionState::Stopped => {}
            SessionState::NotStarted | SessionState::Exited => {
                if !matches!(status.target, Some(Target::Launch(_))) {
                    return Err(CommandError::invalid("an attached process cannot be restarted"));
                }
                ctx.controller().relaunch()?;
            }
        }
        let location = main_location(ctx)?;
        if ctx.format == OutputFormat::Rpc {
            // As a resume is answered there: the session as it was, now running; the
            // stop follows as an event.
            let mut status = ctx.status_data()?;
            ctx.controller().run_to(location)?;
            status.state = State::Running;
            status.at_entry = false;
            return Ok(ResponseData::Status(status));
        }
        Ok(ResponseData::Stop(ctx.run_program_to(location)?))
    }
}

/// Run a program stopped at its entry to the first line of `main`, as [`Start`] does, and
/// wait for its stop (`ferros launch --stop-at-main`).
///
/// # Errors
///
/// [`no_main`] when the program has no `main` (it stays at its entry), or the error of
/// the run.
pub fn run_to_main(ctx: &mut Ctx<'_>) -> Result<Stop, CommandError>
{
    let location = main_location(ctx)?;
    ctx.run_program_to(location)
}

/// Where `main` is, or why the program stays at its entry: no loaded image has it.
fn main_location(ctx: &Ctx<'_>) -> Result<BreakpointLocation, CommandError>
{
    main_location_in(ctx.controller())
}

/// Where `main` is in `controller`'s stopped program, or [`no_main`].
pub fn main_location_in(controller: &Controller) -> Result<BreakpointLocation, CommandError>
{
    let location = BreakpointLocation::Function(MAIN.to_owned());
    match controller.resolve_location(location.clone()) {
        Ok(ResolvedLocation::Sites(sites)) if !sites.is_empty() => Ok(location),
        // No image has it. When none has debug info at all, a listing says so.
        Ok(_) => {
            let missing = controller.functions(Some(MAIN.to_owned()), 0, 0).err();
            Err(no_main(missing.map(|error| error.to_string()).as_deref()))
        }
        Err(error) => Err(no_main(Some(&error.to_string()))),
    }
}

/// The error for a program without a `main` to run to, with the lookup's `reason`.
fn no_main(reason: Option<&str>) -> CommandError
{
    let reason = reason.map_or_default(|reason| format!(" ({reason})"));
    CommandError::new(
        ErrorCode::SourceLookup,
        format!("no function 'main' to stop at{reason}; the program stays stopped at its entry point"),
    )
}

/// `continue`: resume and wait for the next stop.
pub struct Continue;

impl ReplCommand for Continue
{
    fn names(&self) -> &'static [&'static str]
    {
        &["continue", "c"]
    }

    fn summary(&self) -> &'static str
    {
        "resume the program and wait for it to stop (Ctrl-C interrupts it)"
    }

    fn help(&self) -> &'static str
    {
        "continue [--show <items>] [--delta] [--base <n>] [--view agent] [--full] (alias: c)\n\nResume every thread and wait for the next \
         stop, which is printed as one of:\n  \
         stopped: breakpoint <id> at <address> (thread <tid>), then '<function> at <file>:<line>' and the \
         source line when known\n  stopped: signal <number> (<name>) (thread <tid>)\n  \
         stopped: memory access fault: cannot access address <address>, from the code at <address> (thread <tid>)\n  \
         stopped: stack overflow: the thread used all of its stack ... (thread <tid>)\n  \
         stopped: interrupted\n  process exited with status <code>\n  process killed by signal <number> (<name>)\nA \
         signal the program stopped for is passed on to it, except SIGINT and SIGTSTP ('help handle': signals that \
         do not stop). Ctrl-C while the program \
         runs interrupts it and returns to the prompt; Ctrl-Z interrupts it, then suspends ferros.\n\n--show \
         <items> adds to the stop, as one record, any of: 'operands' (the stopped line's variables and paths with \
         their values), 'locals' (the selected frame's arguments and locals), 'bt' or 'bt:<n>' (at most n, default 8, \
         of the program's own frames, the rest counted by origin), comma-separated: 'continue --show \
         operands,locals,bt:4'. --delta reports only what changed since the cached base stop for this frame \
         ('base', 'changed', 'new', 'gone', 'same'), falling back to full locals on first stop, thread switch, \
         restart, base mismatch (--base <n>), missing CFA or --full. --view agent answers JSON with the compact \
         agent record: no null fields, 'at' as file:line, short type names, locals named on the line first, \
         desugared locals listed in 'hidden', and stop-qualified handles ('h': '7.1') that expand_value and print \
         take; --full keeps addresses, scopes, the pc and the thread in it and forces full locals in delta mode."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        run_resuming(self, ctx, args)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        run_resuming_structured(self, ctx, args)
    }

    fn resume_mode(&self, _ctx: &Ctx<'_>, args: &str) -> Option<Result<ResumeMode, CommandError>>
    {
        Some(no_args("continue", args).map(|()| ResumeMode::Continue))
    }
}

/// `interrupt`: stop a running program.
pub struct Interrupt;

impl ReplCommand for Interrupt
{
    fn names(&self) -> &'static [&'static str]
    {
        &["interrupt"]
    }

    fn summary(&self) -> &'static str
    {
        "stop the program (Ctrl-C does this while it runs)"
    }

    fn help(&self) -> &'static str
    {
        "interrupt\n\nAsk the program to stop. Commands only run while the program is stopped, so this does \
         nothing at the prompt; press Ctrl-C to interrupt a program running under 'continue'."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("interrupt", args)?;
        ctx.controller().interrupt()?;
        // Commands run only while the program is stopped, so the answer is its state.
        Ok(ResponseData::Status(ctx.status_data()?))
    }
}

/// `kill`: terminate the program.
pub struct Kill;

impl ReplCommand for Kill
{
    fn names(&self) -> &'static [&'static str]
    {
        &["kill"]
    }

    fn summary(&self) -> &'static str
    {
        "terminate the program ('run' launches it again)"
    }

    fn help(&self) -> &'static str
    {
        "kill\n\nTerminate the program with SIGKILL. 'run' launches a killed program again, with its \
         file:line and function breakpoints resolved again (address breakpoints are deleted)."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("kill", args)?;
        let event = ctx.controller().kill()?;
        // The kill drained the program's captured output; it precedes the banner.
        ctx.emit_queued_output();
        Ok(ResponseData::Stop(ctx.stop(&event)?))
    }
}

/// `status`: what the session is doing.
pub struct Status;

impl ReplCommand for Status
{
    fn names(&self) -> &'static [&'static str]
    {
        &["status"]
    }

    fn summary(&self) -> &'static str
    {
        "show whether the program is stopped or exited, and why"
    }

    fn help(&self) -> &'static str
    {
        "status\n\nPrint the session state: 'status: stopped (pid <pid>, thread <tid>)' followed by the last \
         stop, 'status: exited' followed by how it ended, or 'status: no process'."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("status", args)?;
        Ok(ResponseData::Status(ctx.status_data()?))
    }
}

/// `detach`: release the process, launched or attached, and end the session.
///
/// One policy on every surface (#669): the REPL, `--json`, `ferros rpc` and DAP's
/// `disconnect` with `terminateDebuggee: false` all release a launched program as well
/// as an attached one, and it keeps running. Leaving it stopped (`--suspended`, DAP's
/// `suspendDebuggee`) needs a program that survives ferros's exit stopped: an attached
/// one, or a launch in a session of its own ([`ProcessGroup::NewSession`], as DAP
/// launches). A CLI launch shares ferros's session, so once ferros exits the kernel
/// would send its orphaned, stopped group `SIGHUP` and end it; that is refused.
pub struct Detach;

impl ReplCommand for Detach
{
    fn names(&self) -> &'static [&'static str]
    {
        &["detach"]
    }

    fn summary(&self) -> &'static str
    {
        "release the process (launched or attached) and end the session ('--suspended' leaves it stopped)"
    }

    fn help(&self) -> &'static str
    {
        "detach [--suspended]\n\nRestore every breakpoint's original bytes, release the process and end \
         the session. The process keeps running, whether it was attached or launched ('quit' kills a \
         launched one instead). With --suspended it stays job-control stopped (state T) until \
         something sends it SIGCONT (for example 'kill -CONT <pid>'); a program launched by the CLI \
         shares ferros's session and would be ended by a hangup once ferros exits, so --suspended is \
         refused for it. A launched program whose output ferros captured (--json, rpc, \
         --capture-output) keeps writing after ferros exits: its output is read and discarded."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let mode = match args {
            "" => DetachMode::Resume,
            "--suspended" => DetachMode::LeaveSuspended,
            other => {
                return Err(CommandError::invalid(format!(
                    "'detach' takes no argument but '--suspended', not '{other}'"
                )));
            }
        };
        let status = ctx.status()?;
        let Some(pid) = status.pid else {
            return Err(CommandError::new(ErrorCode::NotAttached, "there is no process to detach"));
        };
        if mode == DetachMode::LeaveSuspended && !survives_stopped(&status) {
            return Err(CommandError::invalid(
                "'detach --suspended' cannot leave this launched program stopped: it shares ferros's session, \
                 so the hangup its stopped group gets when ferros exits would end it ('detach' lets it run on)",
            ));
        }
        if let Err(error) = ctx.controller().detach_with(mode) {
            // A cleanup error still released the process; the session then ends as at
            // `quit`. Any other error (`not_stopped` while it runs) leaves it attached.
            ctx.quit = ctx.status().is_ok_and(|status| status.pid.is_none());
            return Err(error.into());
        }
        ctx.quit = true;
        let action = match mode {
            DetachMode::Resume => QuitAction::Detached,
            DetachMode::LeaveSuspended => QuitAction::DetachedSuspended,
        };
        Ok(ResponseData::Quit(QuitData {
            action,
            pid: Some(pid.raw()),
        }))
    }
}

/// Whether the process stays stopped after ferros exits once detached with
/// [`DetachMode::LeaveSuspended`]: an attached one, or a launch in a session of its own.
fn survives_stopped(status: &ferros_controller::Status) -> bool
{
    match (status.ownership, &status.target) {
        (Some(ProcessOwnership::Attached), _) => true,
        (Some(ProcessOwnership::Launched), Some(Target::Launch(spec))) => {
            spec.process_group == Some(ProcessGroup::NewSession)
        }
        _ => false,
    }
}

/// `quit`: end the session.
pub struct Quit;

impl ReplCommand for Quit
{
    fn names(&self) -> &'static [&'static str]
    {
        &["quit", "q", "exit"]
    }

    fn summary(&self) -> &'static str
    {
        "end the session: kill a launched program, detach from an attached one"
    }

    fn help(&self) -> &'static str
    {
        "quit (aliases: q, exit)\n\nEnd the session. A launched program is killed; an attached process is \
         detached and keeps running. The end of input does the same."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("quit", args)?;
        ctx.quit = true;
        Ok(ResponseData::Quit(ctx.release()?))
    }
}
