//! The Threads pane's Async Tasks view (`a`): the live tasks of the program's async runtime.
//! A row is
//!
//! ```text
//! ▶ task 3  idle       parked_leaf                    main.rs:69
//!   task 6  running    running_task  tid 4867
//! ```
//!
//! the task's id (as the REPL's `task <id>` takes it), its state, the function of its
//! innermost coroutine without its module path (its root future's when the await chain
//! could not be read), the
//! thread polling a running task, and the file and line of the `.await` it waits at. `▶`
//! marks the inspected task.
//!
//! The list is read once per stop, when the view is first drawn at it
//! ([`Cmd::AsyncTasks`]). `Enter` inspects the task under the cursor ([`Cmd::SelectTask`]):
//! Stack lists its await frames, Source shows the selected frame's `.await`, and Variables
//! its upvars and locals. Selecting a thread (in the thread view), a frame of the thread, or
//! the next stop returns them to the thread.

use std::cell::{Cell, RefCell};
use std::path::Path;

use ferros_controller::{AsyncTaskState, SourceLocation};
use ratatui::text::Line;

use super::super::super::msg::{Cmd, TaskList, TaskRow, Update};
use super::super::super::pane::View;
use super::super::super::state::{Model, RunState};
use super::super::super::theme::Role;
use super::{cut, short_name};

/// The line shown at a stop until the tasks are read.
pub const READING: &str = "(reading the async tasks)";

/// The line shown when the runtime has no live tasks and says nothing about why.
pub const EMPTY: &str = "(no async tasks)";

/// The Async Tasks view's state.
#[derive(Debug, Default)]
pub struct TasksView
{
    /// The row under the cursor.
    pub cursor: Cell<usize>,
    /// The first row on screen.
    pub top: Cell<usize>,
    /// The stop the list belongs to.
    generation: Cell<u64>,
    /// Whether the list was asked for at [`generation`](Self::generation).
    asked: Cell<bool>,
    /// The list read at [`generation`](Self::generation).
    list: RefCell<Option<TaskList>>,
}

impl TasksView
{
    /// A stop: forget the last stop's list.
    pub fn stopped(&self, generation: u64)
    {
        if generation != self.generation.get() {
            self.generation.set(generation);
            self.asked.set(false);
            *self.list.borrow_mut() = None;
        }
    }

    /// Take a driver report; returns whether the view changed.
    pub fn engine(&self, update: &Update) -> bool
    {
        match update {
            Update::AsyncTasks { stop_generation, tasks } if *stop_generation == self.generation.get() => {
                *self.list.borrow_mut() = Some(tasks.clone());
                true
            }
            _ => false,
        }
    }

    /// The read the view needs at this stop, asked once.
    pub fn requests(&self, model: &Model) -> Vec<Cmd>
    {
        if model.run != RunState::Stopped || model.stop_generation != self.generation.get() || self.asked.get() {
            return Vec::new();
        }
        self.asked.set(true);
        vec![Cmd::AsyncTasks]
    }

    /// How many rows the view has.
    pub fn len(&self) -> usize
    {
        self.list.borrow().as_ref().map_or(0, |list| list.tasks.len())
    }

    /// The id of the task on row `row`.
    pub fn id(&self, row: usize) -> Option<u64>
    {
        self.list.borrow().as_ref()?.tasks.get(row).map(|row| row.id)
    }

    /// Keep the cursor on a row.
    pub fn clamp(&self)
    {
        let last = self.len().saturating_sub(1);
        if self.cursor.get() > last {
            self.cursor.set(last);
        }
    }

    /// `Enter` on row `row`: inspect its task when it is not inspected already.
    pub fn select(&self, model: &Model, row: usize) -> Vec<Cmd>
    {
        let Some(id) = self.id(row) else {
            return Vec::new();
        };
        let inspected = model.task.as_ref().map(|task| task.id);
        if model.run != RunState::Stopped || inspected == Some(id) {
            return Vec::new();
        }
        vec![Cmd::SelectTask(id)]
    }

    /// The line shown instead of rows, when there are none to show.
    pub fn placeholder(&self, model: &Model) -> Option<String>
    {
        let list = self.list.borrow();
        match (model.run, list.as_ref()) {
            (RunState::Stopped | RunState::Exited, Some(list)) if list.tasks.is_empty() => {
                Some(list.diagnostic.clone().unwrap_or_else(|| EMPTY.to_owned()))
            }
            (RunState::Stopped | RunState::Exited, Some(_)) => None,
            (RunState::Stopped, None) => Some(READING.to_owned()),
            (RunState::Exited, None) => Some(EMPTY.to_owned()),
            (RunState::Starting, _) => Some(super::STARTING.to_owned()),
            (RunState::Running, _) => Some(super::RUNNING.to_owned()),
        }
    }

    /// The title detail: `async tasks` and how many there are, once read.
    pub fn detail(&self) -> String
    {
        match self.list.borrow().as_ref() {
            Some(list) => format!("async tasks {}", list.tasks.len()),
            None => "async tasks".to_owned(),
        }
    }

    /// The rows on screen, from `top`, `height` of them, `width` columns wide.
    pub fn lines(&self, view: &View<'_>, top: usize, height: usize, width: usize) -> Vec<Line<'static>>
    {
        let list = self.list.borrow();
        let Some(list) = list.as_ref() else {
            return Vec::new();
        };
        let id_width = list.tasks.iter().map(|row| row.id.to_string().len()).max().unwrap_or(1);
        let model = view.model;
        let inspected = model.task.as_ref().map(|task| task.id);
        let cursor = self.cursor.get();
        list.tasks
            .iter()
            .enumerate()
            .skip(top)
            .take(height)
            .map(|(at, row)| {
                let current = inspected == Some(row.id);
                let pointer = if current {
                    view.glyphs.current
                } else if at == cursor {
                    view.glyphs.cursor
                } else {
                    " "
                };
                let text = row_text(row, pointer, id_width, width, view.glyphs.ellipsis);
                let role = if at == cursor {
                    Role::Selection
                } else if model.run == RunState::Exited || row.state == AsyncTaskState::Complete {
                    Role::Dim
                } else {
                    Role::Normal
                };
                let mut line = Line::styled(text, view.style(role));
                if current && at != cursor {
                    line = line.patch_style(view.style(Role::CurrentLine));
                }
                line
            })
            .collect()
    }

    /// Each task's row text, for `/` search.
    pub fn search_rows(&self) -> Vec<String>
    {
        let list = self.list.borrow();
        let Some(list) = list.as_ref() else {
            return Vec::new();
        };
        list.tasks.iter().map(|row| row_text(row, "", 0, usize::MAX, "")).collect()
    }
}

/// `▶ task 3  idle       parked_leaf  main.rs:69`, the location on the right when it fits.
fn row_text(row: &TaskRow, pointer: &str, id_width: usize, width: usize, ellipsis: &str) -> String
{
    let prefix = format!("{pointer} task {:<id_width$}  {:<9}  ", row.id, row.state.to_string());
    let function = short_name(row.function.as_deref().unwrap_or("??"));
    let thread = row.thread.map_or_default(|thread| format!("  tid {thread}"));
    let location = row.await_location.as_ref().map_or_default(location_text);
    if width == usize::MAX {
        return format!("{prefix}{function}{thread}  {location}").trim_end().to_owned();
    }
    let right = if location.is_empty() {
        String::new()
    } else {
        format!("  {location}")
    };
    let room = width.saturating_sub(prefix.chars().count() + thread.chars().count() + right.chars().count());
    let left = format!("{prefix}{}{thread}", cut(&function, room, ellipsis));
    if location.is_empty() {
        return cut(&left, width, ellipsis);
    }
    let gap = width.saturating_sub(left.chars().count() + location.chars().count()).max(2);
    cut(&format!("{left}{}{location}", " ".repeat(gap)), width, ellipsis)
}

/// `file:line` using the file's name.
fn location_text(location: &SourceLocation) -> String
{
    let name = Path::new(&location.file)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(location.file.as_str());
    match location.line {
        Some(line) => format!("{name}:{line}"),
        None => name.to_owned(),
    }
}

#[cfg(test)]
mod tests;
