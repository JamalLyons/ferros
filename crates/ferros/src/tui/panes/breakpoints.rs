//! Pane 5, Breakpoints: every breakpoint and the `catch panic` state.
//!
//! Design: `docs/design/tui.md`, sections 2 ("Panes") and 3 ("Keymap"). A row is
//!
//! ```text
//! ▶ ◐   2  main.rs:113     if step == 3                 10
//! ```
//!
//! the cursor mark, the breakpoint's mark (`●` breakpoint, `◐` conditional, `◆` logpoint,
//! `◌` pending, `○` disabled, as the Source gutter draws them), its id, where it was asked
//! for (a file by its name), its clauses (`hits == 3`, `if …`, `log "…"`) or, while it has no
//! site, `pending:` and the engine's reason, and its hit count. Under the list a
//! `catch panic: on|off` row shows whether a panic stops the program.
//!
//! Keys: `j`/`k` (and arrows, `PgUp`/`PgDn`, `g`/`G`) move; `Space` enables or disables the
//! selected breakpoint; `x` or `Delete` deletes it; `Enter` shows its line in Source. `P`
//! (catch panic) is global ([`super::super::keymap`]). Edits are allowed while the program
//! runs: the controller applies them under one interrupt and resume. During a step the
//! controller refuses them and the message line says so
//! ([`STEP_EDIT_REFUSED`](super::super::driver::STEP_EDIT_REFUSED)).

use std::cell::Cell;
use std::path::Path;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{BreakpointLocation, LogicalBreakpoint};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _};
use unicode_width::UnicodeWidthStr;

use super::super::glyphs::Glyphs;
use super::super::msg::Cmd;
use super::super::pane::{Help, KeyOutcome, Pane, PaneId, View};
use super::super::search::Searchable;
use super::super::state::Model;
use super::super::theme::Role;

/// The line shown when there are no breakpoints.
pub const EMPTY: &str = "(no breakpoints: :break <file:line | function>)";

/// The rows a page move covers before the pane is first drawn.
const DEFAULT_HEIGHT: usize = 10;

/// Columns of the location column at most.
const LOCATION_WIDTH: usize = 24;

/// Columns of the hits column.
const HITS_WIDTH: usize = 5;

const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "move",
    },
    Help {
        keys: "Space",
        action: "enable / disable",
    },
    Help {
        keys: "x",
        action: "delete",
    },
    Help {
        keys: "Enter",
        action: "show source",
    },
    // `P` is global; it is listed where the catch panic row is.
    Help {
        keys: "P",
        action: "catch panic",
    },
];

/// The mark of `breakpoint` and its role: disabled, then pending, logpoint, conditional,
/// plain. The Source gutter and this pane draw the same mark.
#[must_use]
pub fn mark(breakpoint: &LogicalBreakpoint, glyphs: &'static Glyphs) -> (&'static str, Role)
{
    if !breakpoint.enabled {
        (glyphs.disabled, Role::Disabled)
    } else if breakpoint.pending.is_some() || breakpoint.sites.is_empty() {
        (glyphs.pending, Role::Pending)
    } else if breakpoint.log_message.is_some() {
        (glyphs.logpoint, Role::Logpoint)
    } else if breakpoint.condition.is_some() || breakpoint.hit_condition.is_some() {
        (glyphs.conditional, Role::Breakpoint)
    } else {
        (glyphs.breakpoint, Role::Breakpoint)
    }
}

/// Where `breakpoint` is in source: the line it was asked for, or its first site's.
#[must_use]
pub fn source_line(breakpoint: &LogicalBreakpoint) -> Option<(String, u32)>
{
    if let BreakpointLocation::Line { file, line } = &breakpoint.location {
        // A resolved line breakpoint names the full path at its site (the line may slide).
        if let Some(site) = breakpoint.sites.first()
            && let (Some(at), Some(line)) = (&site.position.file, site.position.line)
        {
            return Some((at.clone(), line));
        }
        return Some((file.clone(), *line));
    }
    let site = breakpoint.sites.first()?;
    Some((site.position.file.clone()?, site.position.line?))
}

/// The Breakpoints pane.
#[derive(Debug)]
pub struct BreakpointsPane
{
    /// The selected breakpoint's index in [`Model::breakpoints`].
    cursor: Cell<usize>,
    /// The first row on screen.
    top: Cell<usize>,
    /// Rows the last draw had for breakpoints.
    height: Cell<usize>,
    /// Whether the last draw had a column header above the rows.
    header: Cell<bool>,
}

impl Default for BreakpointsPane
{
    fn default() -> Self
    {
        Self {
            cursor: Cell::new(0),
            top: Cell::new(0),
            height: Cell::new(DEFAULT_HEIGHT),
            header: Cell::new(false),
        }
    }
}

impl BreakpointsPane
{
    /// A pane with the cursor on the first breakpoint.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// The cursor, kept on a breakpoint of `model`.
    fn clamped(&self, model: &Model) -> usize
    {
        let last = model.breakpoints.len().saturating_sub(1);
        let cursor = self.cursor.get().min(last);
        self.cursor.set(cursor);
        cursor
    }

    /// The first row on screen for `height` rows, moved as little as possible so the cursor
    /// is on screen.
    fn top_for(&self, height: usize) -> usize
    {
        let height = height.max(1);
        let cursor = self.cursor.get();
        let mut top = self.top.get();
        if cursor < top {
            top = cursor;
        } else if cursor >= top + height {
            top = cursor + 1 - height;
        }
        self.top.set(top);
        top
    }
}

impl Pane for BreakpointsPane
{
    fn id(&self) -> PaneId
    {
        PaneId::Breakpoints
    }

    fn detail(&self, view: &View<'_>) -> Option<String>
    {
        let count = view.model.breakpoints.len();
        (count > 0).then(|| count.to_string())
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let model = view.model;
        let width = usize::from(area.width);
        let catch = Line::from(vec![
            Span::raw("  catch panic: "),
            Span::styled(
                if model.break_on_panic { "on" } else { "off" },
                view.style(if model.break_on_panic { Role::Normal } else { Role::Dim }),
            ),
        ]);
        // The list, a blank row, then catch panic; the list shrinks first on a short pane.
        let mut lines: Vec<Line<'static>> = Vec::new();
        let list_height = usize::from(area.height).saturating_sub(2).max(1);
        if model.breakpoints.is_empty() {
            lines.push(Line::styled(cut(EMPTY, width, view.glyphs.ellipsis), view.style(Role::Dim)));
        } else {
            let columns = Columns::new(&model.breakpoints, width);
            let has_header = list_height > 1;
            let rows = if has_header { list_height - 1 } else { list_height };
            self.height.set(rows);
            self.header.set(has_header);
            let cursor = self.clamped(model);
            let top = self.top_for(rows);
            if has_header {
                lines.push(Line::styled(columns.header(), view.style(Role::Dim)));
            }
            for (index, breakpoint) in model.breakpoints.iter().enumerate().skip(top).take(rows) {
                lines.push(row_line(view, &columns, breakpoint, index == cursor));
            }
        }
        if usize::from(area.height) > lines.len() + 1 {
            lines.push(Line::default());
        }
        lines.push(catch);
        Paragraph::new(lines).render(area, buf);
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) || model.breakpoints.is_empty() {
            return KeyOutcome::Ignored;
        }
        let cursor = self.clamped(model);
        let last = model.breakpoints.len() - 1;
        let page = self.height.get().max(1);
        let moved = match key.code {
            KeyCode::Up | KeyCode::Char('k') => cursor.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => (cursor + 1).min(last),
            KeyCode::PageUp => cursor.saturating_sub(page),
            KeyCode::PageDown => (cursor + page).min(last),
            KeyCode::Home | KeyCode::Char('g') => 0,
            KeyCode::End | KeyCode::Char('G') => last,
            KeyCode::Char(' ') => {
                let breakpoint = &model.breakpoints[cursor];
                return KeyOutcome::Handled(vec![Cmd::SetBreakpointEnabled {
                    id: breakpoint.id,
                    enabled: !breakpoint.enabled,
                }]);
            }
            KeyCode::Char('x') | KeyCode::Delete => {
                return KeyOutcome::Handled(vec![Cmd::DeleteBreakpoint(model.breakpoints[cursor].id)]);
            }
            KeyCode::Enter => {
                return match source_line(&model.breakpoints[cursor]) {
                    Some((file, line)) => KeyOutcome::Show { file, line },
                    None => KeyOutcome::Handled(Vec::new()),
                };
            }
            _ => return KeyOutcome::Ignored,
        };
        self.cursor.set(moved);
        KeyOutcome::Handled(Vec::new())
    }

    /// A click selects the breakpoint on the row.
    fn click(&mut self, at: Position, model: &Model) -> KeyOutcome
    {
        let header = usize::from(self.header.get());
        let Some(row) = usize::from(at.y).checked_sub(header) else {
            return KeyOutcome::Handled(Vec::new());
        };
        let index = self.top.get() + row;
        if row < self.height.get() && index < model.breakpoints.len() {
            self.cursor.set(index);
        }
        KeyOutcome::Handled(Vec::new())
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
}

/// The widths of the location and detail columns for a pane `width` wide.
struct Columns
{
    id: usize,
    location: usize,
    detail: usize,
}

impl Columns
{
    /// `▶ ●  id  location  detail  hits`: the id and hits columns fit the widest value, the
    /// location fits the longest (at most [`LOCATION_WIDTH`]), the detail takes the rest.
    fn new(breakpoints: &[LogicalBreakpoint], width: usize) -> Self
    {
        let id = breakpoints
            .iter()
            .map(|breakpoint| breakpoint.id.to_string().len())
            .max()
            .unwrap_or(1)
            .max(2);
        let location = breakpoints
            .iter()
            .map(|breakpoint| location_text(breakpoint).width())
            .max()
            .unwrap_or(0)
            .clamp("location".len(), LOCATION_WIDTH);
        // `▶ ● ` + id + two spaces + location + two spaces + detail + space + hits.
        let fixed = 4 + id + 2 + location + 2 + 1 + HITS_WIDTH;
        Self {
            id,
            location,
            detail: width.saturating_sub(fixed),
        }
    }

    fn header(&self) -> String
    {
        format!(
            "    {:>id$}  {:<location$}  {:<detail$} {:>HITS_WIDTH$}",
            "id",
            "location",
            "condition / message",
            "hits",
            id = self.id,
            location = self.location,
            detail = self.detail,
        )
    }
}

/// One breakpoint's row.
fn row_line(view: &View<'_>, columns: &Columns, breakpoint: &LogicalBreakpoint, selected: bool) -> Line<'static>
{
    let glyphs = view.glyphs;
    let (mark, mark_role) = mark(breakpoint, glyphs);
    let pointer = if selected { glyphs.current } else { " " };
    let location = cut(&location_text(breakpoint), columns.location, glyphs.ellipsis);
    let detail = cut(&detail_text(breakpoint), columns.detail, glyphs.ellipsis);
    let rest = format!(
        " {:>id$}  {}  {} {:>HITS_WIDTH$}",
        // The id's `Display` ignores width: pad its number.
        breakpoint.id.raw(),
        pad(&location, columns.location),
        pad(&detail, columns.detail),
        breakpoint.hit_count,
        id = columns.id,
    );
    let text_role = if selected {
        Role::Selection
    } else if breakpoint.enabled {
        Role::Normal
    } else {
        Role::Dim
    };
    let mark_role = if selected { Role::Selection } else { mark_role };
    Line::from(vec![
        Span::styled(format!("{pointer} "), view.style(text_role)),
        Span::styled(mark, view.style(mark_role)),
        Span::styled(rest, view.style(text_role)),
    ])
}

/// Where the breakpoint was asked for: `main.rs:206` (the file's name), a function, or an
/// address.
fn location_text(breakpoint: &LogicalBreakpoint) -> String
{
    match &breakpoint.location {
        BreakpointLocation::Line { file, line } => {
            let name = Path::new(file).file_name().and_then(|name| name.to_str()).unwrap_or(file);
            format!("{name}:{line}")
        }
        location => location.to_string(),
    }
}

/// `pending: <reason>` while it has no site, otherwise its clauses (`hits == 3  if … log "…"`),
/// or `disabled` for a disabled breakpoint without any.
fn detail_text(breakpoint: &LogicalBreakpoint) -> String
{
    if let Some(reason) = &breakpoint.pending {
        return format!("pending: {reason}");
    }
    let mut clauses = Vec::new();
    if let Some(hits) = &breakpoint.hit_condition {
        clauses.push(format!("hits {hits}"));
    }
    if let Some(condition) = &breakpoint.condition {
        clauses.push(format!("if {condition}"));
    }
    if let Some(message) = &breakpoint.log_message {
        clauses.push(format!("log \"{message}\""));
    }
    if clauses.is_empty() && !breakpoint.enabled {
        return "disabled".to_owned();
    }
    clauses.join("  ")
}

/// `text` cut to `width` columns, the cut end replaced with `ellipsis`.
fn cut(text: &str, width: usize, ellipsis: &str) -> String
{
    if text.width() <= width {
        return text.to_owned();
    }
    let room = width.saturating_sub(ellipsis.width());
    let mut out = String::new();
    let mut used = 0;
    for ch in text.chars() {
        let cells = unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0);
        if used + cells > room {
            break;
        }
        out.push(ch);
        used += cells;
    }
    if width >= ellipsis.width() {
        out.push_str(ellipsis);
    }
    out
}

/// `text` padded with spaces to `width` columns.
fn pad(text: &str, width: usize) -> String
{
    let mut out = text.to_owned();
    out.extend(std::iter::repeat_n(' ', width.saturating_sub(text.width())));
    out
}

impl Searchable for BreakpointsPane
{
    /// Each breakpoint's id, location and clauses.
    fn search_rows(&self, model: &Model) -> Vec<String>
    {
        model
            .breakpoints
            .iter()
            .map(|breakpoint| {
                format!(
                    "{}  {}  {}",
                    breakpoint.id.raw(),
                    location_text(breakpoint),
                    detail_text(breakpoint)
                )
            })
            .collect()
    }

    fn search_origin(&self, model: &Model) -> Option<usize>
    {
        (!model.breakpoints.is_empty()).then(|| self.clamped(model))
    }

    fn reveal(&mut self, row: usize, _model: &Model)
    {
        self.cursor.set(row);
    }
}

#[cfg(test)]
mod tests;
