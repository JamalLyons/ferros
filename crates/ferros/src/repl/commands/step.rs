//! Source and instruction stepping.

use ferros_controller::ResumeMode;
use ferros_protocol::ErrorCode;

use super::{CommandError, CommandResult, ReplCommand, no_args, run_resuming};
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
            fn resume_mode(&self, _ctx: &Ctx<'_>, args: &str) -> Option<Result<ResumeMode, CommandError>> {
                Some(no_args(self.names()[0], args).map(|()| ResumeMode::$method))
            }
        }
    };
}

source_command!(Next, StepOver, &["next", "n"], "advance one source line, over calls",
    "next (alias: n)\n\nAdvance one source line, stepping over calls. Other threads run while the selected thread runs over a call, and stay suspended otherwise. A user breakpoint or other stop of any thread ends the step.");
source_command!(Step, StepInto, &["step", "s"], "advance one source line, into calls",
    "step (alias: s)\n\nEnter calls with line information, stopping after the prologue. Skip calls without line information and calls into the Rust standard library (std, core, alloc). Other threads run only while a call is skipped.");
source_command!(Finish, StepOut, &["finish", "fin"], "run to the caller of the current frame",
    "finish (alias: fin)\n\nRun to the caller of the selected thread's current frame. Other threads run meanwhile. A user breakpoint or other stop of any thread ends the step.");
