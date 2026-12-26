//! Source and instruction stepping, and the step filter.

use ferros_controller::ResumeMode;
use ferros_protocol::payloads::StepFilter as StepFilterData;
use ferros_protocol::{ErrorCode, ResponseData};

use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, no_args, run_resuming, run_resuming_structured};
use crate::repl::Ctx;

/// `stepi`: execute one instruction of the selected thread.
pub struct StepInstruction;

impl ReplCommand for StepInstruction
{
    fn names(&self) -> &'static [&'static str]
    {
        &["stepi", "si"]
    }

    fn summary(&self) -> &'static str
    {
        "execute one instruction of the selected thread"
    }

    fn help(&self) -> &'static str
    {
        "stepi (alias: si)\n\nExecute one instruction of the selected thread while the other threads stay \
         suspended, then print the stop: 'stopped: step at <pc> (thread <tid>)', or another stop that \
         happened first."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        run_resuming(self, ctx, args)
    }

    fn resume_mode(&self, ctx: &Ctx<'_>, args: &str) -> Option<Result<ResumeMode, CommandError>>
    {
        Some(no_args("stepi", args).and_then(|()| {
            let thread = ctx
                .status()?
                .selected_thread
                .ok_or_else(|| CommandError::new(ErrorCode::NoThreadSelected, "no thread is selected"))?;
            Ok(ResumeMode::StepInstruction(thread))
        }))
    }
}


/// `next`: advance over calls.
pub struct Next;
/// `step`: advance into calls with debug information.
pub struct Step;
/// `finish`: return to the caller.
pub struct Finish;

macro_rules! source_command {
    ($command:ident, $method:ident, $names:expr, $summary:literal, $help:literal) => {
        impl ReplCommand for $command {
            fn names(&self) -> &'static [&'static str] { $names }
            fn summary(&self) -> &'static str { $summary }
            fn help(&self) -> &'static str { $help }
            fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult {
                run_resuming(self, ctx, args)
            }
            fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult {
                run_resuming_structured(self, ctx, args)
            }
            fn resume_mode(&self, _ctx: &Ctx<'_>, args: &str) -> Option<Result<ResumeMode, CommandError>> {
                Some(no_args(self.names()[0], args).map(|()| ResumeMode::$method))
            }
        }
    };
}

source_command!(Next, StepOver, &["next", "n"], "advance one source line, over calls",
    "next [--show <items>] [--delta] [--base <n>] [--view agent] [--full] (alias: n)\n\nAdvance one source line, stepping over calls. Other threads run while the selected thread runs over a call, and stay suspended otherwise. A user breakpoint or other stop of any thread ends the step. --show, --delta, --base, --view and --full work as for 'continue'.");
source_command!(Step, StepInto, &["step", "s"], "advance one source line, into calls",
    "step [--show <items>] [--delta] [--base <n>] [--view agent] [--full] (alias: s)\n\nEnter calls with line information, stopping after the prologue. Skip calls without line information and calls the step filter skips: the Rust standard library (std, core, alloc) by default; see 'help step-filter'. Other threads run only while a call is skipped. --show, --delta, --base, --view and --full work as for 'continue'.");
source_command!(Finish, StepOut, &["finish", "fin"], "run to the caller of the selected frame",
    "finish [--show <items>] [--delta] [--base <n>] [--view agent] [--full] (alias: fin)\n\nRun until the selected frame returns to its caller: the innermost frame, or the one 'frame', 'up' or 'down' selected. Other threads run meanwhile. A user breakpoint or other stop of any thread ends the step. --show, --delta, --base, --view and --full work as for 'continue'.");

/// `step-filter [off | std | deps]`: which callees `step` runs over.
pub struct StepFilter;

/// Parse `step-filter`'s argument: `None` to print the level, or the level to set.
fn parse_step_filter(args: &str) -> Result<Option<ferros_controller::StepFilter>, CommandError>
{
    match args.split_whitespace().collect::<Vec<_>>().as_slice() {
        [] => Ok(None),
        [level] => level.parse().map(Some).map_err(CommandError::invalid),
        _ => Err(CommandError::invalid("usage: step-filter [off | std | deps]")),
    }
}

impl ReplCommand for StepFilter
{
    fn names(&self) -> &'static [&'static str]
    {
        &["step-filter"]
    }

    fn summary(&self) -> &'static str
    {
        "choose which calls step runs over: step-filter [off | std | deps]"
    }

    fn help(&self) -> &'static str
    {
        "step-filter [off | std | deps]\n\nChoose which calls 'step' runs over instead of entering:\n  step-filter        \
         print the current level\n  step-filter off    enter every call with line information\n  step-filter std    \
         run over the Rust standard library: std, core, alloc (default)\n  step-filter deps   run over the standard \
         library and dependencies (registry and git crates)\nA breakpoint inside a skipped call still stops the step, \
         and so does a closure of the current function that it calls. 'stepi' is never filtered. The level persists across \
         relaunches."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let level = match parse_step_filter(args)? {
            Some(level) => {
                ctx.controller().set_step_filter(level)?;
                level
            }
            None => ctx.controller().step_filter()?,
        };
        Ok(ResponseData::StepFilter(StepFilterData { step_filter: level.into() }))
    }
}

#[cfg(test)]
mod tests
{
    use ferros_controller::StepFilter as Level;

    use super::*;

    #[test]
    fn parses_step_filter_arguments()
    {
        assert_eq!(parse_step_filter(""), Ok(None));
        assert_eq!(parse_step_filter("off"), Ok(Some(Level::Off)));
        assert_eq!(parse_step_filter(" std "), Ok(Some(Level::Std)));
        assert_eq!(parse_step_filter("deps"), Ok(Some(Level::Deps)));
        assert!(parse_step_filter("all").is_err());
        assert!(parse_step_filter("std deps").is_err());
    }
}
