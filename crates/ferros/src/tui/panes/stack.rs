//! Pane 3, Stack: the selected thread's frames.
//!
//! Design: `docs/design/tui.md`, sections 2 and 3. A row is the frame's index, its function
//! (cut with `…` when it does not fit), `file:line` (the file's name), and `[inlined]` when
//! the frame is inlined.
//!
//! Runtime frames fold into one `┄ N runtime frames` row. A runtime frame is a
//! [`FrameOrigin::Std`] frame after the last frame of the
//! program's own code: the frames after the user's `main`, and a worker's std thread-start
//! path, when at least two frames run together. `Enter` or `l` unfolds that row; `h` folds it again. Frames from a dependency, and
//! frames with no origin (`start`, `_pthread_start`), stay visible. A stop folds them again
//! and selects the frame the engine selected.
//!
//! `j`/`k` move. `Enter` on a frame sends [`Cmd::SelectFrame`]. `u`/`d` do that from any pane
//! (they are global). A `… more` row, when the stop was read at the stack limit, sends
//! [`Cmd::MoreFrames`].
//!
//! While an async task is inspected (the Threads pane's Async Tasks view, [`Model::task`]),
//! the pane lists the task's await chain instead, innermost first, titled `task <id>`:
//! each coroutine's function, its state (`[suspended #0]`) and the file and line of the
//! `.await` it waits at. `j`/`k` move, `Enter` (or the global `u`/`d`) selects a frame
//! ([`Cmd::SelectAsyncFrame`]).
//!
//! While the program runs, or before the first stop, the pane shows one line instead of
//! frames from an earlier stop. After the program exits the last stop's frames stay, dimmed.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::ops::Range;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{CoroutineState, FrameOrigin, StackFrame};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget as _, Wrap};

use super::super::driver::STACK_LIMIT;
use super::super::msg::{AwaitFrame, Cmd, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::search::Searchable;
use super::super::state::{Model, RunState};
use super::super::theme::Role;

/// The line shown while the program runs.
pub const RUNNING: &str = "(program running: frames are shown at the next stop)";

/// The line shown before the first stop.
pub const STARTING: &str = "(frames are shown at the first stop)";

/// The line shown when the thread has no frames.
pub const EMPTY: &str = "(no frames)";

/// The fewest runtime frames that fold into one row.
const MIN_FOLD: usize = 2;

/// The rows a page-up or page-down moves before the pane is first drawn.
const DEFAULT_HEIGHT: usize = 20;

const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "move",
    },
    Help {
        keys: "Enter",
        action: "select",
    },
    Help {
        keys: "h/l",
        action: "fold / unfold",
    },
];

/// One row of the pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Row
{
    /// Frame `index` of the thread.
    Frame
    {
        /// Index in [`Model::frames`](crate::tui::state::Model::frames), innermost first.
        index: usize,
    },
    /// `count` runtime frames starting at `first`, hidden.
    Fold
    {
        /// Index of the first hidden frame.
        first: usize,
        /// How many frames the row hides.
        count: usize,
    },
    /// The stack was cut at the driver's limit.
    More,
}

impl Row
{
    /// Whether this row is frame `index`, or hides it.
    fn shows(self, index: usize) -> bool
    {
        match self {
            Self::Frame { index: at } => at == index,
            Self::Fold { first, count } => (first..first + count).contains(&index),
            Self::More => false,
        }
    }
}

/// The Stack pane.
#[derive(Debug)]
pub struct StackPane
{
    /// The selected row.
    cursor: Cell<usize>,
    /// The first row on screen, kept so the cursor is visible.
    top: Cell<usize>,
    /// How many rows the last draw had room for.
    height: Cell<usize>,
    /// First index of each runtime run the user unfolded. A stop clears it.
    unfolded: RefCell<BTreeSet<usize>>,
    /// The stop and frame the cursor was last placed on. A new one re-places the cursor.
    followed: Cell<Option<(u64, usize)>>,
    /// The last read filled its limit, so another page may exist.
    truncated: Cell<bool>,
    /// The stop the pane is showing. A read of another stop is dropped.
    generation: Cell<u64>,
    /// The row under the cursor in an inspected task's await chain.
    task_cursor: Cell<usize>,
    /// The task and frame the task cursor was last placed on.
    task_followed: Cell<Option<(u64, u64, usize)>>,
}

impl Default for StackPane
{
    fn default() -> Self
    {
        Self {
            cursor: Cell::new(0),
            top: Cell::new(0),
            height: Cell::new(DEFAULT_HEIGHT),
            unfolded: RefCell::new(BTreeSet::new()),
            followed: Cell::new(None),
            truncated: Cell::new(false),
            generation: Cell::new(0),
            task_cursor: Cell::new(0),
            task_followed: Cell::new(None),
        }
    }
}

impl StackPane
{
    /// A pane that has shown nothing yet.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// Put the cursor on the engine's frame when the stop or the selection changed, unfolding
    /// the run that hides it so the selection is on screen.
    fn sync(&self, model: &Model)
    {
        let key = (model.stop_generation, model.selected_frame);
        if self.followed.get() == Some(key) {
            return;
        }
        self.followed.set(Some(key));
        if let Some(first) = run_containing(model, model.selected_frame) {
            self.unfolded.borrow_mut().insert(first);
        }
        let rows = self.rows(model);
        let at = rows.iter().position(|row| row.shows(model.selected_frame)).unwrap_or(0);
        self.cursor.set(at);
        if model.panic_frame == Some(model.selected_frame) {
            // A panic stop: the list starts at the user's frame, the folded machinery above.
            self.top.set(at);
        }
    }

    /// The rows in order: frames, one row per folded run, then `more` when the read was cut.
    fn rows(&self, model: &Model) -> Vec<Row>
    {
        let frames = &model.frames;
        let runs = runtime_runs(model);
        let unfolded = self.unfolded.borrow();
        let mut rows = Vec::new();
        let mut index = 0;
        while index < frames.len() {
            if let Some(run) = runs.iter().find(|run| run.start == index) {
                if unfolded.contains(&run.start) {
                    for at in run.clone() {
                        rows.push(Row::Frame { index: at });
                    }
                } else {
                    rows.push(Row::Fold {
                        first: run.start,
                        count: run.len(),
                    });
                }
                index = run.end;
            } else {
                rows.push(Row::Frame { index });
                index += 1;
            }
        }
        if self.truncated.get() {
            rows.push(Row::More);
        }
        rows
    }

    /// Keep the cursor on a row.
    fn clamp(&self, model: &Model)
    {
        let last = self.rows(model).len().saturating_sub(1);
        if self.cursor.get() > last {
            self.cursor.set(last);
        }
    }

    /// The first row on screen for `height` rows, moved as little as possible so the cursor
    /// is on screen.
    fn top_for(&self, height: usize) -> usize
    {
        let height = height.max(1);
        let mut top = self.top.get();
        let cursor = self.cursor.get();
        if cursor < top {
            top = cursor;
        } else if cursor >= top + height {
            top = cursor + 1 - height;
        }
        self.top.set(top);
        top
    }

    /// `Enter` on the cursor's row.
    fn activate(&self, model: &Model) -> Vec<Cmd>
    {
        let rows = self.rows(model);
        let stopped = model.run == RunState::Stopped;
        match rows.get(self.cursor.get()).copied() {
            Some(Row::Fold { first, .. }) => {
                self.unfolded.borrow_mut().insert(first);
                Vec::new()
            }
            Some(Row::More) if stopped => vec![Cmd::MoreFrames],
            Some(Row::Frame { index }) if stopped => vec![Cmd::SelectFrame(index)],
            _ => Vec::new(),
        }
    }

    /// `l`: unfold the folded row under the cursor.
    fn unfold(&self, model: &Model)
    {
        let rows = self.rows(model);
        if let Some(Row::Fold { first, .. }) = rows.get(self.cursor.get()).copied() {
            self.unfolded.borrow_mut().insert(first);
        }
    }

    /// `h`: fold the runtime run under the cursor and leave the cursor on that row.
    fn fold(&self, model: &Model)
    {
        let rows = self.rows(model);
        let Some(Row::Frame { index }) = rows.get(self.cursor.get()).copied() else {
            return;
        };
        let Some(first) = run_containing(model, index) else {
            return;
        };
        self.unfolded.borrow_mut().remove(&first);
        let rows = self.rows(model);
        if let Some(at) = rows
            .iter()
            .position(|row| matches!(row, Row::Fold { first: start, .. } if *start == first))
        {
            self.cursor.set(at);
        }
    }

    /// Move the cursor by `next`, clamped to the rows.
    fn move_to(&self, model: &Model, next: usize)
    {
        let last = self.rows(model).len().saturating_sub(1);
        self.cursor.set(next.min(last));
    }
}

impl StackPane
{
    /// Put the task cursor on the inspected frame when the task or its frame changed.
    fn sync_task(&self, model: &Model)
    {
        let Some(task) = &model.task else {
            return;
        };
        let key = (model.stop_generation, task.id, task.frame);
        if self.task_followed.get() != Some(key) {
            self.task_followed.set(Some(key));
            self.task_cursor.set(task.frame);
        }
        let last = task.frames.len().saturating_sub(1);
        if self.task_cursor.get() > last {
            self.task_cursor.set(last);
        }
    }

    /// Draw the inspected task's await chain.
    fn render_task(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        let model = view.model;
        let Some(task) = &model.task else {
            return;
        };
        self.sync_task(model);
        let height = usize::from(area.height).max(1);
        self.height.set(height);
        let cursor = self.task_cursor.get();
        // The task's rows scroll with the stack's `top`; the thread's cursor is placed again
        // when the thread is shown.
        self.cursor.set(cursor);
        let top = self.top_for(height);
        let width = usize::from(area.width);
        let index_width = task.frames.len().saturating_sub(1).to_string().len();
        let mut lines: Vec<Line<'static>> = task
            .frames
            .iter()
            .enumerate()
            .skip(top)
            .take(height)
            .map(|(index, frame)| {
                let current = index == task.frame;
                let pointer = if current {
                    view.glyphs.current
                } else if index == cursor {
                    view.glyphs.cursor
                } else {
                    " "
                };
                let text = async_frame_text(view, frame, index, width, index_width, pointer);
                let role = if index == cursor {
                    Role::Selection
                } else if model.run == RunState::Exited {
                    Role::Dim
                } else {
                    Role::Normal
                };
                let mut line = Line::styled(text, view.style(role));
                if current && index != cursor {
                    line = line.patch_style(view.style(Role::CurrentLine));
                }
                line
            })
            .collect();
        lines.resize(height, Line::default());
        Paragraph::new(lines).render(area, buf);
    }

    /// A key while a task is inspected.
    fn task_key(&self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        let Some(task) = &model.task else {
            return KeyOutcome::Ignored;
        };
        self.sync_task(model);
        let last = task.frames.len().saturating_sub(1);
        let page = self.height.get().max(1);
        let cursor = self.task_cursor.get();
        let next = match key.code {
            KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => cursor + 1,
            KeyCode::PageUp => cursor.saturating_sub(page),
            KeyCode::PageDown => cursor.saturating_add(page),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => last,
            KeyCode::Enter => return KeyOutcome::Handled(Self::select_async(model, cursor)),
            _ => return KeyOutcome::Ignored,
        };
        self.task_cursor.set(next.min(last));
        // `top_for` keeps the cursor on screen from the stack cursor's `top`.
        self.cursor.set(self.task_cursor.get());
        KeyOutcome::Handled(Vec::new())
    }

    /// `Enter` on await frame `index`: select it when it is not selected already.
    fn select_async(model: &Model, index: usize) -> Vec<Cmd>
    {
        match &model.task {
            Some(task) if model.run == RunState::Stopped && task.frame != index && index < task.frames.len() => {
                vec![Cmd::SelectAsyncFrame(index)]
            }
            _ => Vec::new(),
        }
    }
}

/// `▶ 0  app::parked_leaf [suspended #0]  main.rs:69`, the file name on the right when it fits.
fn async_frame_text(
    view: &View<'_>,
    frame: &AwaitFrame,
    index: usize,
    width: usize,
    index_width: usize,
    pointer: &str,
) -> String
{
    let prefix = format!("{pointer} {}  ", pad(&index.to_string(), index_width));
    let state = match frame.state {
        CoroutineState::Suspend(index) => format!(" [suspended #{index}]"),
        CoroutineState::Unresumed if frame.polling => " [running]".to_owned(),
        CoroutineState::Unresumed => " [unresumed]".to_owned(),
        CoroutineState::Returned => " [returned]".to_owned(),
        CoroutineState::Panicked => " [panicked]".to_owned(),
        _ => String::new(),
    };
    let location = frame.await_location.as_ref().map_or_default(|location| {
        let name = Path::new(&location.file)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(location.file.as_str());
        match location.line {
            Some(line) => format!("{name}:{line}"),
            None => name.to_owned(),
        }
    });
    let suffix = if location.is_empty() {
        state.clone()
    } else {
        format!("{state}  {location}")
    };
    let name_width = width.saturating_sub(prefix.chars().count() + suffix.chars().count());
    let left = format!("{prefix}{}{state}", cut(&frame.function, name_width, view.glyphs.ellipsis));
    if location.is_empty() {
        return cut(&left, width, view.glyphs.ellipsis);
    }
    let gap = width.saturating_sub(left.chars().count() + location.chars().count()).max(2);
    cut(&format!("{left}{}{location}", " ".repeat(gap)), width, view.glyphs.ellipsis)
}

impl Pane for StackPane
{
    fn id(&self) -> PaneId
    {
        PaneId::Stack
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        let model = view.model;
        if model.task.is_some() && matches!(model.run, RunState::Stopped | RunState::Exited) {
            self.render_task(view, area, buf);
            return;
        }
        self.sync(model);
        if let Some(text) = placeholder(model) {
            Paragraph::new(Line::styled(text, view.style(Role::Dim)))
                .wrap(Wrap { trim: true })
                .render(area, buf);
            return;
        }
        let height = usize::from(area.height).max(1);
        self.height.set(height);
        self.clamp(model);
        let width = usize::from(area.width);
        let top = self.top_for(height);
        let cursor = self.cursor.get();
        let rows = self.rows(model);
        let index_width = index_width(&model.frames);
        let mut lines: Vec<Line<'static>> = rows
            .iter()
            .enumerate()
            .skip(top)
            .take(height)
            .map(|(at, row)| row_line(view, model, *row, width, index_width, at == cursor))
            .collect();
        lines.resize(height, Line::default());
        Paragraph::new(lines).render(area, buf);
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        if !matches!(model.run, RunState::Stopped | RunState::Exited)
            || key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
        {
            return KeyOutcome::Ignored;
        }
        if model.task.is_some() {
            return self.task_key(key, model);
        }
        self.sync(model);
        self.clamp(model);
        let last = self.rows(model).len().saturating_sub(1);
        let page = self.height.get().max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_to(model, self.cursor.get().saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.move_to(model, self.cursor.get() + 1),
            KeyCode::PageUp => self.move_to(model, self.cursor.get().saturating_sub(page)),
            KeyCode::PageDown => self.move_to(model, (self.cursor.get() + page).min(last)),
            KeyCode::Home | KeyCode::Char('g') => self.move_to(model, 0),
            KeyCode::End | KeyCode::Char('G') => self.move_to(model, last),
            KeyCode::Right | KeyCode::Char('l') => self.unfold(model),
            KeyCode::Left | KeyCode::Char('h') => self.fold(model),
            KeyCode::Enter => return KeyOutcome::Handled(self.activate(model)),
            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Handled(Vec::new())
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.unfolded.borrow().len()
    }

    fn help(&self) -> &'static [Help]
    {
        HELP
    }

    fn detail(&self, view: &View<'_>) -> Option<String>
    {
        view.model.task.as_ref().map(|task| format!("task {}", task.id))
    }

    fn searchable(&self) -> Option<&dyn Searchable>
    {
        Some(self)
    }

    fn searchable_mut(&mut self) -> Option<&mut dyn Searchable>
    {
        Some(self)
    }

    /// A click selects the row and acts on it as `Enter` does: selects the frame, unfolds a
    /// folded run, or reads more frames.
    fn click(&mut self, at: Position, model: &Model) -> KeyOutcome
    {
        if !matches!(model.run, RunState::Stopped | RunState::Exited) {
            return KeyOutcome::Handled(Vec::new());
        }
        if let Some(task) = &model.task {
            self.sync_task(model);
            let row = self.top.get() + usize::from(at.y);
            if row >= task.frames.len() {
                return KeyOutcome::Handled(Vec::new());
            }
            self.task_cursor.set(row);
            return KeyOutcome::Handled(Self::select_async(model, row));
        }
        self.sync(model);
        let row = self.top.get() + usize::from(at.y);
        if row >= self.rows(model).len() {
            return KeyOutcome::Handled(Vec::new());
        }
        self.cursor.set(row);
        KeyOutcome::Handled(self.activate(model))
    }

    fn engine(&mut self, update: &Update) -> bool
    {
        match update {
            Update::Stopped(snapshot) => {
                self.generation.set(snapshot.stop_generation);
                self.truncated.set(snapshot.frames.len() >= STACK_LIMIT);
                self.unfolded.borrow_mut().clear();
                self.followed.set(None);
                true
            }
            Update::Stack {
                stop_generation,
                truncated,
                ..
            } => {
                if *stop_generation != self.generation.get() {
                    return false;
                }
                self.truncated.set(*truncated);
                true
            }
            Update::Frame { stop_generation, .. } => {
                if *stop_generation != self.generation.get() {
                    return false;
                }
                // The engine's frame changed: the next draw puts the cursor on it.
                self.followed.set(None);
                true
            }
            _ => false,
        }
    }
}

/// The line shown instead of frames, when there is nothing current to list.
fn placeholder(model: &Model) -> Option<&'static str>
{
    match model.run {
        RunState::Starting => Some(STARTING),
        RunState::Running => Some(RUNNING),
        RunState::Stopped | RunState::Exited if model.frames.is_empty() => Some(EMPTY),
        RunState::Stopped | RunState::Exited => None,
    }
}

/// One drawn row.
fn row_line(view: &View<'_>, model: &Model, row: Row, width: usize, index_width: usize, cursor: bool) -> Line<'static>
{
    let selected = model.selected_frame;
    let shows_selected = row.shows(selected);
    let pointer = if shows_selected {
        view.glyphs.current
    } else if cursor {
        view.glyphs.cursor
    } else {
        " "
    };
    let text = match row {
        Row::Frame { index } => frame_text(view, &model.frames[index], width, index_width, pointer),
        Row::Fold { count, .. } => fold_text(view, count, width, index_width, pointer),
        Row::More => format!("{pointer} {} more", view.glyphs.ellipsis),
    };
    let role = if cursor {
        Role::Selection
    } else if model.run == RunState::Exited || matches!(row, Row::Fold { .. } | Row::More) {
        Role::Dim
    } else if let Row::Frame { index } = row
        && model.frames[index].origin() != FrameOrigin::User
    {
        Role::Dim
    } else {
        Role::Normal
    };
    let mut line = Line::styled(text, view.style(role));
    if shows_selected && !cursor {
        // The engine's frame, while the cursor is on another row: the mark stays current.
        line = line.patch_style(view.style(Role::CurrentLine));
    }
    line
}

/// `▶ 0  main [inlined]  main.rs:10`, the file name on the right when it fits.
fn frame_text(view: &View<'_>, frame: &StackFrame, width: usize, index_width: usize, pointer: &str) -> String
{
    let index = frame.index.to_string();
    let index = pad(&index, index_width);
    let prefix = format!("{pointer} {index}  ");
    let inlined = if frame.is_inlined() { " [inlined]" } else { "" };
    let location = location_text(frame);
    let suffix = if location.is_empty() {
        inlined.to_owned()
    } else {
        format!("{inlined}  {location}")
    };
    let name_width = width.saturating_sub(prefix.chars().count() + suffix.chars().count());
    let name = cut(function_name(frame), name_width, view.glyphs.ellipsis);
    let left = format!("{prefix}{name}{inlined}");
    if location.is_empty() {
        return cut(&left, width, view.glyphs.ellipsis);
    }
    let gap = width.saturating_sub(left.chars().count() + location.chars().count());
    let gap = gap.max(2);
    cut(&format!("{left}{}{location}", " ".repeat(gap)), width, view.glyphs.ellipsis)
}

/// `  ┄  6 runtime frames (Enter)`.
fn fold_text(view: &View<'_>, count: usize, width: usize, index_width: usize, pointer: &str) -> String
{
    let mark = pad(view.glyphs.folded, index_width);
    let body = format!("{pointer} {mark}  {count} runtime frames");
    let hinted = format!("{body} (Enter)");
    if hinted.chars().count() <= width {
        hinted
    } else {
        cut(&body, width, view.glyphs.ellipsis)
    }
}

/// The runs of frames one row hides: at a `catch panic` stop, the panic machinery above the
/// user's panicking frame, then contiguous [`FrameOrigin::Std`] runs after the last frame of
/// the program's own code.
///
/// At a panic stop the engine selects the user's frame that panicked; every frame above it is
/// the standard library's panic path (`panic_fmt`, `begin_panic_handler`, `rust_panic`). They
/// fold into the first row, which a stop scrolls past, so the list starts at the user's
/// frame; `k` or `g` shows the row again. The std tail is the frames after the user's `main`, and
/// the std thread-start path after a worker's last frame of its own code. A thread with no
/// frame of the program's code folds nothing else: a stop inside the standard library still
/// lists every frame. A run shorter than [`MIN_FOLD`] stays visible.
fn runtime_runs(model: &Model) -> Vec<Range<usize>>
{
    let frames = &model.frames;
    let mut runs = Vec::new();
    let after_panic = match model.panic_frame {
        Some(origin) if frames.get(origin).is_some_and(|frame| frame.origin() == FrameOrigin::User) => {
            if origin >= MIN_FOLD {
                runs.push(0..origin);
            }
            origin
        }
        _ => 0,
    };
    let Some(last_user) = frames.iter().rposition(|frame| frame.origin() == FrameOrigin::User) else {
        return runs;
    };
    let mut index = (last_user + 1).max(after_panic);
    while index < frames.len() {
        if frames[index].origin() == FrameOrigin::Std {
            let start = index;
            index += 1;
            while index < frames.len() && frames[index].origin() == FrameOrigin::Std {
                index += 1;
            }
            // One frame is as short as the row that would hide it: show it.
            if index - start >= MIN_FOLD {
                runs.push(start..index);
            }
        } else {
            index += 1;
        }
    }
    runs
}

/// The first index of the run that contains `index`, when `index` is in one.
fn run_containing(model: &Model, index: usize) -> Option<usize>
{
    runtime_runs(model)
        .into_iter()
        .find(|run| run.contains(&index))
        .map(|run| run.start)
}

/// Columns the widest frame index needs.
fn index_width(frames: &[StackFrame]) -> usize
{
    frames
        .last()
        .map_or(1, |frame| frame.index.to_string().chars().count())
        .max(1)
}

/// The function the row names. A frame without a symbol is `??`.
fn function_name(frame: &StackFrame) -> &str
{
    frame.symbol.as_ref().map_or("??", |symbol| symbol.display_name())
}

/// `file:line` using the file's name, or the name alone when the frame has no line.
fn location_text(frame: &StackFrame) -> String
{
    let Some(location) = &frame.location else {
        return String::new();
    };
    let name = Path::new(&location.file)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(location.file.as_str());
    match location.line {
        Some(line) => format!("{name}:{line}"),
        None => name.to_owned(),
    }
}

/// `text` cut to `width` characters, the cut end replaced with `ellipsis`.
fn cut(text: &str, width: usize, ellipsis: &str) -> String
{
    if text.chars().count() <= width {
        return text.to_owned();
    }
    let ellipsis_width = ellipsis.chars().count();
    if width <= ellipsis_width {
        return ellipsis.chars().take(width).collect();
    }
    let mut out: String = text.chars().take(width - ellipsis_width).collect();
    out.push_str(ellipsis);
    out
}

/// `text` padded with spaces to `width` characters.
fn pad(text: &str, width: usize) -> String
{
    let count = text.chars().count();
    if count >= width {
        text.to_owned()
    } else {
        let mut out = text.to_owned();
        out.extend(std::iter::repeat_n(' ', width - count));
        out
    }
}

impl Searchable for StackPane
{
    /// Each row's frame index, function and location; a folded run and `more` as drawn.
    fn search_rows(&self, model: &Model) -> Vec<String>
    {
        if let Some(task) = &model.task {
            return task
                .frames
                .iter()
                .enumerate()
                .map(|(index, frame)| format!("{index}  {}", frame.function))
                .collect();
        }
        if placeholder(model).is_some() {
            return Vec::new();
        }
        self.sync(model);
        self.rows(model)
            .into_iter()
            .map(|row| match row {
                Row::Frame { index } => {
                    let frame = &model.frames[index];
                    format!("{}  {}  {}", frame.index, function_name(frame), location_text(frame))
                }
                Row::Fold { count, .. } => format!("{count} runtime frames"),
                Row::More => "more".to_owned(),
            })
            .collect()
    }

    fn search_origin(&self, model: &Model) -> Option<usize>
    {
        if model.task.is_some() {
            self.sync_task(model);
            return Some(self.task_cursor.get());
        }
        self.sync(model);
        Some(self.cursor.get())
    }

    fn reveal(&mut self, row: usize, model: &Model)
    {
        if let Some(task) = &model.task {
            self.task_cursor.set(row.min(task.frames.len().saturating_sub(1)));
            self.cursor.set(self.task_cursor.get());
            return;
        }
        self.sync(model);
        self.move_to(model, row);
    }
}

#[cfg(test)]
mod tests;
