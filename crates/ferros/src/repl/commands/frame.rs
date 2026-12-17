//! Frame selection: `frame`, `up`, `down`.

use ferros_core::{DebuggerError, StackFrame};
use ferros_protocol::payloads::FrameSelected;
use ferros_protocol::{AsyncBacktrace, AsyncFrame, ErrorCode, Frame as FrameObject, ResponseData};

use super::{CommandError, CommandResult, ReplCommand, parse_number};
use crate::repl::Ctx;

/// `frame [n]`: print the selected frame, or select frame `n`.
pub struct Frame;

/// `up [n]`: select an older frame.
pub struct Up;

/// `down [n]`: select a newer frame.
pub struct Down;

impl ReplCommand for Frame
{
    fn names(&self) -> &'static [&'static str]
    {
        &["frame", "f"]
    }

    fn summary(&self) -> &'static str
    {
        "show or select a stack frame: frame [n]"
    }

    fn help(&self) -> &'static str
    {
        "frame [n] (alias: f)\n\nWith no argument, print the selected frame. With n, select that frame (0 is the innermost; inline \
         frames count, as in 'backtrace') and print it. The line matches one 'backtrace' line, including the '*' that marks \
         the selected frame. A stop selects the frame of the function its banner names: frame 0, or the frame behind \
         the callees inlined in front of it at the pc. Continue, a step, and 'thread' return the selection to frame 0."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let status = ctx.status()?;
        if ctx.debugger.selected_task(status.stop_generation).is_some() {
            if args.is_empty() {
                return print_selected_async(ctx, status.stop_generation);
            }
            let index = parse_index(args)?;
            return select_async_frame(ctx, status.stop_generation, index);
        }
        if args.is_empty() {
            return print_selected(ctx);
        }
        let index = parse_index(args)?;
        Ok(selected(&ctx.controller().select_frame(index)?))
    }
}

impl ReplCommand for Up
{
    fn names(&self) -> &'static [&'static str]
    {
        &["up"]
    }

    fn summary(&self) -> &'static str
    {
        "select an older frame: up [n]"
    }

    fn help(&self) -> &'static str
    {
        "up [n]\n\nSelect the frame n callers out from the selected one (default 1) and print it. An n that would pass the \
         oldest frame is an error and leaves the selection unchanged."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        move_frame(ctx, Direction::Up, parse_steps(args)?)
    }
}

impl ReplCommand for Down
{
    fn names(&self) -> &'static [&'static str]
    {
        &["down"]
    }

    fn summary(&self) -> &'static str
    {
        "select a newer frame: down [n]"
    }

    fn help(&self) -> &'static str
    {
        "down [n]\n\nSelect the frame n calls in from the selected one (default 1) and print it. An n that would pass the \
         newest frame (frame 0) is an error and leaves the selection unchanged."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        move_frame(ctx, Direction::Down, parse_steps(args)?)
    }
}

#[derive(Clone, Copy)]
enum Direction
{
    Up,
    Down,
}

fn move_frame(ctx: &mut Ctx<'_>, direction: Direction, count: usize) -> CommandResult
{
    let status = ctx.status()?;
    if let Some(task) = ctx.debugger.selected_task_mut(status.stop_generation) {
        if task.frames.is_empty() {
            return Err(CommandError::invalid(format!("task {} has no async frames", task.task_id)));
        }
        let target = match direction {
            Direction::Up => match task.frame_index.checked_add(count) {
                Some(target) if target < task.frames.len() => target,
                _ => return Err(CommandError::invalid("already at the oldest frame")),
            },
            Direction::Down => match task.frame_index.checked_sub(count) {
                Some(target) => target,
                None => return Err(CommandError::invalid("already at the newest frame")),
            },
        };
        task.frame_index = target;
        let frame = AsyncFrame::new(target, &task.frames[target]);
        return Ok(ResponseData::AsyncBacktrace(AsyncBacktrace {
            task_id: task.task_id,
            frames: vec![frame],
        }));
    }
    let current = status.selected_frame;
    let target = match direction {
        Direction::Up => match current.checked_add(count) {
            Some(target) => target,
            None => return end_of_stack_if_stopped(ctx, "already at the oldest frame"),
        },
        Direction::Down => match current.checked_sub(count) {
            Some(target) => target,
            None => return end_of_stack_if_stopped(ctx, "already at the newest frame"),
        },
    };
    match ctx.controller().select_frame(target) {
        Ok(frame) => Ok(selected(&frame)),
        Err(error) => Err(end_of_stack(error, direction)),
    }
}

/// The `frame_selected` payload for `frame`, the selected frame.
fn selected(frame: &StackFrame) -> ferros_protocol::ResponseData
{
    ResponseData::FrameSelected(FrameSelected {
        frame: FrameObject::new(frame, true),
    })
}

/// `at_end` only when a stopped process really is at that end of the stack. A missing
/// or running process reports that error instead.
fn end_of_stack_if_stopped(ctx: &mut Ctx<'_>, at_end: &str) -> CommandResult
{
    ctx.controller().selected_frame()?;
    Err(CommandError::invalid(at_end))
}

fn end_of_stack(error: DebuggerError, direction: Direction) -> CommandError
{
    let at_end = match direction {
        Direction::Up => "already at the oldest frame",
        Direction::Down => "already at the newest frame",
    };
    match error {
        DebuggerError::FrameNotFound { .. } => CommandError::invalid(at_end),
        other => other.into(),
    }
}

fn print_selected(ctx: &mut Ctx<'_>) -> CommandResult
{
    Ok(selected(&ctx.controller().selected_frame()?))
}

fn print_selected_async(ctx: &Ctx<'_>, stop_generation: u64) -> CommandResult
{
    let task = ctx
        .debugger
        .selected_task(stop_generation)
        .ok_or_else(|| CommandError::invalid("no async task is selected"))?;
    let frame = task
        .frames
        .get(task.frame_index)
        .ok_or_else(|| CommandError::invalid(format!("task {} has no async frames", task.task_id)))?;
    Ok(ResponseData::AsyncBacktrace(AsyncBacktrace {
        task_id: task.task_id,
        frames: vec![AsyncFrame::new(task.frame_index, frame)],
    }))
}

fn select_async_frame(ctx: &mut Ctx<'_>, stop_generation: u64, index: usize) -> CommandResult
{
    let task = ctx
        .debugger
        .selected_task_mut(stop_generation)
        .ok_or_else(|| CommandError::invalid("no async task is selected"))?;
    if index >= task.frames.len() {
        return Err(CommandError::invalid(format!(
            "no frame {index} in task {} (task has {})",
            task.task_id,
            task.frames.len()
        )));
    }
    task.frame_index = index;
    let frame = AsyncFrame::new(index, &task.frames[index]);
    Ok(ResponseData::AsyncBacktrace(AsyncBacktrace {
        task_id: task.task_id,
        frames: vec![frame],
    }))
}

fn parse_index(args: &str) -> Result<usize, CommandError>
{
    usize::try_from(parse_number(args)?).map_err(|_| CommandError::new(ErrorCode::InvalidArgument, "the frame index is too large"))
}

fn parse_steps(args: &str) -> Result<usize, CommandError>
{
    if args.is_empty() {
        return Ok(1);
    }
    usize::try_from(parse_number(args)?)
        .ok()
        .filter(|&count| count > 0)
        .ok_or_else(|| CommandError::invalid("the frame count must be at least 1"))
}
