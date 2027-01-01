//! Catchpoints: `catch`, `catch panic [on|off]`, `catch err [on|off|record]`, and the errors
//! `catch err record` kept (`catch err chains [N]`).

use ferros_controller::{Controller, ErrorCatchMode, MAX_ERROR_HITS, Notice};
use ferros_protocol::ResponseData;
use ferros_protocol::agent::AgentViewOptions;
use ferros_protocol::payloads::{Catch as CatchData, ErrorCatch, ErrorChains};

use super::{CommandError, CommandResult, ReplCommand, parse_number};
use crate::repl::Ctx;

const USAGE: &str = "usage: catch [panic [on|off]], catch err [on|off|record] or catch err chains [N]";

/// How many chains `catch err chains` shows without a number.
const DEFAULT_CHAINS: usize = 5;

/// Parsed action for the `catch` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatchAction
{
    Status,
    SetPanic(bool),
    SetErr(ErrorCatchMode),
    Chains(usize),
}

fn parse_args(args: &str) -> Result<CatchAction, CommandError>
{
    let tokens: Vec<&str> = args.split_whitespace().collect();
    match tokens.as_slice() {
        [] => Ok(CatchAction::Status),
        ["panic"] | ["panic", "on"] => Ok(CatchAction::SetPanic(true)),
        ["panic", "off"] => Ok(CatchAction::SetPanic(false)),
        ["err"] | ["err", "on"] => Ok(CatchAction::SetErr(ErrorCatchMode::Stop)),
        ["err", "off"] => Ok(CatchAction::SetErr(ErrorCatchMode::Off)),
        ["err", "record"] => Ok(CatchAction::SetErr(ErrorCatchMode::Record)),
        ["err", "chains"] => Ok(CatchAction::Chains(DEFAULT_CHAINS)),
        ["err", "chains", count] => match parse_number(count)? {
            0 => Err(CommandError::invalid("catch err chains: the number must be at least 1")),
            // There are never more than `MAX_ERROR_HITS`.
            count => Ok(CatchAction::Chains(usize::try_from(count).unwrap_or(MAX_ERROR_HITS))),
        },
        _ => Err(CommandError::invalid(USAGE)),
    }
}

/// Both settings, with what `catch err` does not see in this program when `about_errors`.
fn settings(controller: &Controller, about_errors: bool) -> Result<CatchData, CommandError>
{
    let panic = controller.break_on_panic()?;
    let mut status = controller.error_catch_status()?;
    let notices = if about_errors && status.mode != ErrorCatchMode::Off {
        // Only a recording can end, and `on` can have one from before.
        status.truncated &= status.mode == ErrorCatchMode::Record;
        Notice::for_error_catch(&status)
    } else {
        Vec::new()
    };
    Ok(CatchData {
        panic,
        err: Some(ErrorCatch::from(status.mode)),
        notices,
    })
}

/// The last `count` recorded chains.
fn error_chains(controller: &Controller, count: usize) -> Result<ErrorChains, CommandError>
{
    let (_, chains) = controller.error_chains(0, MAX_ERROR_HITS)?;
    // Read second: while the program runs, it then knows of every chain that was read.
    let status = controller.error_catch_status()?;
    let options = AgentViewOptions {
        full: false,
        base_dir: std::env::current_dir().ok().map(|dir| dir.display().to_string()),
    };
    Ok(ErrorChains::new(&status, &chains, count, &options))
}

/// `catch [panic [on|off]]`, `catch err [on|off|record]`, `catch err chains [N]`: stop when the
/// program panics, and stop at or record the errors it passes up with `?`.
pub struct Catch;

impl ReplCommand for Catch
{
    fn names(&self) -> &'static [&'static str]
    {
        &["catch"]
    }

    fn summary(&self) -> &'static str
    {
        "stop on panics, or on errors passed up with ?: catch [panic [on|off]], catch err [on|off|record]"
    }

    fn help(&self) -> &'static str
    {
        "catch [panic [on|off]]\ncatch err [on|off|record]\ncatch err chains [N]\n\nStop when the program panics, or where \
         it passes an error up with `?`. The two settings do not depend on each other.\n  catch               show both \
         settings\n  catch panic         stop when a Rust panic begins (alias: catch panic on)\n  catch panic off     stop \
         trapping panics (default)\n  catch err           stop at each `?` that passes an error up (alias: catch err on)\n  \
         catch err record    do not stop, but keep each error and the functions it went through\n  catch err off       do \
         neither (default); what was recorded stays\n  catch err chains    show the last 5 recorded chains; with N, the \
         last N\n\n`catch panic` applies to both uncaught panics and panics caught by catch_unwind. Both settings persist \
         across relaunches.\n\nA `catch err` stop shows the error and selects your innermost function: the one with the `?`, \
         or whose call failed inside a library. It stops at every `?` on the way up, also for an error that is handled \
         later.\n\nA chain is one error on its way up, from the first `?` outwards; the newest chain comes last. It shows \
         only what the code proves: after a `match` or in optimized code the error goes on as a new chain, so the first \
         function shown need not be where the error began. Each launch starts a new recording. Chains can be read until \
         then, also after the program has exited. At most 256 errors are recorded in a run.\n\nNot seen:\n  an error \
         returned without `?`, as with `return Err(..)`, a `match` that returns it, or as the last expression\n  `?` on an \
         `Option`, and `?` in a function that does not return a `Result`\n  a `?` that the compiler removed in an optimized \
         build\n  a `?` in code without debug information, as in Cargo's release profile by default"
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let controller = ctx.controller();
        let about_errors = match parse_args(args)? {
            CatchAction::Chains(count) => return error_chains(controller, count).map(ResponseData::ErrorChains),
            CatchAction::Status => true,
            CatchAction::SetPanic(enabled) => {
                controller.set_break_on_panic(enabled)?;
                false
            }
            CatchAction::SetErr(mode) => {
                controller.set_error_catch(mode)?;
                true
            }
        };
        settings(controller, about_errors).map(ResponseData::Catch)
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn parses_catch_arguments()
    {
        assert_eq!(parse_args(""), Ok(CatchAction::Status));
        assert_eq!(parse_args("panic"), Ok(CatchAction::SetPanic(true)));
        assert_eq!(parse_args("panic on"), Ok(CatchAction::SetPanic(true)));
        assert_eq!(parse_args("panic   off"), Ok(CatchAction::SetPanic(false)));
        assert_eq!(parse_args("err"), Ok(CatchAction::SetErr(ErrorCatchMode::Stop)));
        assert_eq!(parse_args("err on"), Ok(CatchAction::SetErr(ErrorCatchMode::Stop)));
        assert_eq!(parse_args("err  record"), Ok(CatchAction::SetErr(ErrorCatchMode::Record)));
        assert_eq!(parse_args("err off"), Ok(CatchAction::SetErr(ErrorCatchMode::Off)));
        assert_eq!(parse_args("err chains"), Ok(CatchAction::Chains(DEFAULT_CHAINS)));
        assert_eq!(parse_args("err chains 1000"), Ok(CatchAction::Chains(1000)));
        for bad in [
            "off",
            "panic maybe",
            "panic record",
            "throw",
            "err stop",
            "err On",
            "err on off",
            "err chains 0",
            "err chains all",
            "err chains 1 2",
            "chains",
            "error",
        ] {
            let error = parse_args(bad).expect_err(bad);
            assert_eq!(error.0.code, ferros_protocol::ErrorCode::InvalidArgument, "{bad}");
        }
    }
}
