//! Pane 1 (Source): the selected frame's file with line numbers, a breakpoint gutter, `▶` on
//! the current line and `›` on the cursor line.
//!
//! Design: `docs/design/tui.md`, section 2 ("Panes", "Details that make it feel solid") and
//! risk R8. A row is drawn as
//!
//! ```text
//! ●▶ 206      let maybe_len = maybe.as_ref().map_or(0, Vec::len);
//! ```
//!
//! a breakpoint mark (`●◐◆◌○`), the current-line mark `▶` (or the cursor mark `›` when the
//! cursor is on another line), the right-aligned line number, two spaces, then the text with
//! tabs expanded to [`TAB_WIDTH`] and a line too long for the pane cut with `…`. On a Rust
//! file, the lines other than the current one are colored by `tui::syntax` (comments, strings,
//! keywords, numbers, lifetimes). The current line stays [`Role::CurrentLine`] and a running
//! program stays dim, so the stop and the running state stay obvious without color. Coloring
//! never changes a glyph.
//!
//! - A **stop** (a new `stop_generation`) or a **frame selection** moves the cursor to the
//!   frame's line and centers it. Cursor keys (`jk`, arrows, `PgUp`/`PgDn`, `g`/`G`) move only
//!   the cursor; `▶` stays on the frame's line. `.` puts the cursor back on it and centers it.
//! - The title names the file relative to the program's working directory (or its Cargo
//!   workspace root), `std/…` for the standard library. While the program runs the file stays,
//!   dimmed, titled `program running` (`program exited` after an exit). The bottom border shows `line/lines`, after
//!   `source is newer than the binary` when the file was modified after the image that holds
//!   the frame (the main executable or a library, launched or attached); the border is drawn
//!   in a tab strip too, so the warning stays visible there.
//! - `Enter` on a breakpoint in the Breakpoints pane shows its file with the cursor on its
//!   line ([`Pane::show`]); `▶` stays on the frame's line when that is the same file. The
//!   next stop, a frame selection or `.` goes back to the frame's file.
//! - While an async task is inspected (the Threads pane's Async Tasks view), the frame is
//!   the selected await frame and its line is the `.await` it waits at. It has no pc, so
//!   there is no disassembly.
//! - A frame without a line, or a file that cannot be read, shows its disassembly
//!   (`super::disasm`) once the listing arrives; until then, or when it cannot be decoded,
//!   the function, the address and how to reach a frame with source. `D` switches any frame
//!   between its source and its disassembly.
//! - At the stop a launch starts in (before `main`, in the loader's entry code, without
//!   source), a one-row banner above the disassembly says how to get to the program's code:
//!   `:break main` then `c`, or `o` to open a file. The next stop, or a frame with source,
//!   clears it.
//! - `b`/`F9` (a global key, `tui::gutter`) toggles a breakpoint on the cursor line
//!   ([`Pane::breakpoint_line`]). A click in the gutter (the mark, pointer and line number
//!   columns) toggles one on the clicked line; a click on the text moves the cursor there. Lines that can take a breakpoint show a dim `·` in the mark
//!   column, asked for the lines on screen at a stop ([`Pane::wants`]) and cached per file.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Types ----`: `TAB_WIDTH`, `HELP`, `Place`, `SourcePane`.
//! - `---- Pane ----`: `SourcePane`'s drawing, keys and clicks, and its `Pane` impl.
//! - `---- Paths ----`: `roots`, `program_roots`, `display_path`, `frame_image_modified`, `image_at`, `newer_than`.
//! - `---- Gutter ----`: `gutter_marks`, `mark_rank`, `same_file`, `digits`, `is_rust`.
//! - `---- Text ----`: `cell_width`, `fit`, `paint`, `push_piece`, `push_shown`, `spans`.
//! - `---- Search ----`: `tests`, then `SourcePane`'s `Searchable` impl.

use std::cell::{Cell, RefCell};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{ImageRole, LoadedImage, LogicalBreakpoint, StackFrame, Target};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use super::super::glyphs::Glyphs;
use super::super::gutter::CodeLines;
use super::super::msg::{Cmd, Update};
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::search::Searchable;
use super::super::source_cache::{SourceCache, SourceFile};
use super::super::state::{Model, RunState};
use super::super::statusbar;
use super::super::syntax::{self, Token};
use super::super::theme::Role;
use super::disasm::DisasmView;

// ---- Types ----

/// Columns a tab advances to the next multiple of.
pub const TAB_WIDTH: usize = 4;

/// The Source pane's own keys, for the help overlay and the hints line.
const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "move",
    },
    Help {
        keys: ".",
        action: "back to stop",
    },
    Help {
        keys: "b/F9",
        action: "breakpoint",
    },
    Help {
        keys: "D",
        action: "disassembly",
    },
];

/// Where the pane shows: the selected frame's file and line, as resolved for display.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Place
{
    /// The file as the debug info names it.
    file: String,
    /// The 1-based line, when the frame has one.
    line: Option<u32>,
}

/// Pane 1: the selected frame's source.
#[derive(Debug, Default)]
pub struct SourcePane
{
    cache: SourceCache,
    /// The cursor's 1-based line; `0` until the first stop places it.
    cursor: Cell<u32>,
    /// The first line shown.
    top: Cell<u32>,
    /// Rows the last draw had, for page moves and centering.
    height: Cell<u16>,
    /// The stop and frame the cursor was last placed for: a new one recenters.
    placed: RefCell<Option<(u64, usize, Place)>>,
    /// Center the view on the cursor at the next draw.
    center: Cell<bool>,
    /// A place shown instead of the frame's ([`Pane::show`]), for the stop and frame it was
    /// shown at.
    shown: RefCell<Option<(u64, usize, Place)>>,
    /// Which lines can take a breakpoint, per file.
    code: CodeLines,
    /// The file and lines the last draw showed, for [`Pane::wants`].
    window: RefCell<Option<(String, u32, u32)>>,
    /// The selected frame's disassembly.
    disasm: DisasmView,
    /// `D`: show the disassembly even for a frame with source.
    disasm_mode: bool,
    /// Whether the last draw wanted the disassembly: [`Pane::wants`] asks for it then, as
    /// it asks for the code lines of the window drawn.
    drew_disasm: Cell<bool>,
}

// ---- Pane ----

impl SourcePane
{
    /// A pane that has shown nothing yet.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// The place the pane shows: a place [`Pane::show`] asked for at this stop and frame,
    /// otherwise the frame's.
    fn place(&self, model: &Model) -> Option<Place>
    {
        if let Some((stop_generation, frame, place)) = self.shown.borrow().as_ref()
            && *stop_generation == model.stop_generation
            && *frame == model.selected_frame
        {
            return Some(place.clone());
        }
        Self::frame_place(model)
    }

    /// The frame's line when `place` is in the frame's file: where `▶` goes.
    fn current_line(model: &Model, place: &Place) -> Option<u32>
    {
        let frame = Self::frame_place(model)?;
        if same_file(&frame.file, &place.file, &roots(model)) {
            frame.line
        } else {
            None
        }
    }

    /// The frame's place, if it names a file.
    fn frame_place(model: &Model) -> Option<Place>
    {
        if let Some(task) = &model.task {
            // An inspected async task: the `.await` its selected frame waits at.
            let location = task.selected()?.await_location.as_ref()?;
            return Some(Place {
                file: location.file.clone(),
                line: location.line,
            });
        }
        let frame = model.frame()?;
        let location = frame.location.as_ref()?;
        Some(Place {
            file: location.file.clone(),
            line: location.line,
        })
    }

    /// Follow the model: on a new stop or frame, put the cursor on the frame's line and
    /// center the view on it. Called before every key and every draw.
    fn sync(&self, model: &Model)
    {
        let Some(place) = self.place(model) else {
            return;
        };
        let key = (model.stop_generation, model.selected_frame, place);
        let mut placed = self.placed.borrow_mut();
        if placed.as_ref() == Some(&key) {
            return;
        }
        if let Some(line) = key.2.line {
            self.cursor.set(line);
            self.center.set(true);
        }
        *placed = Some(key);
    }

    /// Whether the selected frame has no source to show: no file, no line, or a file that
    /// cannot be read.
    fn source_missing(&self, model: &Model) -> bool
    {
        match self.place(model) {
            Some(place) if place.line.is_some() => self.cache.get(&Self::resolve(model, &place.file)).is_none(),
            _ => true,
        }
    }

    /// Rows the entry banner takes at the top of the pane: one at the stop a launch starts in
    /// while the selected frame has no source, else none.
    fn banner_rows(&self, model: &Model) -> u16
    {
        u16::from(statusbar::at_entry(model) && model.task.is_none() && self.source_missing(model))
    }

    /// Draw the entry banner on the first row of `area` and return the rows below it.
    fn render_banner(view: &View<'_>, area: Rect, buf: &mut Buffer) -> Rect
    {
        let text = format!(
            " stopped at program entry, before main {} :break main then c, or o to open a source file",
            view.glyphs.separator
        );
        let line = fit(&text, usize::from(area.width), view.glyphs.ellipsis);
        Line::styled(line, view.style(Role::CurrentLine)).render(Rect::new(area.x, area.y, area.width, 1), buf);
        Rect::new(area.x, area.y + 1, area.width, area.height - 1)
    }

    /// Whether the disassembly is wanted for the selected frame: `D` is on, or the frame has
    /// no source.
    fn wants_disasm(&self, model: &Model) -> bool
    {
        // An inspected async task's frame has no pc of its own: there is nothing to decode.
        model.run != RunState::Starting && model.task.is_none() && (self.disasm_mode || self.source_missing(model))
    }

    /// Whether the pane shows the disassembly: wanted, and its listing is here.
    fn shows_disasm(&self, model: &Model) -> bool
    {
        self.wants_disasm(model) && self.disasm.ready(model)
    }

    /// The path to read the file from: as named when absolute, else under the program's
    /// working directory, else as named (relative to ferros's own).
    fn resolve(model: &Model, file: &str) -> PathBuf
    {
        let path = Path::new(file);
        if path.is_absolute() {
            return path.to_owned();
        }
        match roots(model).first() {
            Some(root) => root.join(path),
            None => path.to_owned(),
        }
    }

    /// The title detail: the short path, then `program running` or `program exited`.
    fn title_detail(model: &Model, place: &Place, separator: &str) -> String
    {
        let mut detail = display_path(&place.file, &roots(model));
        match model.run {
            RunState::Running => {
                let _ = write!(detail, " {separator} program running");
            }
            RunState::Exited => {
                let _ = write!(detail, " {separator} program exited");
            }
            RunState::Starting | RunState::Stopped => {}
        }
        detail
    }

    /// Whether `file`, shown at `place`, was modified after the image that holds the frame was
    /// built. Only the frame's own file is compared: another file shown with [`Pane::show`]
    /// may be built into another image.
    fn stale(model: &Model, place: &Place, file: &SourceFile) -> bool
    {
        if model.run == RunState::Running {
            return false;
        }
        let roots = roots(model);
        if !Self::frame_place(model).is_some_and(|frame| same_file(&frame.file, &place.file, &roots)) {
            return false;
        }
        newer_than(file.modified, frame_image_modified(model))
    }

    /// The first line to show so `cursor` is in a view of `height` rows over `lines` lines:
    /// centered when `center`, otherwise the last top, scrolled just enough.
    fn top_for(&self, cursor: u32, lines: u32, height: u32, center: bool) -> u32
    {
        let height = height.max(1);
        let last_top = lines.saturating_sub(height).saturating_add(1).max(1);
        let top = if center {
            cursor.saturating_sub(height / 2).max(1)
        } else {
            let top = self.top.get().max(1);
            if cursor < top {
                cursor
            } else if cursor >= top + height {
                cursor + 1 - height
            } else {
                top
            }
        };
        top.min(last_top).max(1)
    }

    fn render_file(&self, view: &View<'_>, area: Rect, buf: &mut Buffer, place: &Place, file: &SourceFile)
    {
        let model = view.model;
        let glyphs = view.glyphs;
        let lines = file.len().max(1);
        let cursor = self.cursor.get().clamp(1, lines);
        let center = self.center.get();
        let top = self.top_for(cursor, lines, u32::from(area.height), center);
        self.top.set(top);
        self.center.set(false);
        self.height.set(area.height);
        let bottom = top.saturating_add(u32::from(area.height)).saturating_sub(1).min(lines);
        *self.window.borrow_mut() = Some((place.file.clone(), top, bottom));

        // While the program runs (or after it ended) the last stop's file stays, dimmed, without `▶`.
        let running = model.run != RunState::Stopped;
        let frame_line = Self::current_line(model, place);
        let current = frame_line.filter(|_| !running);
        let number_width = digits(lines);
        let marks = gutter_marks(&model.breakpoints, &place.file, &roots(model), glyphs);
        let dim = view.style(Role::Dim);
        // Color only the visible lines. The lines above the window are scanned for a block
        // comment or raw string that has not closed yet.
        let color_rust = !running && is_rust(&place.file);
        let highlighted = if color_rust {
            let start = usize::try_from(top - 1).unwrap_or(0);
            let end = (start + usize::from(area.height)).min(file.lines.len());
            syntax::tokenize_window(
                file.lines[..start].iter().map(String::as_str),
                file.lines[start..end].iter().map(String::as_str),
            )
        } else {
            Vec::new()
        };
        for row in 0..area.height {
            let line = top + u32::from(row);
            let Some(text) = file.line(line) else {
                break;
            };
            let is_current = current == Some(line);
            // `›` only where the cursor left the frame's line.
            let is_cursor = line == cursor && frame_line != Some(cursor);
            let (mark, mark_role) = marks.iter().find(|(at, ..)| *at == line).map_or_else(
                || {
                    if self.code.is_code(&place.file, line) {
                        (glyphs.code, Role::Dim)
                    } else {
                        (" ", Role::Normal)
                    }
                },
                |(_, glyph, role)| (*glyph, *role),
            );
            let pointer = if is_current {
                glyphs.current
            } else if is_cursor {
                glyphs.cursor
            } else {
                " "
            };
            let gutter = format!("{pointer} {line:>number_width$}  ");
            let text_width = usize::from(area.width).saturating_sub(1 + gutter.chars().count());
            let (gutter_style, body_style) = if running {
                (dim, dim)
            } else if is_current {
                let style = view.style(Role::CurrentLine);
                (style, style)
            } else {
                (view.style(Role::Normal), view.style(Role::Normal))
            };
            let body = if color_rust && !is_current {
                let tokens = highlighted.get(usize::from(row)).map_or(&[][..], Vec::as_slice);
                paint(text, tokens, text_width, glyphs.ellipsis, |role| view.style(role))
            } else {
                vec![Span::styled(fit(text, text_width, glyphs.ellipsis), body_style)]
            };
            let mark_style = if running { dim } else { view.style(mark_role) };
            let mut spans = vec![Span::styled(mark, mark_style), Span::styled(gutter, gutter_style)];
            spans.extend(body);
            let mut row_line = Line::from(spans);
            if is_cursor && !is_current {
                row_line = row_line.patch_style(Style::new().add_modifier(Modifier::UNDERLINED));
            }
            let y = area.y + row;
            row_line.render(Rect::new(area.x, y, area.width, 1), buf);
        }
    }

    /// The no-source view: the frame's function and address, why there is no source, and how
    /// to reach a frame with source.
    fn render_missing(&self, view: &View<'_>, area: Rect, buf: &mut Buffer, frame: Option<&StackFrame>, reason: &str)
    {
        let dim = view.style(Role::Dim);
        let mut lines = Vec::new();
        if let Some(frame) = frame {
            let name = frame.symbol.as_ref().map_or("??", |symbol| symbol.display_name());
            lines.push(Line::raw(format!(" {name}")));
            lines.push(Line::styled(format!(" at {}", frame.pc), dim));
            lines.push(Line::default());
        }
        lines.push(Line::styled(format!(" {reason}"), dim));
        if frame.is_some() {
            lines.push(Line::styled(" :frame / u to a frame with source", dim));
        }
        if let Some(error) = self.disasm.error(view.model) {
            lines.push(Line::styled(format!(" no disassembly: {error}"), dim));
        }
        Paragraph::new(lines).render(area, buf);
    }
}

impl Pane for SourcePane
{
    fn id(&self) -> PaneId
    {
        PaneId::Source
    }

    fn detail(&self, view: &View<'_>) -> Option<String>
    {
        if self.shows_disasm(view.model) {
            return self.disasm.detail(view);
        }
        let place = self.place(view.model)?;
        Some(Self::title_detail(view.model, &place, view.glyphs.separator))
    }

    fn footer(&self, view: &View<'_>) -> Option<String>
    {
        if self.shows_disasm(view.model) {
            return self.disasm.footer(view);
        }
        let place = self.place(view.model)?;
        let file = self.cache.get(&Self::resolve(view.model, &place.file))?;
        self.sync(view.model);
        let cursor = self.cursor.get();
        let shown = if file.len() == 0 { 0 } else { cursor.clamp(1, file.len()) };
        let position = format!("{shown}/{}", file.len());
        if Self::stale(view.model, &place, &file) {
            Some(format!(
                "source is newer than the binary {} {position}",
                view.glyphs.separator
            ))
        } else {
            Some(position)
        }
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let model = view.model;
        self.sync(model);
        if model.run == RunState::Starting {
            Paragraph::new(Line::styled(" waiting for the program to stop", view.style(Role::Dim))).render(area, buf);
            return;
        }
        self.drew_disasm.set(self.wants_disasm(model));
        let area = if self.banner_rows(model) > 0 {
            let below = Self::render_banner(view, area, buf);
            if below.height == 0 {
                return;
            }
            below
        } else {
            area
        };
        if self.shows_disasm(model) {
            self.disasm.render(view, area, buf);
            return;
        }
        let frame = model.frame().filter(|_| model.task.is_none());
        let Some(place) = self.place(model) else {
            let reason = if frame.is_some() {
                "no source for this frame"
            } else {
                "no frame to show"
            };
            self.render_missing(view, area, buf, frame, reason);
            return;
        };
        if place.line.is_none() {
            // A file without a line (DWARF line 0): no line to show or move the cursor from.
            self.render_missing(view, area, buf, frame, "no line information for this frame");
            return;
        }
        let path = Self::resolve(model, &place.file);
        if let Some(file) = self.cache.get(&path) {
            self.render_file(view, area, buf, &place, &file);
        } else {
            let reason = format!(
                "no source for this frame (cannot read {})",
                display_path(&place.file, &roots(model))
            );
            self.render_missing(view, area, buf, frame, &reason);
        }
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return KeyOutcome::Ignored;
        }
        self.sync(model);
        if key.code == KeyCode::Char('D') {
            self.disasm_mode = !self.disasm_mode;
            self.drew_disasm.set(self.wants_disasm(model));
            return KeyOutcome::Handled(Vec::new());
        }
        if self.shows_disasm(model) {
            return self.disasm.handle_key(key, model);
        }
        let Some(place) = self.place(model).filter(|place| place.line.is_some()) else {
            return KeyOutcome::Ignored;
        };
        let lines = self
            .cache
            .get(&Self::resolve(model, &place.file))
            .map_or_else(|| self.cursor.get().max(1), |file| file.len().max(1));
        let page = u32::from(self.height.get().saturating_sub(1).max(1));
        let cursor = self.cursor.get().clamp(1, lines);
        let moved = match key.code {
            KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1).max(1),
            KeyCode::Down | KeyCode::Char('j') => cursor.saturating_add(1).min(lines),
            KeyCode::PageUp => cursor.saturating_sub(page).max(1),
            KeyCode::PageDown => cursor.saturating_add(page).min(lines),
            KeyCode::Home | KeyCode::Char('g') => 1,
            KeyCode::End | KeyCode::Char('G') => lines,
            KeyCode::Char('.') => {
                // Back to the frame's file, if a breakpoint's was shown.
                if self.shown.borrow_mut().take().is_some() {
                    *self.placed.borrow_mut() = None;
                    self.sync(model);
                    return KeyOutcome::Handled(Vec::new());
                }
                if let Some(line) = place.line {
                    self.center.set(true);
                    line
                } else {
                    cursor
                }
            }
            _ => return KeyOutcome::Ignored,
        };
        self.cursor.set(moved);
        KeyOutcome::Handled(Vec::new())
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.cache.len() + self.code.footprint() + self.disasm.footprint()
    }

    fn help(&self) -> &'static [Help]
    {
        HELP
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
            Update::Disassembly { .. } => self.disasm.engine(update),
            Update::CodeLines { file, lines, .. } => self.code.answered(file, lines),
            // Inspecting a task, or another of its frames, goes back to the frame's file.
            Update::TaskSelected { .. } | Update::AsyncFrame { .. } => {
                *self.shown.borrow_mut() = None;
                true
            }
            // A pending breakpoint resolved: an image loaded and may add code to a file.
            Update::BreakpointChanged(breakpoint) if breakpoint.pending.is_none() => {
                self.code.clear();
                true
            }
            _ => false,
        }
    }

    fn wants(&mut self, model: &Model) -> Vec<Cmd>
    {
        if model.run != RunState::Stopped {
            return Vec::new();
        }
        let mut wants = if self.drew_disasm.get() && self.wants_disasm(model) {
            self.disasm.wants(model)
        } else {
            Vec::new()
        };
        let window = self.window.borrow().clone();
        let Some((file, start, end)) = window else {
            return wants;
        };
        // Only the file still shown: a stale window is asked at the next draw.
        if self.place(model).is_none_or(|place| place.file != file) {
            return wants;
        }
        wants.extend(self.code.want(&file, start, end, model.stop_generation));
        wants
    }

    fn click(&mut self, at: Position, model: &Model) -> KeyOutcome
    {
        self.sync(model);
        // The entry banner's row is not a line: rows below it count from it.
        let banner = self.banner_rows(model);
        if at.y < banner {
            return KeyOutcome::Handled(Vec::new());
        }
        let at = Position::new(at.x, at.y - banner);
        if self.shows_disasm(model) {
            return self.disasm.click(at, model);
        }
        let window = self.window.borrow().clone();
        // Only a line of the file the last draw showed.
        let Some((file, top, bottom)) = window.filter(|(file, ..)| {
            self.place(model)
                .is_some_and(|place| place.line.is_some() && place.file == *file)
        }) else {
            return KeyOutcome::Handled(Vec::new());
        };
        let line = top.saturating_add(u32::from(at.y));
        if line > bottom {
            return KeyOutcome::Handled(Vec::new());
        }
        self.cursor.set(line);
        let lines = self
            .cache
            .get(&Self::resolve(model, &file))
            .map_or(bottom, |source| source.len().max(1));
        // The mark, the pointer, a space and the line number.
        let gutter = 3 + digits(lines);
        let editable = !matches!(model.run, RunState::Starting | RunState::Exited);
        if usize::from(at.x) < gutter && editable {
            return KeyOutcome::Handled(vec![Cmd::ToggleBreakpoint { file: file.into(), line }]);
        }
        KeyOutcome::Handled(Vec::new())
    }

    fn breakpoint_address(&self, model: &Model) -> Option<u64>
    {
        if self.shows_disasm(model) {
            self.disasm.cursor_address(model)
        } else {
            None
        }
    }

    fn breakpoint_line(&self, model: &Model) -> Option<(String, u32)>
    {
        self.sync(model);
        let place = self.place(model)?;
        let line = place.line?;
        // The cursor, once a draw or key placed it; otherwise the frame's line.
        let cursor = self.cursor.get();
        let line = if cursor == 0 { line } else { cursor };
        // The file as the debug info names it: what the line table matches.
        Some((place.file, line))
    }

    fn show(&mut self, file: &str, line: u32, model: &Model) -> bool
    {
        let place = Place {
            file: file.to_owned(),
            line: Some(line),
        };
        let (stop_generation, frame) = (model.stop_generation, model.selected_frame);
        *self.shown.borrow_mut() = Some((stop_generation, frame, place.clone()));
        // Placed already: the next draw keeps this cursor instead of the frame's line.
        *self.placed.borrow_mut() = Some((stop_generation, frame, place));
        self.cursor.set(line);
        self.center.set(true);
        true
    }
}

// ---- Paths ----

/// The directories a short path is relative to: the launched program's working directory,
/// then the Cargo workspace above the program (`<root>/target/<profile>/<program>`). An
/// attached program's path is the main executable in the image list.
pub fn roots(model: &Model) -> Vec<PathBuf>
{
    program_roots(model.status.as_ref().and_then(|status| status.target.as_ref()), &model.images)
}

/// [`roots`] of the program `target`, whose loaded images are `images`.
pub fn program_roots(target: Option<&Target>, images: &[LoadedImage]) -> Vec<PathBuf>
{
    let mut roots = Vec::new();
    let program = match target {
        Some(Target::Launch(spec)) => {
            if let Some(cwd) = &spec.cwd {
                roots.push(cwd.clone());
            }
            spec.program.as_path()
        }
        Some(Target::Attach(_)) => match images.iter().find(|image| image.role == ImageRole::MainExecutable) {
            Some(image) => image.path.as_path(),
            None => return roots,
        },
        None => return roots,
    };
    let workspace = program
        .ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "target"))
        .and_then(Path::parent);
    if let Some(workspace) = workspace
        && !roots.iter().any(|root| root == workspace)
    {
        roots.push(workspace.to_owned());
    }
    roots
}

/// `file` for a title: `std/…` for the standard library, relative to the first of `roots`
/// it is under, otherwise as named.
pub fn display_path(file: &str, roots: &[PathBuf]) -> String
{
    for marker in ["/library/std/", "/library/core/", "/library/alloc/"] {
        if let Some((_, rest)) = file.split_once(marker) {
            let krate = marker.strip_prefix("/library/").unwrap_or(marker);

            let rest = rest.strip_prefix("src/").unwrap_or(rest);
            return format!("{krate}{rest}");
        }
    }
    let path = Path::new(file);
    roots
        .iter()
        .find_map(|root| path.strip_prefix(root).ok())
        .map_or_else(|| file.to_owned(), |relative| relative.display().to_string())
}

/// When the file of the image that holds the selected frame was last modified: the loaded
/// image the frame's pc is in, else (no image list) the launched program.
fn frame_image_modified(model: &Model) -> Option<SystemTime>
{
    let path = match model.frame().and_then(|frame| image_at(&model.images, frame.pc)) {
        Some(image) => image.path.clone(),
        None if model.images.is_empty() => match model.status.as_ref()?.target.as_ref()? {
            Target::Launch(spec) => spec.program.clone(),
            Target::Attach(_) => return None,
        },
        None => return None,
    };
    std::fs::metadata(path).ok()?.modified().ok()
}

/// The image `pc` is in: the one loaded at the highest address at or below it. The list has
/// no image sizes; an image starts at its load address.
fn image_at(images: &[LoadedImage], pc: ferros_controller::Address) -> Option<&LoadedImage>
{
    images
        .iter()
        .filter(|image| image.load_address <= pc)
        .max_by_key(|image| image.load_address)
}

/// Whether a source file modified at `source` was edited after the binary was built at `binary`.
fn newer_than(source: Option<SystemTime>, binary: Option<SystemTime>) -> bool
{
    matches!((source, binary), (Some(source), Some(binary)) if source > binary)
}

// ---- Gutter ----

/// The gutter mark of each line of `file` that has a breakpoint: `(line, glyph, role)`.
fn gutter_marks(
    breakpoints: &[LogicalBreakpoint],
    file: &str,
    roots: &[PathBuf],
    glyphs: &'static Glyphs,
) -> Vec<(u32, &'static str, Role)>
{
    let mut marks: Vec<(u32, &'static str, Role, u8)> = Vec::new();
    for breakpoint in breakpoints {
        let (glyph, role) = super::breakpoints::mark(breakpoint, glyphs);
        let mut lines: Vec<u32> = breakpoint
            .sites
            .iter()
            .filter(|site| site.position.file.as_deref().is_some_and(|at| same_file(at, file, roots)))
            .filter_map(|site| site.position.line)
            .collect();
        if lines.is_empty()
            && let ferros_controller::BreakpointLocation::Line { file: asked, line } = &breakpoint.location
            && same_file(asked, file, roots)
        {
            lines.push(*line);
        }
        let rank = mark_rank(breakpoint);
        for line in lines {
            match marks.iter_mut().find(|(at, ..)| *at == line) {
                // Several breakpoints on one line: show the one most likely to stop there.
                Some(mark) if rank > mark.3 => *mark = (line, glyph, role, rank),
                Some(_) => {}
                None => marks.push((line, glyph, role, rank)),
            }
        }
    }
    marks.into_iter().map(|(line, glyph, role, _)| (line, glyph, role)).collect()
}

/// How strongly a breakpoint's mark claims its line: a plain resolved breakpoint stops for
/// sure, then a conditional one, a logpoint, a pending one, and a disabled one last.
fn mark_rank(breakpoint: &LogicalBreakpoint) -> u8
{
    if !breakpoint.enabled {
        0
    } else if breakpoint.pending.is_some() || breakpoint.sites.is_empty() {
        1
    } else if breakpoint.log_message.is_some() {
        2
    } else if breakpoint.condition.is_some() || breakpoint.hit_condition.is_some() {
        3
    } else {
        4
    }
}

/// Whether two names of a source file are the same file: equal, or one is relative and names
/// the other under one of `roots` (`src/lib.rs` and `/work/src/lib.rs` when `/work` is a
/// root). A bare suffix is not enough: `src/lib.rs` must not match every crate's `lib.rs`.
fn same_file(a: &str, b: &str, roots: &[PathBuf]) -> bool
{
    let (a, b) = (Path::new(a), Path::new(b));
    if a == b {
        return true;
    }
    let (relative, absolute) = match (a.is_absolute(), b.is_absolute()) {
        (false, true) => (a, b),
        (true, false) => (b, a),
        _ => return false,
    };
    roots.iter().any(|root| root.join(relative) == absolute)
}

/// How many decimal digits `n` has.
fn digits(n: u32) -> usize
{
    n.checked_ilog10().map_or(1, |log| log as usize + 1)
}

/// Whether `file` is Rust source. The tokenizer knows Rust only; other files stay plain.
fn is_rust(file: &str) -> bool
{
    Path::new(file).extension().is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
}

// ---- Text ----

/// How many columns `ch` takes when the cursor is already at `column`.
fn cell_width(ch: char, column: usize) -> usize
{
    if ch == '\t' {
        TAB_WIDTH - column % TAB_WIDTH
    } else if ch.is_control() {
        1
    } else {
        UnicodeWidthChar::width(ch).unwrap_or(0)
    }
}

/// `text` with tabs expanded to [`TAB_WIDTH`], cut to `width` cells with `ellipsis` as the
/// last cell when it is longer. Control characters are shown as `?`, never sent to the
/// terminal.
fn fit(text: &str, width: usize, ellipsis: &str) -> String
{
    if width == 0 {
        return String::new();
    }
    let room = width.saturating_sub(UnicodeWidthStr::width(ellipsis));
    let mut out = String::new();
    // The length of `out` while it is within `room` columns: where a long line is cut.
    let mut kept = 0;
    let mut column = 0;
    for ch in text.chars() {
        let cells = cell_width(ch, column);
        if column + cells > width {
            // Longer than the pane: stop reading, cut back to `room` columns, add the ellipsis.
            out.truncate(kept);
            out.push_str(ellipsis);
            return out;
        }
        if ch == '\t' {
            out.extend(std::iter::repeat_n(' ', cells));
        } else {
            out.push(if ch.is_control() { '?' } else { ch });
        }
        column += cells;
        if column <= room {
            kept = out.len();
        }
    }
    out
}

/// [`fit`] with `tokens` applied. The spans joined back together match [`fit`] for the same
/// cut, so coloring does not add, drop or replace a character.
fn paint(text: &str, tokens: &[Token], width: usize, ellipsis: &str, style_of: impl Fn(Role) -> Style)
-> Vec<Span<'static>>
{
    if width == 0 {
        return Vec::new();
    }
    let normal = style_of(Role::Normal);
    let ellipsis_width = UnicodeWidthStr::width(ellipsis);
    let room = width.saturating_sub(ellipsis_width);
    let mut pieces: Vec<(String, Style)> = Vec::new();
    let mut column = 0usize;
    let mut byte_index = 0usize;
    let mut kept_pieces = 0usize;
    let mut kept_len = 0usize;
    for ch in text.chars() {
        let cells = cell_width(ch, column);
        if column + cells > width {
            pieces.truncate(kept_pieces);
            if let Some(last) = pieces.last_mut() {
                last.0.truncate(kept_len);
            }
            let style = pieces.last().map_or(normal, |piece| piece.1);
            if ellipsis_width > 0 {
                push_piece(&mut pieces, style, ellipsis);
            }
            return spans(pieces);
        }
        let style = tokens
            .iter()
            .find(|token| byte_index >= token.start && byte_index < token.end)
            .map_or(normal, |token| style_of(token.role));
        push_shown(&mut pieces, style, ch, cells);
        column += cells;
        byte_index += ch.len_utf8();
        if column <= room {
            kept_pieces = pieces.len();
            kept_len = pieces.last().map_or(0, |piece| piece.0.len());
        }
    }
    spans(pieces)
}

fn push_piece(pieces: &mut Vec<(String, Style)>, style: Style, text: &str)
{
    if text.is_empty() {
        return;
    }
    if let Some(last) = pieces.last_mut()
        && last.1 == style
    {
        last.0.push_str(text);
    } else {
        pieces.push((text.to_owned(), style));
    }
}

fn push_shown(pieces: &mut Vec<(String, Style)>, style: Style, ch: char, cells: usize)
{
    if ch == '\t' {
        push_piece(pieces, style, &" ".repeat(cells));
    } else if ch.is_control() {
        push_piece(pieces, style, "?");
    } else {
        let mut text = String::new();
        text.push(ch);
        push_piece(pieces, style, &text);
    }
}

fn spans(pieces: Vec<(String, Style)>) -> Vec<Span<'static>>
{
    pieces.into_iter().map(|(text, style)| Span::styled(text, style)).collect()
}

// ---- Search ----

#[cfg(test)]
pub(crate) mod tests;

impl Searchable for SourcePane
{
    /// The shown file's lines; row `n` is line `n + 1`.
    fn search_rows(&self, model: &Model) -> Vec<String>
    {
        if model.run == RunState::Starting || self.shows_disasm(model) {
            return Vec::new();
        }
        let Some(place) = self.place(model).filter(|place| place.line.is_some()) else {
            return Vec::new();
        };
        self.cache
            .get(&Self::resolve(model, &place.file))
            .map_or_else(Vec::new, |file| file.lines.clone())
    }

    fn search_origin(&self, model: &Model) -> Option<usize>
    {
        self.sync(model);
        let cursor = usize::try_from(self.cursor.get()).ok()?;
        cursor.checked_sub(1)
    }

    /// Put the cursor on the match's line, centered when it was off screen.
    fn reveal(&mut self, row: usize, model: &Model)
    {
        self.sync(model);
        let Ok(line) = u32::try_from(row + 1) else {
            return;
        };
        let top = self.top.get();
        let height = u32::from(self.height.get());
        if line < top || line >= top.saturating_add(height) {
            self.center.set(true);
        }
        self.cursor.set(line);
    }
}
