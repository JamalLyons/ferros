//! The Threads pane's Async Tasks view and an inspected task's frames: [`Cmd::AsyncTasks`],
//! [`Cmd::SelectTask`] and [`Cmd::SelectAsyncFrame`], and the pages of an inspected frame's
//! values ([`Cmd::Expand`] while a task is inspected).
//!
//! An async frame's values have no path `print` can evaluate in a thread's frame, so they are
//! found as the Statics section's are: by the handle the parent's page left in this stop,
//! keyed by the path the Variables tree names them with ([`tree::child_path`]).
//!
//! [`Cmd::AsyncTasks`]: crate::tui::msg::Cmd::AsyncTasks
//! [`Cmd::SelectTask`]: crate::tui::msg::Cmd::SelectTask
//! [`Cmd::SelectAsyncFrame`]: crate::tui::msg::Cmd::SelectAsyncFrame
//! [`Cmd::Expand`]: crate::tui::msg::Cmd::Expand

use std::collections::HashMap;

use ferros_controller::{AsyncFrame, AsyncTaskState, Controller, DebuggerError, ValueChildren, ValueNode};

use crate::tui::msg::{TaskList, TaskRow, Update};
use crate::tui::tree;

/// The async task the driver inspects in place of the selected thread, for one stop.
#[derive(Debug)]
pub struct Inspected
{
    /// The stop it was selected in.
    pub stop_generation: u64,
    /// The task's id.
    pub id: u64,
    /// Its await chain, innermost first.
    pub frames: Vec<AsyncFrame>,
    /// The handles of the selected frame's values read so far, by path.
    pub handles: HashMap<String, ValueChildren>,
}

/// The live tasks, each with its innermost await point.
pub fn list(controller: &Controller) -> Update
{
    let read = match controller.async_tasks_stamped() {
        Ok(read) => read,
        Err(DebuggerError::NotStopped) => return Update::Message("the program is running".to_owned()),
        Err(error) => return Update::Message(format!("cannot read the async tasks: {error}")),
    };
    let stop_generation = read.stop_generation;
    let tasks = read
        .value
        .tasks
        .into_iter()
        .map(|task| {
            // A finished task has no future left to unwind.
            let await_point = (task.state != AsyncTaskState::Complete)
                .then(|| controller.async_backtrace_stamped(task.id).ok())
                .flatten()
                .filter(|frames| frames.stop_generation == stop_generation)
                .and_then(|frames| frames.value.into_iter().next());
            let function = await_point
                .as_ref()
                .map(|frame| frame.function.clone())
                .or_else(|| task.future.as_ref().map(|future| future.function.clone()));
            TaskRow {
                id: task.id,
                state: task.state,
                thread: task.thread,
                function,
                await_location: await_point.and_then(|frame| frame.await_location),
            }
        })
        .collect();
    Update::AsyncTasks {
        stop_generation,
        tasks: TaskList {
            runtime: read.value.runtime,
            tasks,
            diagnostic: read.value.diagnostic,
        },
    }
}

/// Read task `id`'s await chain and its innermost frame's values. `Err` is the message line's
/// text.
pub fn select(controller: &Controller, id: u64) -> Result<(Inspected, Vec<ValueNode>), String>
{
    let fail = |error: &dyn std::fmt::Display| format!("cannot inspect task {id}: {error}");
    let chain = controller.async_backtrace_stamped(id).map_err(|error| fail(&error))?;
    let Some(innermost) = chain.value.first().cloned() else {
        return Err(format!("task {id} has no await frames to show"));
    };
    let (stop_generation, nodes, handles) = values(controller, innermost).map_err(|error| fail(&error))?;
    if stop_generation != chain.stop_generation {
        return Err(fail(&"the program moved on"));
    }
    Ok((
        Inspected {
            stop_generation,
            id,
            frames: chain.value,
            handles,
        },
        nodes,
    ))
}

/// Frame `index` of `task`: its values, as [`Update::AsyncFrame`].
pub fn select_frame(controller: &Controller, task: &mut Inspected, index: usize) -> Update
{
    let Some(frame) = task.frames.get(index).cloned() else {
        return Update::Message(format!("no frame {index} in task {}", task.id));
    };
    match values(controller, frame) {
        Ok((stop_generation, nodes, handles)) if stop_generation == task.stop_generation => {
            task.handles = handles;
            Update::AsyncFrame {
                stop_generation,
                index,
                nodes,
            }
        }
        Ok(_) => Update::Message(format!("cannot select frame {index}: the program moved on")),
        Err(error) => Update::Message(format!("cannot select frame {index}: {error}")),
    }
}

/// A page of the children of the inspected frame's value at `path`, or `None` when no value
/// read in this stop has that path (a watch: evaluated in the thread's frame).
pub fn expand(controller: &Controller, task: &mut Inspected, path: &str, start: usize, count: usize) -> Option<Update>
{
    let children = task.handles.get(path).copied()?;
    let fail = |error: &dyn std::fmt::Display| Update::ChildrenFailed {
        path: path.to_owned(),
        start,
        message: format!("cannot expand {path}: {error}"),
    };
    let page = match controller.expand_value_stamped(children.handle, start as u64, count) {
        Ok(page) if page.stop_generation == task.stop_generation => page,
        Ok(_) => return Some(fail(&"the program moved on")),
        Err(error) => return Some(fail(&error)),
    };
    for node in &page.value {
        if let Some(grandchildren) = node.children {
            task.handles
                .insert(tree::child_path(path, children.kind, &node.name), grandchildren);
        }
    }
    Some(Update::Children {
        stop_generation: page.stop_generation,
        path: path.to_owned(),
        start,
        nodes: page.value,
    })
}

/// A frame's values as [`values`] reads them: the stop, the top-level nodes, and the handles of
/// those with children by name.
type FrameValues = (u64, Vec<ValueNode>, HashMap<String, ValueChildren>);

/// `frame`'s upvars then locals, the stop they were read in, and the handles of those with
/// children by name.
fn values(controller: &Controller, frame: AsyncFrame) -> Result<FrameValues, DebuggerError>
{
    let read = controller.async_frame_variables_stamped(frame)?;
    let nodes: Vec<ValueNode> = read.value.upvars.into_iter().chain(read.value.locals).collect();
    let handles = nodes
        .iter()
        .filter_map(|node| node.children.map(|children| (node.name.clone(), children)))
        .collect();
    Ok((read.stop_generation, nodes, handles))
}
