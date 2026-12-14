//! The stop history (`docs/design/tui.md`, Tier 2 "Stop history"): a read-only list of the
//! program's past stops, in an overlay `H` opens.
//!
//! - **Front-end memory.** [`StopHistory`] lives in the UI's state, not the engine: each stop
//!   snapshot adds a [`StopRecord`] (where it stopped, why, on which thread, and when, as time
//!   since the first stop recorded). Values are not kept. At most [`MAX_STOPS`] records are
//!   kept; the oldest goes first. Records survive a relaunch and keep their numbers. The
//!   file is shown as Source's title shows it ([`display_path`]): relative to the program's
//!   directory, `std/…` for the standard library.
//! - **Fitting a row.** A row too wide for the box keeps its `:line`: the start of the path
//!   is elided (`…demo/src/main.rs:227`). The rest is cut at its end, the thread and
//!   function first, to leave the path at least 30 columns, but never the number, time and
//!   reason.
//! - **The overlay.** `H` opens a `Stops` box over the body, oldest first, the newest
//!   selected. `↑↓`/`jk`, `PgUp`/`PgDn`, `g`/`G` and the wheel move the selection; `Enter`
//!   closes it and shows the selected stop's source line in Source (read-only: the frame and
//!   values stay those of the current stop). `Esc`, `H` or `q` close it. While it is open,
//!   `Ctrl-C`, `Ctrl-L` and `Ctrl-Z` act as always and every other key and click is dropped.

use std::cell::Cell;
use std::collections::VecDeque;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::{Margin, Rect};
use ratatui::text::Line;
use ratatui::widgets::{Block, Clear, Paragraph, Widget as _};
use unicode_width::UnicodeWidthStr as _;

use super::glyphs::Glyphs;
use super::panes::source::{display_path, roots};
use super::state::Model;
use super::statusbar::{self, SignalNames};
use super::theme::{Role, Theme};

/// The most stops kept; past it the oldest is dropped.
pub const MAX_STOPS: usize = 1_000;

/// The columns of a row's start (number, time, reason) kept before the path is elided.
const KEPT_HEAD: usize = 28;

/// The columns `file:line` keeps before the thread and function are cut.
const KEPT_PLACE: usize = 30;

/// What the overlay shows before the first stop.
pub const EMPTY: &str = "no stops yet";

/// One past stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopRecord
{
    /// 1-based, in the order recorded; kept when older records are dropped.
    pub number: u64,
    /// Time since the first stop recorded.
    pub at: Duration,
    /// Why it stopped, as the status bar says it (`breakpoint 1`, `step`).
    pub reason: String,
    /// The stopped thread's number (`1`), as the status bar shows it.
    pub thread: Option<String>,
    /// The function it stopped in.
    pub function: Option<String>,
    /// The source file and line it stopped at.
    pub location: Option<(String, u32)>,
    /// `location`'s file as shown: relative to the program's directory, `std/…` for the
    /// standard library.
    pub shown_file: Option<String>,
}

impl StopRecord
{
    /// The record of the stop `model` holds, `number`th, `at` after the first.
    #[must_use]
    pub fn of(model: &Model, signals: SignalNames, number: u64, at: Duration) -> Self
    {
        let frame = model.frame();
        let position = &model.details.position;
        let location = match (&position.file, position.line) {
            (Some(file), Some(line)) => Some((file.clone(), line)),
            _ => frame
                .and_then(|frame| frame.location.as_ref())
                .and_then(|location| Some((location.file.clone(), location.line?))),
        };
        let function = position.function.clone().or_else(|| {
            frame
                .and_then(|frame| frame.symbol.as_ref())
                .map(|symbol| symbol.display_name().to_owned())
        });
        let shown_file = location.as_ref().map(|(file, _)| display_path(file, &roots(model)));
        Self {
            number,
            at,
            reason: statusbar::reason(model, signals).unwrap_or_else(|| "stopped".to_owned()),
            thread: model.selected_thread.map(|thread| model.thread_number(thread)),
            function,
            location,
            shown_file,
        }
    }

    /// The overlay's row: number, time, reason, thread, function and `file:line`.
    #[must_use]
    pub fn row(&self) -> String
    {
        match self.place() {
            Some(place) => format!("{}  {place}", self.head()),
            None => self.head(),
        }
    }

    /// [`Self::row`] in at most `width` columns: the start of the path is elided before the
    /// `:line` is, and the rest is cut at its end.
    #[must_use]
    pub fn fitted(&self, width: usize, ellipsis: &str) -> String
    {
        let row = self.row();
        if row.width() <= width {
            return row;
        }
        let head = self.head();
        let Some(place) = self.place() else {
            return statusbar::cut(&head, width, ellipsis);
        };
        let place_room = width
            .saturating_sub(head.width() + 2)
            .max(KEPT_PLACE)
            .min(width.saturating_sub(head.width().min(KEPT_HEAD) + 2));
        let place = if place.width() > place_room {
            cut_start(&place, place_room, ellipsis)
        } else {
            place
        };
        let head_room = width.saturating_sub(place.width() + 2);
        let head = if head.width() > head_room {
            statusbar::cut(&head, head_room, ellipsis)
        } else {
            head
        };
        format!("{head}  {place}")
    }

    /// Number, time, reason, thread and function.
    fn head(&self) -> String
    {
        let mut head = format!("{:>4}  {:>7}  {}", self.number, statusbar::elapsed_text(self.at), self.reason);
        if let Some(thread) = &self.thread {
            let _ = write!(head, "  thread {thread}");
        }
        if let Some(function) = &self.function {
            let _ = write!(head, "  {function}");
        }
        head
    }

    /// `file:line`, the file as shown.
    fn place(&self) -> Option<String>
    {
        let (file, line) = self.location.as_ref()?;
        let file = self.shown_file.as_deref().unwrap_or(file);
        Some(format!("{file}:{line}"))
    }
}

/// `text` in at most `width` columns, its start replaced by `ellipsis` when it does not fit.
fn cut_start(text: &str, width: usize, ellipsis: &str) -> String
{
    let room = width.saturating_sub(ellipsis.width());
    let mut tail = Vec::new();
    let mut used = 0;
    for ch in text.chars().rev() {
        let cells = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cells > room {
            break;
        }
        used += cells;
        tail.push(ch);
    }
    let mut out = ellipsis.to_owned();
    out.extend(tail.into_iter().rev());
    out
}

/// What a key does while the overlay is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryKey
{
    /// `Esc`, `H` or `q`: close it.
    Close,
    /// The selection moved.
    Moved,
    /// `Enter`: close it and show this source line.
    Show(String, u32),
    /// `Enter` on a stop with no source line: say so.
    NoLine(u64),
    /// Not one of its keys.
    Ignored,
}

/// The past stops and the overlay's selection while it is open.
#[derive(Debug, Default)]
pub struct StopHistory
{
    /// Oldest first, at most [`MAX_STOPS`].
    stops: VecDeque<StopRecord>,
    /// Stops recorded, dropped ones included.
    recorded: u64,
    /// When the first stop was recorded.
    first: Option<Instant>,
    /// The selected index into `stops`, while the overlay is open.
    selected: Option<usize>,
    /// The first row the last draw showed.
    top: Cell<usize>,
    /// The rows the last draw showed, for paging.
    page: Cell<usize>,
}

impl StopHistory
{
    /// The stops kept, oldest first.
    #[cfg(test)]
    pub fn stops(&self) -> impl ExactSizeIterator<Item = &StopRecord>
    {
        self.stops.iter()
    }

    /// Record the stop `model` holds, seen `now`.
    pub fn record(&mut self, model: &Model, signals: SignalNames, now: Instant)
    {
        let first = *self.first.get_or_insert(now);
        self.recorded += 1;
        self.stops.push_back(StopRecord::of(
            model,
            signals,
            self.recorded,
            now.saturating_duration_since(first),
        ));
        if self.stops.len() > MAX_STOPS {
            self.stops.pop_front();
            // The selection stays on the stop it was on, or the oldest left.
            self.selected = self.selected.map(|index| index.saturating_sub(1));
        }
    }

    /// Whether the overlay is open.
    #[must_use]
    pub const fn is_open(&self) -> bool
    {
        self.selected.is_some()
    }

    /// The selected stop, while the overlay is open.
    #[must_use]
    pub fn selected(&self) -> Option<&StopRecord>
    {
        self.stops.get(self.selected?)
    }

    /// Open the overlay on the newest stop.
    pub fn open(&mut self)
    {
        self.selected = Some(self.stops.len().saturating_sub(1));
        self.top.set(0);
    }

    /// Close the overlay.
    pub fn close(&mut self)
    {
        self.selected = None;
    }

    /// Move the selection by `rows` (negative: up), within the list.
    pub fn move_by(&mut self, rows: isize)
    {
        if let Some(selected) = &mut self.selected {
            *selected = selected.saturating_add_signed(rows).min(self.stops.len().saturating_sub(1));
        }
    }

    /// What `key` does while the overlay is open. `Esc` closes it; the keymap's history
    /// and quit keys close it too (`state/overlays.rs`).
    pub fn key(&mut self, key: KeyEvent) -> HistoryKey
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return HistoryKey::Ignored;
        }
        let page = isize::try_from(self.page.get().max(1)).unwrap_or(1);
        match key.code {
            KeyCode::Esc => return HistoryKey::Close,
            KeyCode::Enter => {
                return match self.selected() {
                    Some(StopRecord {
                        location: Some((file, line)),
                        ..
                    }) => HistoryKey::Show(file.clone(), *line),
                    Some(record) => HistoryKey::NoLine(record.number),
                    None => HistoryKey::Ignored,
                };
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_by(1),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::Home | KeyCode::Char('g') => self.move_by(isize::MIN),
            KeyCode::End | KeyCode::Char('G') => self.move_by(isize::MAX),
            _ => return HistoryKey::Ignored,
        }
        HistoryKey::Moved
    }

    /// Draw the overlay over `body`.
    pub fn render(&self, theme: Theme, glyphs: &'static Glyphs, body: Rect, buf: &mut Buffer)
    {
        let inside = body.inner(Margin::new(2, 1));
        let area = if inside.width < 30 || inside.height < 5 {
            body
        } else {
            inside
        };
        let page = usize::from(area.height.saturating_sub(2)).max(1);
        let text_width = usize::from(area.width.saturating_sub(4));
        self.page.set(page);
        let selected = self.selected.unwrap_or(0);
        // Keep the selection on screen, moving the window as little as possible.
        let top = self.top.get().min(selected).max((selected + 1).saturating_sub(page));
        self.top.set(top);

        let lines: Vec<Line<'static>> = if self.stops.is_empty() {
            vec![Line::styled(EMPTY, theme.style(Role::Dim))]
        } else {
            self.stops
                .iter()
                .enumerate()
                .skip(top)
                .take(page)
                .map(|(index, record)| {
                    let row = record.fitted(text_width, glyphs.ellipsis);
                    if index == selected {
                        let pad = text_width.saturating_sub(row.width());
                        Line::styled(row + &" ".repeat(pad), theme.style(Role::Selection))
                    } else {
                        Line::raw(row)
                    }
                })
                .collect()
        };

        let mut footer = format!(" {} ", self.stops.len());
        footer.push_str(if self.stops.len() == 1 { "stop" } else { "stops" });
        let _ = write!(
            footer,
            " {} Enter shows line {} Esc closes ",
            glyphs.separator, glyphs.separator
        );
        let block = Block::bordered()
            .border_set(glyphs.focused_border)
            .border_style(theme.style(Role::Focus))
            .title(Line::styled(" Stops ", theme.style(Role::Focus)))
            .title_bottom(Line::styled(footer, theme.style(Role::Focus)).right_aligned());
        Clear.render(area, buf);
        let inner = block.inner(area).inner(Margin::new(1, 0));
        block.render(area, buf);
        Paragraph::new(lines).render(inner, buf);
    }
}

#[cfg(test)]
mod tests
{
    use crossterm::event::KeyCode;
    use ferros_controller::StopEvent;

    use super::*;
    use crate::tui::msg::Update;
    use crate::tui::statusbar::no_signal_names;
    use crate::tui::test_util::{MAIN_THREAD, breakpoint_stop};

    fn model() -> Model
    {
        let Update::Stopped(snapshot) = breakpoint_stop(1, MAIN_THREAD) else {
            unreachable!()
        };
        let mut model = Model::default();
        model.stopped(*snapshot);
        model
    }

    fn press(code: KeyCode) -> KeyEvent
    {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    #[test]
    fn a_record_keeps_where_why_which_thread_and_when()
    {
        let mut model = model();
        let start = Instant::now();
        let mut history = StopHistory::default();
        history.record(&model, no_signal_names, start);
        model.event = Some(StopEvent::SingleStep { thread: MAIN_THREAD });
        model.details.position.line = Some(207);
        history.record(&model, no_signal_names, start + Duration::from_secs(4));

        let rows: Vec<String> = history.stops().map(StopRecord::row).collect();
        assert_eq!(
            rows,
            [
                "   1     0:00  breakpoint 1  thread 1  dx_demo::main  src/main.rs:206",
                "   2     0:04  step  thread 1  dx_demo::main  src/main.rs:207",
            ]
        );
    }

    #[test]
    fn a_record_shows_its_file_relative_to_the_program_or_as_std()
    {
        let mut model = model();
        let mut history = StopHistory::default();
        // dx-demo is `/work/dx-demo/target/debug/dx-demo`: its workspace is `/work/dx-demo`.
        model.details.position.file = Some("/work/dx-demo/src/main.rs".to_owned());
        history.record(&model, no_signal_names, Instant::now());
        model.details.position.file = Some("/rustc/abc123/library/std/src/rt.rs".to_owned());
        history.record(&model, no_signal_names, Instant::now());

        let rows: Vec<String> = history.stops().map(StopRecord::row).collect();
        assert!(rows[0].ends_with("  dx_demo::main  src/main.rs:206"), "{}", rows[0]);
        assert!(rows[1].ends_with("  dx_demo::main  std/rt.rs:206"), "{}", rows[1]);
        // `Enter` still opens the file as the engine named it.
        history.open();
        assert_eq!(
            history.key(press(KeyCode::Enter)),
            HistoryKey::Show("/rustc/abc123/library/std/src/rt.rs".to_owned(), 206)
        );
    }

    #[test]
    fn a_row_too_wide_elides_the_start_of_its_path_never_the_line()
    {
        let mut model = model();
        model.details.position.file = Some("/elsewhere/a/long/checkout/of/tools/dx-walkthrough/demo/src/main.rs".to_owned());
        let mut history = StopHistory::default();
        history.record(&model, no_signal_names, Instant::now());
        let record = history.stops().next().expect("recorded");

        let row = record.fitted(100, "…");
        assert_eq!(row.width(), 100, "{row}");
        assert!(row.ends_with("dx-walkthrough/demo/src/main.rs:206"), "{row}");
        assert!(
            row.starts_with("   1     0:00  breakpoint 1  thread 1  dx_demo::main  …"),
            "{row}"
        );

        // Narrower: the function and thread are cut to leave the path room, never the
        // number, time and reason.
        let row = record.fitted(50, "…");
        assert_eq!(row.width(), 50, "{row}");
        assert!(row.starts_with("   1     0:00  breakpoint 1"), "{row}");
        assert!(row.ends_with("main.rs:206"), "{row}");

        // A row that fits is unchanged.
        assert_eq!(record.fitted(200, "…"), record.row());
    }

    #[test]
    fn the_history_keeps_the_newest_thousand_and_their_numbers()
    {
        let model = model();
        let now = Instant::now();
        let mut history = StopHistory::default();
        for _ in 0..MAX_STOPS + 5 {
            history.record(&model, no_signal_names, now);
        }
        assert_eq!(history.stops().len(), MAX_STOPS);
        assert_eq!(history.stops().next().map(|record| record.number), Some(6));
        assert_eq!(history.stops().last().map(|record| record.number), Some(1_005));
    }

    #[test]
    fn the_overlay_opens_on_the_newest_moves_and_enter_shows_its_line()
    {
        let mut model = model();
        let now = Instant::now();
        let mut history = StopHistory::default();
        for line in [10, 20, 30] {
            model.details.position.line = Some(line);
            history.record(&model, no_signal_names, now);
        }
        history.open();
        assert!(history.is_open());
        assert_eq!(
            history.key(press(KeyCode::Enter)),
            HistoryKey::Show("src/main.rs".to_owned(), 30)
        );
        assert_eq!(history.key(press(KeyCode::Char('k'))), HistoryKey::Moved);
        assert_eq!(
            history.key(press(KeyCode::Enter)),
            HistoryKey::Show("src/main.rs".to_owned(), 20)
        );
        assert_eq!(history.key(press(KeyCode::Char('g'))), HistoryKey::Moved);
        assert_eq!(history.selected().map(|record| record.number), Some(1));
        assert_eq!(history.key(press(KeyCode::Up)), HistoryKey::Moved, "stays on the first");
        assert_eq!(history.selected().map(|record| record.number), Some(1));
        assert_eq!(history.key(press(KeyCode::Char('G'))), HistoryKey::Moved);
        assert_eq!(history.selected().map(|record| record.number), Some(3));
        assert_eq!(history.key(press(KeyCode::Char('x'))), HistoryKey::Ignored);
        assert_eq!(history.key(press(KeyCode::Esc)), HistoryKey::Close);
    }

    #[test]
    fn enter_on_a_stop_without_a_line_says_so()
    {
        let mut model = model();
        model.details.position = ferros_controller::SourcePosition::default();
        model.frames.clear();
        let mut history = StopHistory::default();
        history.record(&model, no_signal_names, Instant::now());
        history.open();
        assert_eq!(history.key(press(KeyCode::Enter)), HistoryKey::NoLine(1));
    }
}
