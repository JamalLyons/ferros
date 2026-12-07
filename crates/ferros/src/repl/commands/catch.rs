//! Catchpoints: `catch [panic [on|off]]`.

use ferros_protocol::ResponseData;
use ferros_protocol::payloads::Catch as CatchData;

use super::{CommandError, CommandResult, ReplCommand};
use crate::repl::Ctx;

/// Parsed action for the `catch` command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatchAction
{
    Status,
    SetPanic(bool),
}

fn parse_args(args: &str) -> Result<CatchAction, CommandError>
{
    let tokens: Vec<&str> = args.split_whitespace().collect();
    match tokens.as_slice() {
        [] => Ok(CatchAction::Status),
        ["panic"] | ["panic", "on"] => Ok(CatchAction::SetPanic(true)),
        ["panic", "off"] => Ok(CatchAction::SetPanic(false)),
        _ => Err(CommandError::invalid("usage: catch [panic [on|off]]")),
    }
}

/// `catch [panic [on|off]]`: stop when the debuggee panics.
pub struct Catch;

impl ReplCommand for Catch
{
    fn names(&self) -> &'static [&'static str]
    {
        &["catch"]
    }

    fn summary(&self) -> &'static str
    {
        "stop on Rust panics: catch [panic [on|off]]"
    }

    fn help(&self) -> &'static str
    {
        "catch [panic [on|off]]\n\nControl stopping when the debuggee panics:\n  catch             show whether \
         break-on-panic is on or off\n  catch panic       stop when a Rust panic begins (alias: catch panic on)\n  \
         catch panic off   stop trapping panics (default)\nApplies to both uncaught panics and panics caught by \
         catch_unwind, and persists across relaunches."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let panic = match parse_args(args)? {
            CatchAction::Status => ctx.controller().break_on_panic()?,
            CatchAction::SetPanic(enabled) => {
                ctx.controller().set_break_on_panic(enabled)?;
                enabled
            }
        };
        Ok(ResponseData::Catch(CatchData { panic }))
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
        assert!(parse_args("off").is_err());
        assert!(parse_args("panic maybe").is_err());
        assert!(parse_args("throw").is_err());
    }
}
