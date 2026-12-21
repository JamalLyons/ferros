//! Async tasks: `tasks`, `task [id]`.

use std::collections::HashMap;

use ferros_protocol::ResponseData;
use ferros_protocol::params::TasksParams;
use ferros_protocol::{AsyncBacktrace, AsyncFrame, AsyncTaskChains, AsyncTasksList};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, parse_number};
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
        "list live async tasks: tasks [--chains]; '*' marks the selected one"
    }

    fn help(&self) -> &'static str
    {
        "tasks [--chains]\n\nList the live tasks of the program's async runtime (Tokio) with their id, state, current \
         await point, and spawn location (when recorded). '*' marks the selected task; 'task <id>' selects one.\n\n--chains groups the tasks by identical state and await chain: one line per group with its task ids, the \
         innermost `.await` in your own code, and the root future. 'backtrace --async <id>' prints a member's chain."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        match args {
            "" => {}
            "--chains" => return chains(ctx),
            _ => return Err(CommandError::invalid("usage: tasks [--chains]")),
        }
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

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        let params: TasksParams = decode("tasks", args)?;
        self.run(ctx, if params.chains { "--chains" } else { "" })
    }
}

/// `tasks --chains`: every task's await chain, grouped.
fn chains(ctx: &mut Ctx<'_>) -> CommandResult
{
    let read = ctx.controller().async_tasks_stamped()?;
    let mut unread = 0_usize;
    let frames: Vec<_> = read
        .value
        .tasks
        .iter()
        .map(|task| {
            ctx.controller().async_backtrace(task.id).unwrap_or_else(|_| {
                unread += 1;
                Vec::new()
            })
        })
        .collect();
    let base_dir = std::env::current_dir().ok().map(|dir| dir.display().to_string());
    let mut chains = AsyncTaskChains::new(&read.value, &frames, base_dir.as_deref()).with_stop(read.stop_generation);
    if unread > 0 {
        let note = format!("could not read the await chain of {unread} task(s)");
        chains.diagnostic = Some(match chains.diagnostic.take() {
            Some(earlier) => format!("{earlier}; {note}"),
            None => note,
        });
    }
    Ok(ResponseData::AsyncTaskChains(chains))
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
