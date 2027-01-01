//! Pane 4, Threads: every thread, its top frame and the first frame with source.
//!
//! Design: `docs/design/tui.md`, sections 2, 3 and 5. A row is
//!
//! ```text
//! ▶ 1  tid 4867  fixture-worke…  {closure#0}  ● bp 4                main.rs:95
//!   0  tid 3843  main            __ulock_wait  ‹ JoinInner<u64>::join  lifecycle.rs:224
//! ```
//!
//! the thread's index (as `thread <index>` takes it), its id, its name (cut to
//! [`NAME_WIDTH`]; the column is left out when no thread has a name), the top frame's
//! function, and, when the top frame has no source line, `‹` and the first frame that has
//! one. Every thread that stopped on its own carries its stop's mark (`● bp 4`, `panic`,
//! `signal SIGUSR1`): with two workers at one breakpoint, both do, the one whose stop is still
//! queued included. `▶` marks the selected thread.
//!
//! Frames are read only for the rows on screen: after each draw the pane asks the driver for
//! the top [`THREAD_FRAME_LIMIT`] frames of each visible thread it has not read at this stop
//! ([`Cmd::ThreadFrames`]); scrolling asks for the rows that come into view. A stop drops
//! the frames read for the last one; the selected thread's come from the stop snapshot.
//!
//! `j`/`k` move, `PgUp`/`PgDn` move a screen, `g`/`G` go to the first or last thread.
//! `Enter` selects the thread under the cursor ([`Cmd::SelectThread`]): Stack, Source and
//! Variables then show it. On the selected thread while an async task is inspected, it
//! shows the thread again ([`Cmd::SelectFrame`] of its selected frame).
//!
//! `a` switches to the Async Tasks view and back (`tasks.rs`): the live tasks of the
//! program's async runtime, where `Enter` inspects a task's await chain in Stack, Source and
//! Variables. The view stays across stops.
//!
//! While the program runs, or before the first stop, the pane shows one line instead of
//! threads from an earlier stop. After the program exits the last stop's rows stay, dimmed.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{LogicalBreakpointId, StackFrame, StopEvent, ThreadId};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Paragraph, Widget as _, Wrap};

use super::super::driver::THREAD_FRAME_LIMIT;
use super::super::msg::{Cmd, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::search::Searchable;
use super::super::state::{Model, RunState};
use super::super::theme::Role;

/// The line shown while the program runs.
pub const RUNNING: &str = "(program running: threads are shown at the next stop)";

/// The line shown before the first stop.
pub const STARTING: &str = "(threads are shown at the first stop)";

/// The line shown when the process has no threads.
pub const EMPTY: &str = "(no threads)";

/// The widest a thread name is shown; a longer one is cut with an ellipsis.
pub const NAME_WIDTH: usize = 16;

/// What a row shows when its thread's stack could not be read.
const NO_FRAMES: &str = "(no frames)";

mod tasks;

use self::tasks::TasksView;

const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "move",
    },
    Help {
        keys: "Enter",
        action: "select thread",
    },
    Help {
        keys: "a",
        action: "async tasks",
    },
];

const TASKS_HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "move",
    },
    Help {
        keys: "Enter",
        action: "inspect task",
    },
    Help {
        keys: "a",
        action: "threads",
    },
];

/// The Threads pane.
#[derive(Debug, Default)]
pub struct ThreadsPane
{
    /// The row under the cursor.
    cursor: Cell<usize>,
    /// The first row on screen, kept so the cursor is visible.
    top: Cell<usize>,
    /// How many rows the last draw had room for; `None` before the first draw, when no row
    /// is on screen and nothing is read.
    height: Cell<Option<usize>>,
    /// The stop the frames belong to. A read of another stop is dropped.
    generation: Cell<u64>,
    /// Each thread's top frames, read at this stop.
    frames: RefCell<HashMap<ThreadId, Vec<StackFrame>>>,
    /// The threads asked for at this stop, read or not yet answered.
    asked: RefCell<HashSet<ThreadId>>,
    /// The stop and thread the cursor was last placed on. A new one re-places the cursor.
    followed: Cell<Option<(u64, Option<ThreadId>)>>,
    /// Whether the pane shows the Async Tasks view (`a`).
    showing_tasks: Cell<bool>,
    /// The Async Tasks view.
    tasks: TasksView,
}

impl ThreadsPane
{
    /// A pane that has shown nothing yet.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// Put the cursor on the selected thread when the stop or the selection changed.
    fn sync(&self, model: &Model)
    {
        let key = (model.stop_generation, model.selected_thread);
        if self.followed.get() == Some(key) {
            return;
        }
        self.followed.set(Some(key));
        if let Some(at) = model
            .selected_thread
            .and_then(|thread| model.threads.iter().position(|known| *known == thread))
        {
            self.cursor.set(at);
        }
    }

    /// Keep the cursor on a row.
    fn clamp(&self, model: &Model)
    {
        let last = model.threads.len().saturating_sub(1);
        if self.cursor.get() > last {
            self.cursor.set(last);
        }
    }

    /// The first row on screen for `height` rows, moved as little as possible so the cursor
    /// is on screen.
    fn top_for(&self, height: usize, rows: usize) -> usize
    {
        let height = height.max(1);
        let mut top = self.top.get().min(rows.saturating_sub(height));
        let cursor = self.cursor.get();
        if cursor < top {
            top = cursor;
        } else if cursor >= top + height {
            top = cursor + 1 - height;
        }
        self.top.set(top);
        top
    }

    /// Move the cursor to `next`, clamped to the rows.
    fn move_to(&self, model: &Model, next: usize)
    {
        self.cursor.set(next.min(model.threads.len().saturating_sub(1)));
    }

    /// `Enter` on row `row`: select its thread when it is not selected already. On the
    /// selected thread while an async task is inspected, show the thread again.
    fn select(model: &Model, row: usize) -> Vec<Cmd>
    {
        let thread = model.threads.get(row).copied();
        if model.task.is_some() && model.run == RunState::Stopped && thread.is_some() && thread == model.selected_thread {
            return vec![Cmd::SelectFrame(model.selected_frame)];
        }
        let select = thread.filter(|thread| model.run == RunState::Stopped && model.selected_thread != Some(*thread));
        select.map(Cmd::SelectThread).into_iter().collect()
    }

    /// The reads for the rows on screen that this stop has not asked for.
    fn requests(&self, model: &Model) -> Vec<Cmd>
    {
        if self.showing_tasks.get() {
            return self.tasks.requests(model);
        }
        if model.run != RunState::Stopped || model.stop_generation != self.generation.get() {
            return Vec::new();
        }
        let Some(height) = self.height.get() else {
            return Vec::new();
        };
        self.sync(model);
        self.clamp(model);
        let top = self.top_for(height, model.threads.len());
        let frames = self.frames.borrow();
        let mut asked = self.asked.borrow_mut();
        let wanted: Vec<ThreadId> = model
            .threads
            .iter()
            .skip(top)
            .take(height)
            .copied()
            .filter(|thread| !frames.contains_key(thread) && asked.insert(*thread))
            .collect();
        if wanted.is_empty() {
            Vec::new()
        } else {
            vec![Cmd::ThreadFrames(wanted)]
        }
    }
}

impl ThreadsPane
{
    /// Draw the Async Tasks view.
    fn render_tasks(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        if let Some(text) = self.tasks.placeholder(view.model) {
            Paragraph::new(Line::styled(text, view.style(Role::Dim)))
                .wrap(Wrap { trim: true })
                .render(area, buf);
            return;
        }
        self.tasks.clamp();
        let height = usize::from(area.height).max(1);
        self.height.set(Some(height));
        let top = top_for(&self.tasks.top, self.tasks.cursor.get(), height, self.tasks.len());
        let mut lines = self.tasks.lines(view, top, height, usize::from(area.width));
        lines.resize(height, Line::default());
        Paragraph::new(lines).render(area, buf);
    }

    /// A key in the Async Tasks view.
    fn tasks_key(&self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        self.tasks.clamp();
        let last = self.tasks.len().saturating_sub(1);
        let page = self.height.get().unwrap_or(1).max(1);
        let cursor = self.tasks.cursor.get();
        let next = match key.code {
            KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => cursor + 1,
            KeyCode::PageUp => cursor.saturating_sub(page),
            KeyCode::PageDown => cursor.saturating_add(page),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => last,
            KeyCode::Enter => return KeyOutcome::Handled(self.tasks.select(model, cursor)),
            _ => return KeyOutcome::Ignored,
        };
        self.tasks.cursor.set(next.min(last));
        KeyOutcome::Handled(self.requests(model))
    }
}

/// The first row on screen for `height` of `rows` rows, moved from `top` as little as
/// possible so `cursor` is on screen; kept in `top`.
fn top_for(top: &Cell<usize>, cursor: usize, height: usize, rows: usize) -> usize
{
    let height = height.max(1);
    let mut first = top.get().min(rows.saturating_sub(height));
    if cursor < first {
        first = cursor;
    } else if cursor >= first + height {
        first = cursor + 1 - height;
    }
    top.set(first);
    first
}

impl Pane for ThreadsPane
{
    fn id(&self) -> PaneId
    {
        PaneId::Threads
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        let model = view.model;
        if self.showing_tasks.get() {
            self.render_tasks(view, area, buf);
            return;
        }
        if let Some(text) = placeholder(model) {
            Paragraph::new(Line::styled(text, view.style(Role::Dim)))
                .wrap(Wrap { trim: true })
                .render(area, buf);
            return;
        }
        self.sync(model);
        self.clamp(model);
        let height = usize::from(area.height).max(1);
        self.height.set(Some(height));
        let top = self.top_for(height, model.threads.len());
        let width = usize::from(area.width);
        let cursor = self.cursor.get();
        let frames = self.frames.borrow();
        let index_width = model.threads.len().saturating_sub(1).to_string().len();
        let tid_width = model.threads.iter().map(|thread| thread.to_string().len()).max().unwrap_or(1);
        let name_width = (0..model.threads.len())
            .filter_map(|index| model.thread_name(index))
            .map(|name| name.chars().count())
            .max()
            .unwrap_or(0)
            .min(NAME_WIDTH);
        let mut lines: Vec<Line<'static>> = model
            .threads
            .iter()
            .enumerate()
            .skip(top)
            .take(height)
            .map(|(index, thread)| {
                let row = RowText {
                    index,
                    index_width,
                    thread: *thread,
                    tid_width,
                    name: model.thread_name(index),
                    name_width,
                    frames: frames.get(thread).map(Vec::as_slice),
                    mark: thread_mark(view, model, index, *thread),
                };
                row_line(view, model, &row, width, index == cursor)
            })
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
        if key.code == KeyCode::Char('a') {
            self.showing_tasks.set(!self.showing_tasks.get());
            return KeyOutcome::Handled(self.requests(model));
        }
        if self.showing_tasks.get() {
            return self.tasks_key(key, model);
        }
        self.sync(model);
        self.clamp(model);
        let last = model.threads.len().saturating_sub(1);
        let page = self.height.get().unwrap_or(1).max(1);
        let cursor = self.cursor.get();
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.move_to(model, cursor.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.move_to(model, cursor + 1),
            KeyCode::PageUp => self.move_to(model, cursor.saturating_sub(page)),
            KeyCode::PageDown => self.move_to(model, cursor.saturating_add(page)),
            KeyCode::Home | KeyCode::Char('g') => self.move_to(model, 0),
            KeyCode::End | KeyCode::Char('G') => self.move_to(model, last),
            KeyCode::Enter => return KeyOutcome::Handled(Self::select(model, cursor)),
            _ => return KeyOutcome::Ignored,
        }
        KeyOutcome::Handled(self.requests(model))
    }

    fn help(&self) -> &'static [Help]
    {
        if self.showing_tasks.get() { TASKS_HELP } else { HELP }
    }

    fn searchable(&self) -> Option<&dyn Searchable>
    {
        Some(self)
    }

    fn searchable_mut(&mut self) -> Option<&mut dyn Searchable>
    {
        Some(self)
    }

    fn engine(&mut self, update: &Update) -> bool
    {
        match update {
            Update::Stopped(snapshot) => {
                // Selecting a thread sends a snapshot of the same stop: the reads still hold.
                self.tasks.stopped(snapshot.stop_generation);
                if snapshot.stop_generation != self.generation.get() {
                    self.generation.set(snapshot.stop_generation);
                    self.frames.borrow_mut().clear();
                    self.asked.borrow_mut().clear();
                }
                if let Some(thread) = snapshot.selected_thread {
                    let top = snapshot.frames.iter().take(THREAD_FRAME_LIMIT).cloned().collect();
                    self.frames.borrow_mut().insert(thread, top);
                }
                self.followed.set(None);
                true
            }
            Update::AsyncTasks { .. } => self.tasks.engine(update),
            Update::ThreadFrames { stop_generation, frames } => {
                if *stop_generation != self.generation.get() {
                    return false;
                }
                let mut known = self.frames.borrow_mut();
                for (thread, top) in frames {
                    known.insert(*thread, top.clone());
                }
                true
            }
            _ => false,
        }
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.frames.borrow().values().map(|frames| 1 + frames.len()).sum::<usize>() + self.asked.borrow().len()
    }

    fn wants(&mut self, model: &Model) -> Vec<Cmd>
    {
        self.requests(model)
    }

    /// A click selects the row and its thread, as `Enter` does.
    fn click(&mut self, at: Position, model: &Model) -> KeyOutcome
    {
        if !matches!(model.run, RunState::Stopped | RunState::Exited) {
            return KeyOutcome::Handled(Vec::new());
        }
        if self.showing_tasks.get() {
            let row = self.tasks.top.get() + usize::from(at.y);
            if row >= self.tasks.len() {
                return KeyOutcome::Handled(Vec::new());
            }
            self.tasks.cursor.set(row);
            return KeyOutcome::Handled(self.tasks.select(model, row));
        }
        self.sync(model);
        let row = self.top.get() + usize::from(at.y);
        if row >= model.threads.len() {
            return KeyOutcome::Handled(Vec::new());
        }
        self.cursor.set(row);
        KeyOutcome::Handled(Self::select(model, row))
    }

    fn detail(&self, view: &View<'_>) -> Option<String>
    {
        if self.showing_tasks.get() {
            return Some(self.tasks.detail());
        }
        match view.model.run {
            RunState::Stopped | RunState::Exited => Some(view.model.threads.len().to_string()),
            RunState::Starting | RunState::Running => None,
        }
    }
}

/// The line shown instead of threads, when there is nothing current to list.
fn placeholder(model: &Model) -> Option<&'static str>
{
    match model.run {
        RunState::Starting => Some(STARTING),
        RunState::Running => Some(RUNNING),
        RunState::Stopped | RunState::Exited if model.threads.is_empty() => Some(EMPTY),
        RunState::Stopped | RunState::Exited => None,
    }
}

/// What one row is drawn from.
struct RowText<'a>
{
    /// The thread's index in [`Model::threads`].
    index: usize,
    /// Columns the widest index needs.
    index_width: usize,
    thread: ThreadId,
    /// Columns the widest thread id needs.
    tid_width: usize,
    /// The thread's name, if it has one.
    name: Option<&'a str>,
    /// Columns the name column takes; `0` leaves it out.
    name_width: usize,
    /// The thread's top frames; `None` while they are not read yet.
    frames: Option<&'a [StackFrame]>,
    /// The stop's mark, on the thread that stopped.
    mark: Option<String>,
}

/// One drawn row.
fn row_line(view: &View<'_>, model: &Model, row: &RowText<'_>, width: usize, cursor: bool) -> Line<'static>
{
    let selected = model.selected_thread == Some(row.thread);
    let pointer = if selected {
        view.glyphs.current
    } else if cursor {
        view.glyphs.cursor
    } else {
        " "
    };
    let text = row_text(view, row, pointer, width);
    let role = if cursor {
        Role::Selection
    } else if model.run == RunState::Exited || row.frames.is_none_or(<[StackFrame]>::is_empty) {
        Role::Dim
    } else {
        Role::Normal
    };
    let mut line = Line::styled(text, view.style(role));
    if selected && !cursor {
        // The selected thread, while the cursor is on another row: the mark stays current.
        line = line.patch_style(view.style(Role::CurrentLine));
    }
    line
}

/// `▶ 1  tid 4867  fixture-worker-1  main  ● bp 1      main.rs:10`, the location on the
/// right when it fits.
fn row_text(view: &View<'_>, row: &RowText<'_>, pointer: &str, width: usize) -> String
{
    let ellipsis = view.glyphs.ellipsis;
    let prefix = format!(
        "{pointer} {:>index_width$}  tid {:<tid_width$}  ",
        row.index,
        row.thread,
        index_width = row.index_width,
        tid_width = row.tid_width,
    );
    let prefix = if row.name_width == 0 {
        prefix
    } else {
        let name = cut(row.name.unwrap_or_default(), row.name_width, ellipsis);
        format!("{prefix}{name:<name_width$}  ", name_width = row.name_width)
    };
    let mark = row.mark.as_ref().map_or_default(|mark| format!("  {mark}"));
    let Some(frames) = row.frames else {
        return cut(&format!("{prefix}{ellipsis}{mark}"), width, ellipsis);
    };
    let Some(top) = frames.first() else {
        return cut(&format!("{prefix}{NO_FRAMES}{mark}"), width, ellipsis);
    };
    let source = frames.iter().find(|frame| has_line(frame));
    let mut names = short_name(function_name(top));
    if let Some(source) = source
        && source.index != top.index
    {
        names = format!("{names}  {} {}", view.glyphs.caller, short_name(function_name(source)));
    }
    let location = source.map_or_default(location_text);
    let right = if location.is_empty() {
        String::new()
    } else {
        format!("  {location}")
    };
    let room = width.saturating_sub(prefix.chars().count() + mark.chars().count() + right.chars().count());
    let left = format!("{prefix}{}{mark}", cut(&names, room, ellipsis));
    if location.is_empty() {
        return cut(&left, width, ellipsis);
    }
    let gap = width.saturating_sub(left.chars().count() + location.chars().count()).max(2);
    cut(&format!("{left}{}{location}", " ".repeat(gap)), width, ellipsis)
}

/// The mark of the thread at `index`: its own stop's when it stopped on its own (several
/// threads can, at one stop), else the reported stop's when it is that stop's thread. Only
/// while stopped: after the exit no thread is marked.
fn thread_mark(view: &View<'_>, model: &Model, index: usize, thread: ThreadId) -> Option<String>
{
    if model.run != RunState::Stopped {
        return None;
    }
    if let Some(stop) = model.thread_stop(index) {
        return stop_mark(view, &stop.event, stop.breakpoint);
    }
    let event = model.event.as_ref().filter(|event| event.thread() == Some(thread))?;
    let breakpoint = model.details.breakpoint.as_ref().map(|hit| hit.id);
    stop_mark(view, event, breakpoint)
}

/// A stop's mark: `● bp 4` for a breakpoint, the reason in a word otherwise. The stop a
/// launch or attach starts in has none.
fn stop_mark(view: &View<'_>, event: &StopEvent, breakpoint: Option<LogicalBreakpointId>) -> Option<String>
{
    let mark = match event {
        StopEvent::Breakpoint { .. } => match breakpoint {
            Some(id) => format!("{} bp {id}", view.glyphs.breakpoint),
            None => "trap".to_owned(),
        },
        StopEvent::Panic { .. } => "panic".to_owned(),
        StopEvent::ErrorPropagated { .. } => "error".to_owned(),
        StopEvent::SingleStep { .. } => "step".to_owned(),
        StopEvent::Watchpoint { .. } => "watchpoint".to_owned(),
        StopEvent::Signal { signal, .. } => match (view.signals)(*signal) {
            Some(name) => format!("signal {name}"),
            None => format!("signal {signal}"),
        },
        StopEvent::Fault {
            stack_overflow: true, ..
        } => "stack overflow".to_owned(),
        StopEvent::Fault { .. } => "fault".to_owned(),
        StopEvent::Interrupted { .. } => "interrupted".to_owned(),
        StopEvent::Exec { .. } => "exec".to_owned(),
        _ => return None,
    };
    Some(mark)
}

/// Whether `frame` names a source line.
fn has_line(frame: &StackFrame) -> bool
{
    frame.location.as_ref().is_some_and(|location| location.line.is_some())
}

/// The function a frame runs. A frame without a symbol is `??`.
fn function_name(frame: &StackFrame) -> &str
{
    frame.symbol.as_ref().map_or("??", |symbol| symbol.display_name())
}

/// `name` without its module path: the last segment, after its type when it is a method
/// (`std::thread::JoinInner<u64>::join` is `JoinInner<u64>::join`,
/// `dx_demo::parallel_sum::{closure#0}` is `{closure#0}`). `::` inside `<…>` does not split.
fn short_name(name: &str) -> String
{
    let mut segments = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    let bytes = name.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'<' => depth += 1,
            b'>' => depth = depth.saturating_sub(1),
            b':' if depth == 0 && bytes.get(at + 1) == Some(&b':') => {
                // `start` and `at` sit at or just past ASCII `::`, so both are char
                // boundaries.
                segments.push(name.get(start..at).unwrap_or_default());
                at += 2;
                start = at;
                continue;
            }
            _ => {}
        }
        at += 1;
    }
    segments.push(name.get(start..).unwrap_or_default());

    let last = segments.len() - 1;
    let is_type = |segment: &str| segment.starts_with(|ch: char| ch.is_ascii_uppercase() || ch == '<');
    if last > 0 && is_type(segments[last - 1]) {
        format!("{}::{}", segments[last - 1], segments[last])
    } else {
        segments[last].to_owned()
    }
}

/// `file:line` using the file's name.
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

impl Searchable for ThreadsPane
{
    /// Each thread's index, id, name, top function and source location, once read.
    fn search_rows(&self, model: &Model) -> Vec<String>
    {
        if self.showing_tasks.get() {
            return self.tasks.search_rows();
        }
        if placeholder(model).is_some() {
            return Vec::new();
        }
        let frames = self.frames.borrow();
        model
            .threads
            .iter()
            .enumerate()
            .map(|(index, thread)| {
                let mut text = format!("{index}  tid {thread}");
                if let Some(name) = model.thread_name(index) {
                    text.push_str("  ");
                    text.push_str(name);
                }
                if let Some(frames) = frames.get(thread) {
                    if let Some(top) = frames.first() {
                        text.push_str("  ");
                        text.push_str(function_name(top));
                    }
                    if let Some(source) = frames.iter().find(|frame| has_line(frame)) {
                        text.push_str("  ");
                        text.push_str(&location_text(source));
                    }
                }
                text
            })
            .collect()
    }

    fn search_origin(&self, model: &Model) -> Option<usize>
    {
        if self.showing_tasks.get() {
            return Some(self.tasks.cursor.get());
        }
        self.sync(model);
        Some(self.cursor.get())
    }

    fn reveal(&mut self, row: usize, model: &Model)
    {
        if self.showing_tasks.get() {
            self.tasks.cursor.set(row.min(self.tasks.len().saturating_sub(1)));
            return;
        }
        self.sync(model);
        self.move_to(model, row);
    }
}

#[cfg(test)]
mod tests;
