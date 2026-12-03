//! Stack: `backtrace`.

use ferros_protocol::payloads::Backtrace as BacktraceData;
use ferros_protocol::{Frame, ResponseData};

use super::{CommandError, CommandResult, ReplCommand, parse_number};
use crate::repl::Ctx;

/// Frames printed when no limit is given.
const DEFAULT_FRAMES: usize = 256;

/// `backtrace [n]`: the selected thread's stack.
pub struct Backtrace;

impl ReplCommand for Backtrace
{
    fn names(&self) -> &'static [&'static str]
    {
        &["backtrace", "bt"]
    }

    fn summary(&self) -> &'static str
    {
        "show the selected thread's stack: backtrace [n]"
    }

    fn help(&self) -> &'static str
    {
        "backtrace [n] (alias: bt)\n\nPrint the selected thread's frames, innermost first, at most n (default 256), one per \
         line as '#<index> <pc> in <function> at <file>:<line>'. The selected frame has '*' after its address. A caller's \
         pc is its return address; its line is the call site. Functions inlined into a frame are listed before it and \
         marked '[inlined]'. A frame whose code has no debug info is named from its image's symbol table (the nearest \
         symbol before its pc) and printed with no location; a frame with neither prints '??'."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let limit = if args.is_empty() {
            DEFAULT_FRAMES
        } else {
            usize::try_from(parse_number(args)?)
                .ok()
                .filter(|&n| n > 0)
                .ok_or_else(|| CommandError::invalid("the frame count must be at least 1"))?
        };
        let (frames, selected) = ctx.controller().backtrace(limit)?;
        // An empty stack still names its thread when one is selected.
        let thread = match frames.first() {
            Some(frame) => Some(frame.thread),
            None => ctx.status()?.selected_thread,
        };
        Ok(ResponseData::Backtrace(BacktraceData {
            thread_id: thread.map_or(0, |thread| thread.raw()),
            frames: frames.iter().map(|frame| Frame::new(frame, frame.index == selected)).collect(),
        }))
    }
}
