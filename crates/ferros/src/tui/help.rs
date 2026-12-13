//! The help overlay (`?`) and the key-hints line.
//!
//! Design: `docs/design/tui.md`, "80×24, help overlay" and "Keymap (normal mode)". Both are
//! generated, never written by hand, so they cannot drift from the bindings: the global keys
//! come from [`keymap::SECTIONS`] and [`Keymap::help`] (so a key the config file rebinds shows), a pane's keys from [`Pane::help`].
//!
//! - **Overlay.** `?` opens a `Keys` box over the body: the focused pane's keys first, then
//!   the global sections, then a note that `Shift`-drag selects text while the mouse is on.
//!   `:help` opens it with a `Commands` section too: the commands the TUI adds
//!   ([`commands::OVERLAY`]) and a note that every REPL command works after `:`.
//!   Sections flow into as many columns as the width allows; what does not fit scrolls with
//!   `↑↓`/`jk`, `PgUp`/`PgDn`, `g`/`G` or the wheel. `Esc`, `?` or `q` close it.
//! - **Hints line.** The keys that act in the current state, most useful first, cut to the
//!   width by dropping the least useful: `? help` and `q quit` always stay.
//!
//! [`Pane::help`]: super::pane::Pane::help

use std::cell::Cell;
use std::fmt::Write as _;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::buffer::Buffer;
use ratatui::layout::{Margin, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Widget as _};
use unicode_width::UnicodeWidthStr as _;

use super::commands;
use super::glyphs::Glyphs;
use super::keymap::{self, Action, Keymap};
use super::modal::LostModal;
use super::pane::{Help, PaneId};
use super::state::RunState;
use super::theme::{Role, Theme};

/// The note the overlay adds while the mouse is on: capture blocks the terminal's own
/// selection, and most terminals pass `Shift`-drag through.
pub const SHIFT_DRAG: &str = "Shift-drag selects text while the mouse is on";

/// Columns between two overlay columns.
const GAP: usize = 3;

/// The open help overlay.
#[derive(Debug)]
pub struct HelpOverlay
{
    /// The pane focused when `?` was pressed: its keys come first.
    pub pane: PaneId,
    /// Opened by `:help`: list the commands too.
    pub commands: bool,
    /// The first line shown.
    scroll: usize,
    /// The rows the last draw showed, for paging and clamping.
    page: Cell<usize>,
    /// The last line `scroll` may reach at the last draw's size.
    max_scroll: Cell<usize>,
}

impl HelpOverlay
{
    /// The overlay for `pane`'s keys, scrolled to the top.
    #[must_use]
    pub const fn new(pane: PaneId) -> Self
    {
        Self {
            pane,
            commands: false,
            scroll: 0,
            page: Cell::new(1),
            max_scroll: Cell::new(usize::MAX),
        }
    }

    /// The overlay `:help` opens: `pane`'s keys and the command list.
    #[must_use]
    pub const fn with_commands(pane: PaneId) -> Self
    {
        let mut overlay = Self::new(pane);
        overlay.commands = true;
        overlay
    }

    /// The first line shown.
    #[cfg(test)]
    #[must_use]
    pub const fn scroll(&self) -> usize
    {
        self.scroll
    }

    /// Scroll by `lines` (negative: up), within what the last draw could show.
    pub fn scroll_by(&mut self, lines: isize)
    {
        self.scroll = self.scroll.saturating_add_signed(lines).min(self.max_scroll.get());
    }

    /// Act on a scrolling key; returns whether it was one.
    pub fn key(&mut self, key: KeyEvent) -> bool
    {
        if key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return false;
        }
        let page = isize::try_from(self.page.get().max(1)).unwrap_or(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.scroll_by(-1),
            KeyCode::Down | KeyCode::Char('j') => self.scroll_by(1),
            KeyCode::PageUp => self.scroll_by(-page),
            KeyCode::PageDown => self.scroll_by(page),
            KeyCode::Home | KeyCode::Char('g') => self.scroll = 0,
            KeyCode::End | KeyCode::Char('G') => self.scroll = self.max_scroll.get(),
            _ => return false,
        }
        true
    }

    /// Draw the overlay listing `help` over `body`.
    pub fn render(&self, help: &Content<'_>, body: Rect, buf: &mut Buffer)
    {
        let inside = body.inner(Margin::new(2, 1));
        let inside = if inside.width < 30 || inside.height < 5 {
            body
        } else {
            inside
        };
        let inner_width = usize::from(inside.width.saturating_sub(2));
        let lines = help.lines(inner_width);
        let content_width = lines.iter().map(Line::width).max().unwrap_or(0);
        let width = u16::try_from(content_width + 2).unwrap_or(u16::MAX).min(inside.width);
        let height = u16::try_from(lines.len() + 2).unwrap_or(u16::MAX).min(inside.height);
        let area = Rect {
            x: inside.x + (inside.width - width) / 2,
            y: inside.y + (inside.height - height) / 2,
            width,
            height,
        };
        let page = usize::from(height.saturating_sub(2));
        let max_scroll = lines.len().saturating_sub(page);
        self.page.set(page);
        self.max_scroll.set(max_scroll);
        let scroll = self.scroll.min(max_scroll);

        let theme = help.theme;
        let mut footer = String::from(" ");
        if scroll > 0 {
            let _ = write!(footer, "{}{scroll} ", help.glyphs.up);
        }
        let below = max_scroll - scroll;
        if below > 0 {
            let _ = write!(footer, "{}{below} ", help.glyphs.down);
        }
        footer.push_str("Esc closes ");
        let block = Block::bordered()
            .border_set(help.glyphs.focused_border)
            .border_style(theme.style(Role::Focus))
            .title(Line::styled(" Keys ", theme.style(Role::Focus)))
            .title_bottom(Line::styled(footer, theme.style(Role::Focus)).right_aligned());
        Clear.render(area, buf);
        let inner = block.inner(area);
        block.render(area, buf);
        Paragraph::new(lines.into_iter().skip(scroll).take(page).collect::<Vec<_>>()).render(inner, buf);
    }
}

/// What the overlay lists: the focused pane's keys and whether the mouse note shows.
#[derive(Debug, Clone, Copy)]
pub struct Content<'a>
{
    /// The focused pane.
    pub pane: PaneId,
    /// Its keys ([`Pane::help`](super::pane::Pane::help)).
    pub pane_help: &'a [Help],
    /// Mouse capture is on: add [`SHIFT_DRAG`].
    pub mouse: bool,
    /// List the commands the TUI adds and [`commands::REPL_NOTE`] (`:help`).
    pub commands: bool,
    /// Role to style.
    pub theme: Theme,
    /// The glyph set.
    pub glyphs: &'static Glyphs,
    /// The global keys.
    pub keymap: &'a Keymap,
}

/// One section of the overlay: a title and its key lines, with their width.
struct Section
{
    rows: Vec<(Vec<Span<'static>>, usize)>,
    width: usize,
}

impl Section
{
    fn new(title: &str, entries: impl IntoIterator<Item = Help>, theme: Theme, glyphs: &Glyphs) -> Option<Self>
    {
        let entries: Vec<Help> = entries.into_iter().collect();
        if entries.is_empty() {
            return None;
        }
        let keys_width = entries.iter().map(|help| help.keys.width()).max().unwrap_or(0);
        let mut rows = vec![(
            vec![Span::styled(title.to_owned(), theme.style(Role::CurrentLine))],
            title.width(),
        )];
        for Help { keys, action } in entries {
            let pad = " ".repeat(keys_width - keys.width());
            let width = 1 + keys_width + 2 + action.width();
            rows.push((
                vec![
                    Span::raw(" "),
                    Span::styled(glyphs.keys(keys), theme.style(Role::Focus)),
                    Span::raw(format!("{pad}  ")),
                    Span::raw(action),
                ],
                width,
            ));
        }
        let width = rows.iter().map(|(_, width)| *width).max().unwrap_or(0);
        Some(Self { rows, width })
    }

    fn height(&self) -> usize
    {
        self.rows.len()
    }
}

impl Content<'_>
{
    /// Every key line, in order: the pane's keys, then each global section.
    #[cfg(test)]
    #[must_use]
    pub fn entries(&self) -> Vec<Help>
    {
        let globals = keymap::SECTIONS
            .iter()
            .flat_map(|section| section.actions.iter().map(|&action| self.keymap.help(action)));
        let commands = if self.commands { commands::OVERLAY } else { &[] };
        self.pane_help
            .iter()
            .copied()
            .chain(globals)
            .chain(commands.iter().copied())
            .collect()
    }

    fn sections(&self) -> Vec<Section>
    {
        let (theme, glyphs) = (self.theme, self.glyphs);
        let pane = Section::new(self.pane.title(), self.pane_help.iter().copied(), theme, glyphs);
        let globals = keymap::SECTIONS.iter().filter_map(|section| {
            Section::new(
                section.title,
                section.actions.iter().map(|&action| self.keymap.help(action)),
                theme,
                glyphs,
            )
        });
        let commands = self
            .commands
            .then(|| Section::new("Commands", commands::OVERLAY.iter().copied(), theme, glyphs))
            .flatten();
        pane.into_iter().chain(globals).chain(commands).collect()
    }

    /// The overlay's lines for an inner width of `width`: sections in as many columns as
    /// fit (keeping their order down each column), then the notes.
    #[must_use]
    pub fn lines(&self, width: usize) -> Vec<Line<'static>>
    {
        let sections = self.sections();
        let columns = (1..=sections.len())
            .rev()
            .map(|count| columns(&sections, count))
            .find(|columns| {
                let total: usize = columns.iter().map(|column| column_width(column)).sum();
                total + GAP * columns.len().saturating_sub(1) <= width
            })
            .unwrap_or_else(|| columns(&sections, 1));
        let height = columns.iter().map(|column| column_height(column)).max().unwrap_or(0);
        let mut lines = Vec::with_capacity(height + 2);
        for row in 0..height {
            let mut spans = Vec::new();
            let mut used = 0;
            for (index, column) in columns.iter().enumerate() {
                let start = index * GAP + columns[..index].iter().map(|column| column_width(column)).sum::<usize>();
                if let Some((cell, cell_width)) = column_row(column, row) {
                    spans.push(Span::raw(" ".repeat(start - used)));
                    spans.extend(cell.iter().cloned());
                    used = start + cell_width;
                }
            }
            lines.push(Line::from(spans));
        }
        if self.commands {
            lines.push(Line::default());
            lines.push(Line::styled(commands::REPL_NOTE, self.theme.style(Role::Dim)));
        }
        if self.mouse {
            if !self.commands {
                lines.push(Line::default());
            }
            lines.push(Line::styled(SHIFT_DRAG, self.theme.style(Role::Dim)));
        }
        lines
    }
}

/// `sections` in `count` columns, in order, each about the same height.
fn columns(sections: &[Section], count: usize) -> Vec<Vec<&Section>>
{
    // A blank row separates two sections in one column.
    let total: usize = sections.iter().map(|section| section.height() + 1).sum();
    let target = total.div_ceil(count);
    let mut columns: Vec<Vec<&Section>> = vec![Vec::new()];
    let mut height = 0;
    for (index, section) in sections.iter().enumerate() {
        let left = sections.len() - index;
        let open = count - columns.len();
        let current = columns.last_mut().expect("never empty");
        // Start a new column when this one is full, or when every later section needs one.
        if !current.is_empty() && open > 0 && (height + section.height() > target || left <= open) {
            columns.push(Vec::new());
            height = 0;
        }
        columns.last_mut().expect("never empty").push(section);
        height += section.height() + 1;
    }
    columns
}

fn column_width(column: &[&Section]) -> usize
{
    column.iter().map(|section| section.width).max().unwrap_or(0)
}

fn column_height(column: &[&Section]) -> usize
{
    column
        .iter()
        .map(|section| section.height() + 1)
        .sum::<usize>()
        .saturating_sub(1)
}

/// Row `row` of `column`: a section line, or `None` for a blank separator or past the end.
fn column_row<'a>(column: &[&'a Section], mut row: usize) -> Option<&'a (Vec<Span<'static>>, usize)>
{
    for section in column {
        if row < section.height() {
            return section.rows.get(row);
        }
        row = row.checked_sub(section.height() + 1)?;
    }
    None
}

/// What the hints line shows.
#[derive(Debug, Clone, Copy)]
pub struct Hints<'a>
{
    /// Where the program is.
    pub run: RunState,
    /// The help overlay is open.
    pub overlay: bool,
    /// The stop history overlay is open.
    pub history: bool,
    /// The file and function picker is open.
    pub picker: bool,
    /// The lost-program modal is open: only its keys act.
    pub lost: Option<&'a LostModal>,
    /// The focused pane's keys.
    pub pane_help: &'a [Help],
    /// Role to style.
    pub theme: Theme,
    /// The glyph set: key labels draw the arrow keys with it.
    pub glyphs: &'static Glyphs,
    /// The global keys.
    pub keymap: &'a Keymap,
}

/// How much a hint is worth keeping when the line is cut: lower stays longer.
type Rank = u8;

impl Hints<'_>
{
    /// The hints that act now, in display order, with their rank.
    fn items(&self) -> Vec<(Help, Rank)>
    {
        let global = |action, rank| (self.keymap.help(action), rank);
        let tail = [global(Action::Help, 0), global(Action::Quit, 0)];
        if let Some(modal) = self.lost {
            let mut items = Vec::new();
            if !modal.attached {
                items.push((self.keymap.help(Action::Relaunch), 0));
            }
            items.push((tail[1].0, 0));
            return items;
        }
        if self.overlay {
            let scroll = Help {
                keys: "↑↓",
                action: "scroll",
            };
            return vec![(scroll, 1), global(Action::Back, 0), (tail[1].0, 1)];
        }
        if self.history {
            let select = Help {
                keys: "↑↓",
                action: "select",
            };
            let show = Help {
                keys: "Enter",
                action: "show line",
            };
            return vec![(select, 1), (show, 0), global(Action::Back, 0)];
        }
        if self.picker {
            let select = Help {
                keys: "↑↓",
                action: "select",
            };
            let show = Help {
                keys: "Enter",
                action: "show",
            };
            let close = Help {
                keys: "Esc",
                action: "close",
            };
            return vec![(select, 1), (show, 0), (close, 0)];
        }
        let mut items = Vec::new();
        match self.run {
            // The program may run: interrupting it is the one thing to know.
            RunState::Starting | RunState::Running => {
                items.push(global(Action::Interrupt, 0));
                items.push(global(Action::ToggleBreakpoint, 2));
                items.push(global(Action::CommandLine, 2));
                items.extend(self.pane_help.iter().map(|&help| (help, 3)));
            }
            RunState::Stopped => {
                items.push(global(Action::Continue, 0));
                items.push(global(Action::StepOver, 0));
                items.push(global(Action::StepInto, 2));
                items.push(global(Action::StepOut, 2));
                items.push(global(Action::StepInstruction, 3));
                items.extend(self.pane_help.iter().map(|&help| (help, 1)));
                items.push(global(Action::ToggleBreakpoint, 2));
                items.push(global(Action::CommandLine, 2));
                items.push(global(Action::Caller, 3));
                items.push(global(Action::Callee, 3));
                items.push(global(Action::FocusNext, 4));
                items.push(global(Action::Focus(PaneId::Source), 4));
                items.push(global(Action::Zoom, 5));
                items.push(global(Action::CatchPanic, 5));
                items.push(global(Action::Search, 5));
            }
            // Nothing runs: browse what is left, or leave.
            RunState::Exited => {
                items.push(global(Action::Relaunch, 0));
                items.extend(self.pane_help.iter().map(|&help| (help, 2)));
                items.push(global(Action::FocusNext, 1));
                items.push(global(Action::Focus(PaneId::Source), 1));
            }
        }
        items.extend(tail);
        // A pane may list a global key it shares (Source's `b/F9`): show it once.
        let mut seen = Vec::new();
        items.retain(|(help, _)| {
            let new = !seen.contains(help);
            seen.push(*help);
            new
        });
        items
    }

    /// The hints line for `width` columns: the best-ranked hints that fit, in display order.
    #[must_use]
    pub fn line(&self, width: usize) -> Line<'static>
    {
        let items = self.items();
        let cost = |help: &Help| 1 + help.keys.width() + 1 + help.action.width() + 1;
        let mut order: Vec<usize> = (0..items.len()).collect();
        order.sort_by_key(|&index| items[index].1);
        let mut kept = vec![false; items.len()];
        let mut used = 0;
        for index in order {
            let need = cost(&items[index].0);
            if used + need <= width {
                used += need;
                kept[index] = true;
            }
        }
        let mut spans = Vec::new();
        for ((Help { keys, action }, _), _) in items.iter().zip(kept).filter(|(_, kept)| *kept) {
            spans.push(Span::raw(" "));
            spans.push(Span::styled(self.glyphs.keys(keys), self.theme.style(Role::Focus)));
            spans.push(Span::styled(format!(" {action} "), self.theme.style(Role::Dim)));
        }
        Line::from(spans)
    }
}

#[cfg(test)]
mod tests;
