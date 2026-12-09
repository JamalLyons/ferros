//! Stack: `backtrace`.

use ferros_protocol::params::BacktraceParams;
use ferros_protocol::payloads::Backtrace as BacktraceData;
use ferros_protocol::{Frame, ResponseData};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, parse_number};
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
        let limit = if args.is_empty() { None } else { Some(parse_number(args)?) };
        backtrace(ctx, limit)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        backtrace(ctx, decode::<BacktraceParams>("backtrace", args)?.limit)
    }
}

/// At most `limit` frames (default [`DEFAULT_FRAMES`]) of the selected thread.
fn backtrace(ctx: &mut Ctx<'_>, limit: Option<u64>) -> CommandResult
{
    let limit = match limit {
        None => DEFAULT_FRAMES,
        Some(limit) => usize::try_from(limit)
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| CommandError::invalid("the frame count must be at least 1"))?,
    };
    let (frames, selected) = ctx.controller().backtrace(limit)?;
    // An empty stack still names its thread when one is selected.
    let thread = match frames.first() {
        Some(frame) => Some(frame.thread),
        None => ctx.status()?.selected_thread,
    };
    Ok(ResponseData::Backtrace(BacktraceData {
        thread_id: thread.map_or(0, ferros_core::ThreadId::raw),
        frames: frames.iter().map(|frame| Frame::new(frame, frame.index == selected)).collect(),
    }))
}
