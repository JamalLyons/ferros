//! Async tasks: `tasks`, `task [id]`.

use std::collections::HashMap;

use ferros_protocol::ResponseData;
use ferros_protocol::{AsyncBacktrace, AsyncFrame, AsyncTasksList};

use super::{CommandResult, ReplCommand, no_args, parse_number};
use crate::repl::{Ctx, OutputFormat};

/// `tasks`: list live async tasks.
pub struct Tasks;

impl ReplCommand for Tasks
{
    fn names(&self) -> &'static [&'static str]
    {
        &["tasks"]
    }

    fn summary(&self) -> &'static str
    {
        "list live async tasks; '*' marks the selected one"
    }

    fn help(&self) -> &'static str
    {
        "tasks\n\nList the live tasks of the program's async runtime (Tokio) with their id, state, current \
         await point, and spawn location (when recorded). '*' marks the selected task; 'task <id>' selects one."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("tasks", args)?;
        let read = ctx.controller().async_tasks_stamped()?;
        if ctx.format == OutputFormat::Text {
            let mut await_points = HashMap::new();
            for task in &read.value.tasks {
                if let Ok(frames) = ctx.controller().async_backtrace(task.id)
                    && let Some(innermost) = frames.first()
                {
                    await_points.insert(task.id, AsyncFrame::new(0, innermost));
                }
            }
            ctx.debugger.set_task_await_points(read.stop_generation, await_points);
        }
        Ok(ResponseData::AsyncTasksList(
            AsyncTasksList::from(&read.value).with_stop(read.stop_generation),
        ))
    }
}

/// `task [id]`: show the selected async task, or select one by id.
pub struct Task;

impl ReplCommand for Task
{
    fn names(&self) -> &'static [&'static str]
    {
        &["task"]
    }

    fn summary(&self) -> &'static str
    {
        "select an async task: task <id> (as listed by 'tasks')"
    }

    fn help(&self) -> &'static str
    {
        "task [id]\n\nSelect the async task with this id (as 'tasks' lists it) so 'backtrace', 'frame', 'up', 'down', \
         'locals', and 'print' inspect its await frames and suspension-point locals. Without an argument, print the \
         selected async task. Selecting an OS thread with 'thread' or resuming the program returns to OS thread inspection."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        if args.is_empty() {
            let status = ctx.status()?;
            if let Some(selected) = ctx.debugger.selected_task(status.stop_generation) {
                return Ok(ResponseData::AsyncBacktrace(AsyncBacktrace::new(
                    selected.task_id,
                    &selected.frames,
                )));
            }
            ctx.debugger.clear_selected_task();
            return Ok(ResponseData::AsyncBacktrace(AsyncBacktrace {
                task_id: 0,
                frames: Vec::new(),
            }));
        }
        let task_id = parse_number(args)?;
        let read = ctx.controller().async_backtrace_stamped(task_id)?;
        let bt = AsyncBacktrace::new(task_id, &read.value);
        ctx.debugger.select_async_task(read.stop_generation, task_id, read.value);
        Ok(ResponseData::AsyncBacktrace(bt))
    }
}
