//! Process control: `run`, `start`, `continue`, `interrupt`, `kill`, `status`, `detach`, `quit`.

use std::io::Write;
use std::sync::atomic::AtomicBool;

use ferros_core::backend::ProcessGroup;
use ferros_core::{BreakpointLocation, DetachMode, ProcessOwnership, SessionState};
use ferros_controller::ResumeMode;
use ferros_protocol::ResponseData;
use ferros_protocol::payloads::{Quit as QuitData, QuitAction, Started};

use ferros_protocol::ErrorCode;
use ferros_utils::warn;

use super::{CommandError, CommandResult, ReplCommand, no_args, run_resuming};
use crate::repl::jobs::JobControl;
use crate::repl::{Ctx, Debugger, OutputFormat, Target, job_error, report_failure, suspend_after};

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
                Ok(ResponseData::Launched(Started::new(pid, &pending)))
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

/// `start`: run the program to its `main` function and stop there, through a temporary
/// breakpoint removed at the next stop. `ferros launch --stop-at-main` runs it right after
/// the launch.
pub struct Start;

/// The function `start` runs the program to: the program's own `main` (a Rust binary's
/// `<crate>::main`, matched on its last path segment).
const MAIN: &str = "main";

impl ReplCommand for Start
{
    fn names(&self) -> &'static [&'static str]
    {
        &["start"]
    }

    fn summary(&self) -> &'static str
    {
        "run the program to the start of main and stop there (relaunches it after it exited)"
    }

    fn help(&self) -> &'static str
    {
        "start\n\nRun the program from its entry stop to the first line of its main function and stop \
         there, as 'break main' then 'continue' would, without leaving a breakpoint behind: the temporary \
         breakpoint is removed at the next stop, wherever that is (an earlier breakpoint, a signal, the \
         exit). After the program exited or was killed, launch it again first, as 'run' does. When the \
         program has no main function with debug information, it stays at its entry stop and 'start' \
         says so. 'ferros launch --stop-at-main' runs 'start' right after the launch. A program already \
         past its entry stop, or an attached process, cannot be started again."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("start", args)?;
        let status = ctx.status()?;
        match status.state {
            SessionState::Stopped if status.at_entry && !status.running => {}
            SessionState::Stopped | SessionState::Running => {
                return Err(CommandError::invalid(
                    "the program is already past its entry stop ('kill' it, then 'start' runs it again to main)",
                ));
            }
            SessionState::NotStarted | SessionState::Exited => {
                if !matches!(status.target, Some(Target::Launch(_))) {
                    return Err(CommandError::invalid("an attached process cannot be restarted"));
                }
                ctx.controller().relaunch()?;
            }
        }
        run_to_main(ctx)
    }
}

/// From the entry stop, run to [`MAIN`] through a temporary breakpoint and return the stop,
/// read while that breakpoint still exists so it names it and its source line. The
/// breakpoint is deleted after the stop, whichever stop it was.
fn run_to_main(ctx: &mut Ctx<'_>) -> CommandResult
{
    let no_main = |code: ErrorCode, reason: &str| {
        CommandError::new(
            code,
            format!("no main function to stop at ({reason}); the program is still stopped at its entry point"),
        )
    };
    let breakpoint = match ctx.controller().set_breakpoint(BreakpointLocation::Function(MAIN.to_owned())) {
        Ok(breakpoint) => breakpoint,
        Err(error) => {
            let error = CommandError::from(error);
            return Err(no_main(error.0.code, &error.0.message));
        }
    };
    if breakpoint.sites.is_empty() {
        let reason = breakpoint
            .pending
            .clone()
            .unwrap_or_else(|| format!("'{MAIN}' resolved to no address"));
        delete_temporary(ctx, &breakpoint);
        return Err(no_main(ErrorCode::SourceLookup, &reason));
    }
    let stopped = ctx.run_program(ResumeMode::Continue);
    // The TUI reads the stop again after this returns; keep what names the breakpoint.
    if stopped.is_ok()
        && let Ok(status) = ctx.status()
        && let Some(event) = status.last_stop
        && let Ok(details) = ctx.controller().stop_details(event)
    {
        ctx.debugger.keep_start_stop(status.stop_generation, details);
    }
    delete_temporary(ctx, &breakpoint);
    Ok(ResponseData::Stop(stopped?))
}

/// Delete `start`'s temporary breakpoint. A failure is logged: the stop it ran to stands.
fn delete_temporary(ctx: &Ctx<'_>, breakpoint: &ferros_core::LogicalBreakpoint)
{
    if let Err(error) = ctx.controller().delete_breakpoint(breakpoint.id) {
        warn!("could not delete the temporary breakpoint at main: {error}");
    }
}

/// `ferros launch --stop-at-main`: before the first command is read, run `start` from the
/// entry stop to `main` and print its stop as a typed `start` would be (text as
/// `format` says; a `start` response line in JSON). When the program has no `main` to stop
/// at, it stays at its entry stop and the reason is a warning on stderr in text (an
/// `error` line for `start` in JSON); the session goes on either way.
pub(crate) fn stop_at_main(
    debugger: &mut Debugger,
    out: &mut dyn Write,
    err: &mut dyn Write,
    interrupt: &AtomicBool,
    jobs: &mut dyn JobControl,
    format: OutputFormat,
)
{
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
    let result = Start.run(&mut ctx, "");
    let suspend = ctx.suspend.take();
    match (result, format) {
        (Ok(data), OutputFormat::Text) => {
            let _ = out.write_all(debugger.render_text("start", "", &data).as_bytes());
        }
        (Ok(data), OutputFormat::Json | OutputFormat::Rpc) => {
            let _ = crate::repl::json::write_response(out, "start", data);
        }
        (Err(error), OutputFormat::Text) => {
            let _ = writeln!(err, "warning: --stop-at-main: {error}");
            let _ = err.flush();
        }
        (Err(error), OutputFormat::Json | OutputFormat::Rpc) => {
            let _ = crate::repl::json::write_error(out, Some("start"), error.0);
        }
    }
    let _ = out.flush();
    let suspended = match (suspend, format) {
        (Some(Ok(true)), OutputFormat::Text) => suspend_after(out, jobs),
        (Some(Ok(true)), OutputFormat::Json | OutputFormat::Rpc) => jobs.suspend().map_err(|error| job_error(&error)),
        (Some(Err(error)), _) => Err(job_error(&error)),
        (Some(Ok(false)) | None, _) => Ok(()),
    };
    if let Err(error) = suspended {
        report_failure(format, out, err, Some("start"), error);
    }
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
        "continue (alias: c)\n\nResume every thread and wait for the next stop, which is printed as one of:\n  \
         stopped: breakpoint <id> at <address> (thread <tid>), then '<function> at <file>:<line>' and the \
         source line when known\n  stopped: signal <number> (thread <tid>)\n  \
         stopped: interrupted\n  process exited with status <code>\n  process killed by signal <number>\nA \
         signal the program stopped for is passed on to it, except SIGINT and SIGTSTP. Ctrl-C while the program \
         runs interrupts it and returns to the prompt; Ctrl-Z interrupts it, then suspends ferros."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        run_resuming(self, ctx, args)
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
        "kill\n\nTerminate the program with SIGKILL. Its breakpoints are forgotten. 'run' launches a killed \
         program again."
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
