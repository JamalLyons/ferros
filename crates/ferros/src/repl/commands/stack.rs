//! Stack: `backtrace [n] [--user] | --async [task_id]`.

use ferros_protocol::params::BacktraceParams;
use ferros_protocol::payloads::{Backtrace as BacktraceData, HiddenFrames};
use ferros_protocol::{AsyncBacktrace, Frame, FrameOrigin, ResponseData};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, parse_number};
use crate::repl::Ctx;

/// Frames printed when no limit is given.
const DEFAULT_FRAMES: usize = 256;

/// `backtrace [n] [--user] | --async [task_id]`: the selected thread's stack, or an async
/// task's logical call chain.
pub struct Backtrace;

impl ReplCommand for Backtrace
{
    fn names(&self) -> &'static [&'static str]
    {
        &["backtrace", "bt"]
    }

    fn summary(&self) -> &'static str
    {
        "show the stack (or async call chain): backtrace [n] [--user] | --async [task_id]"
    }

    fn help(&self) -> &'static str
    {
        "backtrace [n] [--user] | --async [task_id] (alias: bt)\n\nPrint the selected thread's frames, innermost first, at most n (default 256), one per \
         line as '#<index> <pc> in <function> at <file>:<line>'. The selected frame has '*' after its address. A caller's \
         pc is its return address; its line is the call site. Functions inlined into a frame are listed before it and \
         marked '[inlined]'. A frame whose code has no debug info is named from its image's symbol table (the nearest \
         symbol before its pc) and printed with no location; a frame with neither prints '??'.\n\n'--user' prints only the \
         program's own frames, each with its index in the full stack (so 'frame <index>' selects it), then one line \
         counting the frames it left out by origin (std, dependency, unknown). n still bounds the frames read.\n\nWhen \
         an async task is \
         selected with 'task <id>', 'backtrace' prints that task's await frames. 'backtrace --async [task_id]' prints the \
         logical async call chain of the named task, the selected task, or the task currently running on the selected thread."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        const USAGE: &str = "usage: backtrace [n] [--user] | --async [task_id]";
        let parts: Vec<&str> = args.split_whitespace().collect();
        match parts.as_slice() {
            ["--async"] => return async_backtrace(ctx, None),
            ["--async", id] => return async_backtrace(ctx, Some(parse_number(id)?)),
            _ => {}
        }
        let mut params = BacktraceParams::default();
        for part in parts {
            match part {
                "--user" if params.origin.is_none() => params.origin = Some(FrameOrigin::User),
                limit if !limit.starts_with('-') && params.limit.is_none() => params.limit = Some(parse_number(limit)?),
                _ => return Err(CommandError::invalid(USAGE)),
            }
        }
        backtrace(ctx, params)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        backtrace(ctx, decode::<BacktraceParams>("backtrace", args)?)
    }
}

/// At most `limit` frames (default [`DEFAULT_FRAMES`]) of the selected async task or OS
/// thread; with `origin`, only that origin's frames, the rest counted in `hidden`.
fn backtrace(ctx: &mut Ctx<'_>, params: BacktraceParams) -> CommandResult
{
    let limit = match params.limit {
        None => DEFAULT_FRAMES,
        Some(limit) => usize::try_from(limit)
            .ok()
            .filter(|&n| n > 0)
            .ok_or_else(|| CommandError::invalid("the frame count must be at least 1"))?,
    };
    let status = ctx.status()?;
    if let Some(selected) = ctx.debugger.selected_task(status.stop_generation) {
        if params.origin.is_some() {
            return Err(CommandError::invalid(
                "an origin filter ('--user') applies to a thread's stack, not an async task's await frames",
            ));
        }
        let frames = &selected.frames[..selected.frames.len().min(limit)];
        return Ok(ResponseData::AsyncBacktrace(AsyncBacktrace::new(selected.task_id, frames)));
    }
    let (frames, selected) = ctx.controller().backtrace(limit)?;
    // An empty stack still names its thread when one is selected.
    let thread = match frames.first() {
        Some(frame) => Some(frame.thread),
        None => status.selected_thread,
    };
    let frames = frames.iter().map(|frame| Frame::new(frame, frame.index == selected));
    let (frames, hidden) = match params.origin {
        None => (frames.collect(), None),
        Some(origin) => {
            let mut hidden = HiddenFrames::default();
            let shown = frames
                .filter(|frame| {
                    let keep = frame.origin == origin;
                    if !keep {
                        hidden.add(&frame.origin);
                    }
                    keep
                })
                .collect();
            (shown, Some(hidden))
        }
    };
    Ok(ResponseData::Backtrace(BacktraceData {
        thread_id: thread.map_or(0, ferros_core::ThreadId::raw),
        frames,
        stop: Some(status.stop_generation),
        hidden,
    }))
}

/// The logical async call chain for `task_id`, the selected async task, or the task
/// running on the selected OS thread.
fn async_backtrace(ctx: &mut Ctx<'_>, task_id: Option<u64>) -> CommandResult
{
    if let Some(task_id) = task_id {
        let frames = ctx.controller().async_backtrace(task_id)?;
        return Ok(ResponseData::AsyncBacktrace(AsyncBacktrace::new(task_id, &frames)));
    }
    let status = ctx.status()?;
    if let Some(selected) = ctx.debugger.selected_task(status.stop_generation) {
        return Ok(ResponseData::AsyncBacktrace(AsyncBacktrace::new(
            selected.task_id,
            &selected.frames,
        )));
    }
    let tasks = ctx.controller().async_tasks()?;
    let running = status
        .selected_thread
        .and_then(|thread| tasks.tasks.iter().find(|task| task.thread == Some(thread)));
    let Some(task) = running else {
        if tasks.tasks.is_empty()
            && let Some(diagnostic) = tasks.diagnostic
        {
            return Err(CommandError::invalid(diagnostic));
        }
        return Err(CommandError::invalid(
            "no async task is running on the selected thread (use 'tasks' and 'task <id>' or 'bt --async <id>')",
        ));
    };
    let frames = ctx.controller().async_backtrace(task.id)?;
    Ok(ResponseData::AsyncBacktrace(AsyncBacktrace::new(task.id, &frames)))
}
