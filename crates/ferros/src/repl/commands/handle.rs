//! `handle [<signal> [stop | pass]]`: which signals stop the program.

use ferros_controller::Controller;
use ferros_protocol::ResponseData;
use ferros_protocol::payloads::{SignalAction, SignalRule, Signals};

use super::{CommandError, CommandResult, ReplCommand};
use crate::platform;
use crate::repl::Ctx;

/// The message for arguments the command does not take.
const USAGE: &str = "usage: handle [<signal> [stop | pass]]";

/// Parsed arguments of `handle`: the signal and what to make it do; without a signal, list
/// the ones passed on.
type HandleArgs = Option<(i32, Option<SignalAction>)>;

fn parse_args(args: &str) -> Result<HandleArgs, CommandError>
{
    let mut words = args.split_whitespace();
    let Some(signal) = words.next() else {
        return Ok(None);
    };
    let signal = platform::parse_signal(signal).map_err(CommandError::invalid)?;
    let action = match words.next() {
        None => None,
        Some("stop") => Some(SignalAction::Stop),
        Some("pass") => Some(SignalAction::Pass),
        Some(_) => return Err(CommandError::invalid(USAGE)),
    };
    if words.next().is_some() {
        return Err(CommandError::invalid(USAGE));
    }
    Ok(Some((signal, action)))
}

/// Run `handle` with `args` on `controller`; `ferros dap` answers its console with it too.
///
/// # Errors
///
/// Arguments the command does not take, or a controller that has ended.
pub fn handle(controller: &Controller, args: &str) -> Result<Signals, CommandError>
{
    let request = parse_args(args)?;
    if let Some((signal, Some(action))) = &request {
        controller.set_signal_pass(*signal, *action == SignalAction::Pass)?;
    }
    let passed = controller.passed_signals()?;
    let rule = |signal: i32| SignalRule {
        signal,
        name: platform::signal_name(signal).map(str::to_owned),
        action: if passed.contains(&signal) {
            SignalAction::Pass
        } else {
            SignalAction::Stop
        },
    };
    let signals = match request {
        Some((signal, _)) => vec![rule(signal)],
        None => passed.iter().copied().map(rule).collect(),
    };
    Ok(Signals { signals })
}

/// `handle [<signal> [stop | pass]]`: show or set what a signal does.
pub struct Handle;

impl ReplCommand for Handle
{
    fn names(&self) -> &'static [&'static str]
    {
        &["handle"]
    }

    fn summary(&self) -> &'static str
    {
        "choose which signals stop the program: handle [<signal> [stop | pass]]"
    }

    fn help(&self) -> &'static str
    {
        "handle [<signal> [stop | pass]]\n\nChoose what a signal the program gets does:\n  handle                list the \
         signals passed on without a stop\n  handle SIGCHLD        show what SIGCHLD does\n  handle SIGCHLD stop   stop at \
         it; 'continue' then passes it on\n  handle SIGUSR1 pass   pass it on without a stop\nA signal is a name, with or \
         without SIG, or a number. SIGCHLD, SIGURG and SIGWINCH are passed on by default; every other signal stops. The \
         program's own handler runs either way. The setting persists across relaunches."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        handle(ctx.controller(), args).map(ResponseData::Signals)
    }
}

#[cfg(all(test, not(windows)))]
mod tests
{
    use super::*;

    #[test]
    fn parses_handle_arguments()
    {
        const NAMES: &[&str] = &["SIGCHLD", "chld", "sigchld"];
        const BAD: &[&str] = &["SIGFOO", "SIG", "0", "32", "-1", "CHLD on", "CHLD stop pass"];
        let chld = platform::parse_signal("SIGCHLD").expect("SIGCHLD");
        assert_eq!(platform::signal_name(chld), Some("SIGCHLD"));
        assert_eq!(parse_args(""), Ok(None));
        for name in NAMES {
            assert_eq!(parse_args(name), Ok(Some((chld, None))), "{name}");
        }
        assert_eq!(parse_args("CHLD stop"), Ok(Some((chld, Some(SignalAction::Stop)))));
        assert_eq!(parse_args(" CHLD  pass "), Ok(Some((chld, Some(SignalAction::Pass)))));
        assert_eq!(parse_args(&chld.to_string()), Ok(Some((chld, None))));
        for bad in BAD {
            assert!(parse_args(bad).is_err(), "{bad}");
        }
    }
}
