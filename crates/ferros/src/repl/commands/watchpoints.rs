//! Hardware watchpoints: `watch`, `unwatch`, `watchpoints`.

use ferros_controller::{WatchAccess, WatchpointId};
use ferros_core::values::Path;
use ferros_protocol::params::{WatchParams, WatchpointIdParams};
use ferros_protocol::{ResponseData, Watchpoint, WatchpointDeleted, WatchpointsList};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, no_args, parse_number};
use crate::repl::Ctx;

const WATCH_USAGE: &str = "usage: watch <path> [read | write | access]";

/// Split `watch`'s arguments into the path and the access word at its end, if any.
fn parse_watch_args(args: &str) -> Result<(Path, WatchAccess), CommandError>
{
    let args = args.trim();
    if args.is_empty() {
        return Err(CommandError::invalid(WATCH_USAGE));
    }
    let (path, access) = match args.rsplit_once(char::is_whitespace) {
        Some((path, word)) => match word.parse::<WatchAccess>() {
            Ok(access) => (path.trim(), access),
            Err(_) => (args, WatchAccess::Write),
        },
        None => (args, WatchAccess::Write),
    };
    if path.is_empty() {
        return Err(CommandError::invalid(WATCH_USAGE));
    }
    let parsed = Path::parse(path).map_err(|error| CommandError::invalid(format!("invalid path '{path}': {error}")))?;
    Ok((parsed, access))
}

fn watch(ctx: &mut Ctx<'_>, path: Path, access: WatchAccess) -> CommandResult
{
    let watchpoint = ctx.controller().set_watchpoint(path, access)?;
    Ok(ResponseData::Watchpoint(Watchpoint::from(&watchpoint)))
}

/// `watch <path> [read|write|access]`: stop when a value is read or written.
pub struct Watch;

impl ReplCommand for Watch
{
    fn names(&self) -> &'static [&'static str]
    {
        &["watch"]
    }

    fn summary(&self) -> &'static str
    {
        "stop when a value is accessed: watch <path> [read | write | access]"
    }

    fn help(&self) -> &'static str
    {
        "watch <path> [read | write | access]\n\nSet a hardware watchpoint on the value <path> selects (a print path: \
         a local, argument or static, then .field, [index] and *deref), in the selected frame. The program stops \
         right after an instruction writes it (write, the default), reads it (read), or does either (access). The \
         stop prints 'stopped: watchpoint <id>: <path>' with the old and new value, the function and file:line \
         after the access. The value must be in memory, 1 to 8 bytes, and not cross an 8-byte boundary; the \
         hardware has a few slots (4 on Apple silicon), and asking for more is an error. A watchpoint watches the \
         memory, not the variable: it stays when the variable goes out of scope. Watchpoints end with the process. \
         Prints 'watchpoint <id>: <path> (<len> bytes at <address>, <access>)'."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let (path, access) = parse_watch_args(args)?;
        watch(ctx, path, access)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        let params: WatchParams = decode("watch", args)?;
        let access = match params.access.as_deref() {
            Some(word) => word.parse::<WatchAccess>().map_err(CommandError::invalid)?,
            None => WatchAccess::Write,
        };
        let path = Path::parse(&params.path)
            .map_err(|error| CommandError::invalid(format!("invalid path '{}': {error}", params.path)))?;
        watch(ctx, path, access)
    }
}

fn unwatch(ctx: &mut Ctx<'_>, id: u64) -> CommandResult
{
    ctx.controller().delete_watchpoint(WatchpointId::new(id))?;
    Ok(ResponseData::WatchpointDeleted(WatchpointDeleted { id }))
}

/// `unwatch <id>`: delete a watchpoint.
pub struct Unwatch;

impl ReplCommand for Unwatch
{
    fn names(&self) -> &'static [&'static str]
    {
        &["unwatch"]
    }

    fn summary(&self) -> &'static str
    {
        "delete a watchpoint: unwatch <id>"
    }

    fn help(&self) -> &'static str
    {
        "unwatch <id>\n\nDelete the watchpoint with this id (see 'watchpoints') and free its hardware slot."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        if args.is_empty() {
            return Err(CommandError::invalid("usage: unwatch <id>"));
        }
        unwatch(ctx, parse_number(args)?)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        unwatch(ctx, decode::<WatchpointIdParams>("unwatch", args)?.id)
    }
}

/// `watchpoints`: list the watchpoints.
pub struct Watchpoints;

impl ReplCommand for Watchpoints
{
    fn names(&self) -> &'static [&'static str]
    {
        &["watchpoints"]
    }

    fn summary(&self) -> &'static str
    {
        "list the watchpoints with their hit counts"
    }

    fn help(&self) -> &'static str
    {
        "watchpoints\n\nList every watchpoint as '<id> <path> <access> <len> bytes at <address> hits=<count>'. Prints \
         'no watchpoints' when there are none."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("watchpoints", args)?;
        let watchpoints = ctx.controller().watchpoints()?;
        Ok(ResponseData::WatchpointsList(WatchpointsList {
            watchpoints: watchpoints.iter().map(Watchpoint::from).collect(),
        }))
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn watch_arguments_take_an_optional_access_word()
    {
        let (path, access) = parse_watch_args("counter").expect("path");
        assert_eq!((path.to_string(), access), ("counter".to_owned(), WatchAccess::Write));
        let (path, access) = parse_watch_args("point.x read").expect("path and access");
        assert_eq!((path.to_string(), access), ("point.x".to_owned(), WatchAccess::Read));
        let (_, access) = parse_watch_args("v[1] access").expect("access");
        assert_eq!(access, WatchAccess::ReadWrite);
        assert!(parse_watch_args("").is_err());
        assert!(parse_watch_args("read").is_ok_and(|(path, _)| path.to_string() == "read"));
    }
}
