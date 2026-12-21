//! Pane 2, Variables: the selected frame's arguments and locals as a lazy tree.
//!
//! Design: `docs/design/tui.md`, sections 2 and 3. The top level is the frame's nodes from the
//! stop snapshot ([`Model::nodes`]); everything under them is the [`Tree`]: open nodes are
//! kept by path across stops and re-read with each stop's data, children arrive a page of
//! [`PAGE`] at a time for the rows on screen, and only those rows are
//! built. A row with children shows its type shortened ([`typename::short`]) unless the value's text
//! already names it; the last line shows the selected row's full type name.
//!
//! Keys: `↑`/`k` and `↓`/`j` move, `PgUp`/`PgDn` move a screen, `g`/`G` (or `Home`/`End`) go
//! to the first or last row, `→`/`l` opens a node (on an open one, moves to its first child),
//! `←`/`h` closes one (on a closed one or a leaf, moves to its parent), `Enter` toggles, and
//! `m` shows the memory a pointer, reference, slice or `&str` row points at in the Memory pane
//! ([`KeyOutcome::Memory`]). `W` sets a hardware watchpoint on the row's value that stops
//! the program after the next write to it ([`Cmd::SetWatchpoint`]); it is listed in the
//! Breakpoints pane. On a static's row these keys take the path `print` takes
//! ([`statics::printable`]); on a row with no value (the `Statics` header, a loading row)
//! they say so on the message line.
//!
//! `:expand <path>` ([`Pane::expand_path`]) opens each value on the way to `path`, asking for
//! the pages it needs one at a time, then selects the value; a path that names nothing
//! leaves an error for the message line ([`Pane::take_error`]).
//!
//! Watch expressions (`:display <path>`, `w` on a row) form a Watch section above the frame's
//! values (`super::watch`), under `Watch` and `Locals` titles: each watch is a top-level row
//! named by its expression, opened like a local, and a watch that cannot be evaluated shows
//! its error in the dim role. The titles are screen lines, not rows ([`Sections`]).
//!
//! After the frame's values comes the Statics section ([`statics`]): one
//! closed `Statics` row that opens to the main executable's statics, each opening like a
//! local. It is shown in a frame with no values too, after the line saying so.
//!
//! While an async task is inspected ([`Model::task`]), the top level is the selected await
//! frame's upvars, then its locals.
//!
//! While the program runs, or before the first stop, the pane shows one line instead of
//! values from an earlier stop. An unavailable value shows its reason in the dim role.

use std::cell::Cell;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{ChildKind, ValueNode};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Paragraph, Widget as _, Wrap};

use super::statics::{self, Statics};
use super::watch::{Line as SectionLine, Sections};
use crate::tui::msg::{Cmd, Update};
use crate::tui::pane::{Help, KeyOutcome, Pane, PaneId, View};
use crate::tui::search::Searchable;
use crate::tui::state::{Model, RunState};
use crate::tui::theme::Role;
use crate::tui::tree::{self, Entry, MAX_PAGES, PAGE, PageState, Roots, Row, Tree};
use crate::tui::typename;

/// The line shown while the program runs.
pub const RUNNING: &str = "(program running: values are shown at the next stop)";

/// The line shown before the first stop.
pub const STARTING: &str = "(values are shown at the first stop)";

/// The line shown when the frame has no arguments or locals.
pub const EMPTY: &str = "(no arguments or locals in this frame)";

/// The widest name column; longer names are cut.
const NAME_WIDTH: usize = 24;

/// The rows a page-up or page-down moves before the pane is first drawn.
const DEFAULT_HEIGHT: usize = 20;

const HELP: &[Help] = &[
    Help {
        keys: "j/k",
        action: "move",
    },
    Help {
        keys: "l/h",
        action: "expand / collapse",
    },
    Help {
        keys: "Enter",
        action: "toggle",
    },
    Help {
        keys: "w",
        action: "watch",
    },
    Help {
        keys: "m",
        action: "memory",
    },
    Help {
        keys: "W",
        action: "watchpoint",
    },
];

/// The Variables pane.
#[derive(Debug)]
pub struct Variables
{
    /// The frame's values.
    tree: Tree,
    /// The Statics section, after the frame's values.
    statics: Statics,
    /// The one row shown for a frame with no values: [`EMPTY`], dim.
    empty: [ValueNode; 1],
    /// The selected row.
    selected: usize,
    /// The first row on screen, kept so the selection is visible.
    top: Cell<usize>,
    /// How many tree rows the last draw had room for.
    height: Cell<usize>,
    /// The path `:expand` is walking to while pages it needs load.
    target: Option<String>,
    /// Why the last `:expand` stopped short, or why `w`, `W` or `m` found no value, until
    /// [`Pane::take_error`] takes it.
    error: Option<String>,
}

/// Which part of the pane a row is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part
{
    /// The frame's values.
    Frame,
    /// The Statics section.
    Statics,
}

/// Where an `:expand` walk got to.
enum Walk
{
    /// The target is open and selected.
    Done,
    /// Waiting for these pages (and any asked for before).
    Waiting(Vec<Cmd>),
}

impl Default for Variables
{
    fn default() -> Self
    {
        Self {
            tree: Tree::default(),
            statics: Statics::default(),
            empty: [ValueNode {
                name: String::new(),
                type_name: None,
                summary: EMPTY.to_owned(),
                unavailable: Some(EMPTY.to_owned()),
                address: None,
                data_address: None,
                children: None,
            }],
            selected: 0,
            top: Cell::new(0),
            height: Cell::new(DEFAULT_HEIGHT),
            target: None,
            error: None,
        }
    }
}

impl Variables
{
    /// The first screen line for `height` lines, moved as little as possible so the
    /// selection is on screen. Above the first watch, its section's title stays in view.
    fn top_for(&self, sections: Sections, height: usize) -> usize
    {
        let height = height.max(1);
        let selected = sections.line_of(self.selected);
        let mut top = self.top.get();
        if selected < top {
            top = if self.selected == 0 { 0 } else { selected };
        } else if selected >= top + height {
            top = selected + 1 - height;
        }
        self.top.set(top);
        top
    }

    /// The watches and the frame's top-level rows: its values, or the one line saying it
    /// has none.
    fn frame_roots<'a>(&'a self, model: &'a Model) -> Roots<'a>
    {
        let values = if model.nodes.is_empty() {
            &self.empty[..]
        } else {
            &model.nodes[..]
        };
        Roots::new(model.watches.nodes(), values)
    }

    /// Where the Watch and Locals titles fall.
    fn sections(&self, model: &Model) -> Sections
    {
        Sections::of(&self.tree, model)
    }

    /// How many rows the frame's values take; the Statics section starts after them.
    fn frame_rows(&self, model: &Model) -> usize
    {
        self.tree.total_rows(self.frame_roots(model))
    }

    /// Every row of the pane.
    fn total_rows(&self, model: &Model) -> usize
    {
        self.frame_rows(model).saturating_add(self.statics.total_rows())
    }

    /// The pane's rows `first..first + len`: the frame's, then the Statics section's.
    fn rows<'a>(&'a self, model: &'a Model, first: usize, len: usize) -> Vec<Row<'a>>
    {
        let frame = self.frame_rows(model);
        let mut rows = if first < frame {
            self.tree.rows(self.frame_roots(model), first, len.min(frame - first))
        } else {
            Vec::new()
        };
        let more = len - rows.len();
        if more > 0 {
            rows.extend(self.statics.rows(first.saturating_sub(frame), more));
        }
        rows
    }

    /// The part row `row` is in, and its index there.
    fn locate(&self, model: &Model, row: usize) -> (Part, usize)
    {
        let frame = self.frame_rows(model);
        if row < frame {
            (Part::Frame, row)
        } else {
            (Part::Statics, row - frame)
        }
    }

    /// The tree of `part`.
    fn tree_mut(&mut self, part: Part) -> &mut Tree
    {
        match part {
            Part::Frame => &mut self.tree,
            Part::Statics => self.statics.tree_mut(),
        }
    }

    /// The pages the rows on screen wait for.
    fn requests(&mut self, model: &Model) -> Vec<Cmd>
    {
        if model.run != RunState::Stopped {
            return Vec::new();
        }
        let height = self.height.get();
        let sections = self.sections(model);
        let top = sections.first_row_from(self.top_for(sections, height));
        let end = top + height;
        let frame = self.frame_rows(model);
        let mut cmds = if top < frame {
            // The roots borrow `self.empty`, not the tree the requests are kept in.
            let values = if model.nodes.is_empty() {
                &self.empty[..]
            } else {
                &model.nodes[..]
            };
            self.tree
                .requests(Roots::new(model.watches.nodes(), values), top, end.min(frame) - top)
        } else {
            Vec::new()
        };
        let statics_len = end.saturating_sub(top.max(frame));
        if statics_len > 0 {
            cmds.extend(self.statics.requests(top.saturating_sub(frame), statics_len));
        }
        cmds
    }

    /// Keep the selection on a row.
    fn clamp(&mut self, model: &Model)
    {
        let total = self.total_rows(model);
        self.selected = self.selected.min(total.saturating_sub(1));
    }

    /// The selected row.
    fn selected_row<'a>(&'a self, model: &'a Model) -> Option<Row<'a>>
    {
        self.rows(model, self.selected, 1).into_iter().next()
    }

    /// `→`: open the selected node, or move to its first child when it is open.
    fn expand(&mut self, model: &Model)
    {
        let Some(row) = self.selected_row(model) else { return };
        let Entry::Value {
            expanded,
            openable: true,
            ..
        } = row.entry
        else {
            return;
        };
        if expanded {
            self.selected += 1;
        } else {
            let path = row.path.to_owned();
            let (part, _) = self.locate(model, self.selected);
            self.tree_mut(part).expand(&path);
        }
    }

    /// `←`: close the selected node, or move to its parent when it is closed or a leaf.
    fn collapse(&mut self, model: &Model)
    {
        let Some(row) = self.selected_row(model) else { return };
        let (part, local) = self.locate(model, self.selected);
        if let Entry::Value { expanded: true, .. } = row.entry {
            let path = row.path.to_owned();
            self.tree_mut(part).collapse(&path);
            return;
        }
        let (parent, offset) = match part {
            Part::Frame => (self.tree.ancestors(self.frame_roots(model), local).last().copied(), 0),
            Part::Statics => (
                self.statics.tree().ancestors(self.statics.roots(), local).last().copied(),
                self.frame_rows(model),
            ),
        };
        if let Some(parent) = parent {
            self.selected = parent + offset;
        }
    }

    /// `Enter`: open or close the selected node.
    fn toggle(&mut self, model: &Model)
    {
        let Some(row) = self.selected_row(model) else { return };
        let Entry::Value { expanded, openable, .. } = row.entry else {
            return;
        };
        let path = row.path.to_owned();
        let (part, _) = self.locate(model, self.selected);
        if expanded {
            self.tree_mut(part).collapse(&path);
        } else if openable {
            self.tree_mut(part).expand(&path);
        }
    }

    /// Go on with the `:expand` walk, if one is waiting.
    fn advance(&mut self, model: &Model) -> Vec<Cmd>
    {
        let Some(target) = self.target.clone() else {
            return Vec::new();
        };
        if model.run != RunState::Stopped {
            return Vec::new();
        }
        match self.walk(&target, model) {
            Ok(Walk::Done) => {
                self.target = None;
                Vec::new()
            }
            Ok(Walk::Waiting(cmds)) => cmds,
            Err(error) => {
                self.target = None;
                self.error = Some(error);
                Vec::new()
            }
        }
    }

    /// Open each value on the way to `target` that is loaded, ask for the next page needed,
    /// and select `target` once it is reached. A path that goes on past a pointer walks
    /// through its pointee, as `print` does: `order.items` under `order: &Order` is
    /// `(*order).items`.
    fn walk(&mut self, target: &str, model: &Model) -> Result<Walk, String>
    {
        let mut target = target.to_owned();
        let root = model
            .nodes
            .iter()
            .filter(|node| tree::holds(&node.name, &target))
            .max_by_key(|node| node.name.len())
            .ok_or_else(|| format!("no variable '{target}' in this frame"))?;
        let (mut path, mut node) = (root.name.clone(), root.clone());
        loop {
            let children = node.children.filter(|children| children.count > 0);
            if let Some(children) = children
                && children.kind == ChildKind::Pointee
                && let Some(rest) = target.strip_prefix(path.as_str())
                && rest.starts_with(['.', '['])
            {
                target = format!("(*{path}){rest}");
            }
            let target = target.as_str();
            if path == target {
                if children.is_some() {
                    self.tree.expand(&path);
                }
                // The frame's values are under the watches.
                let row = self
                    .tree
                    .row_of(&model.nodes, &path)
                    .ok_or_else(|| format!("cannot show '{target}'"))?;
                self.selected = self.sections(model).watch_rows() + row;
                return Ok(Walk::Done);
            }
            let children = children.ok_or_else(|| format!("'{path}' has nothing under it: no '{target}'"))?;
            self.tree.expand(&path);
            if let Some((child_path, child)) = self.tree.child_holding(&path, target) {
                (path, node) = (child_path, child);
                continue;
            }
            return self.next_page(&path, children.kind, children.count, target);
        }
    }

    /// The child of `path` that holds `target` is not loaded: ask for the page it can be
    /// in, or say there is none.
    fn next_page(&mut self, path: &str, kind: ChildKind, count: u64, target: &str) -> Result<Walk, String>
    {
        let count = usize::try_from(count).unwrap_or(usize::MAX);
        // An element names its index: only its page can hold it.
        let starts: Vec<usize> = match element_index(path, kind, target) {
            Some(index) if index < count => vec![index / PAGE * PAGE],
            Some(_) => Vec::new(),
            None => (0..count).step_by(PAGE).take(MAX_PAGES).collect(),
        };
        for start in starts {
            match self.tree.page_state(path, start) {
                PageState::Loaded => {}
                PageState::Asked => return Ok(Walk::Waiting(Vec::new())),
                PageState::Unasked => return Ok(Walk::Waiting(vec![self.tree.ask(path, start, kind)])),
                PageState::Failed => return Err(format!("cannot read the children of '{path}'")),
            }
        }
        Err(format!("no '{target}' under '{path}'"))
    }

    /// Draw one tree row.
    fn line(view: &View<'_>, row: &Row<'_>, name_width: usize, selected: bool) -> Line<'static>
    {
        let indent = "  ".repeat(row.depth);
        let mut spans = vec![Span::raw(indent)];
        match row.entry {
            Entry::Value {
                node,
                expanded,
                openable,
            } => {
                let glyph = match (openable, expanded) {
                    (true, true) => view.glyphs.expanded,
                    (true, false) => view.glyphs.collapsed,
                    (false, _) => " ",
                };
                spans.push(Span::raw(format!("{glyph} ")));
                spans.push(Span::raw(fit(&node.name, name_width)));
                spans.push(Span::raw("  "));
                if openable
                    && let Some(ty) = node.type_name.as_deref().map(typename::short)
                    && !names_its_type(&node.summary, &ty)
                {
                    spans.push(Span::styled(format!("{ty}  "), view.style(Role::Dim)));
                }
                let role = if node.unavailable.is_some() { Role::Dim } else { Role::Normal };
                spans.push(Span::styled(node.summary.clone(), view.style(role)));
            }
            Entry::Loading { index, .. } => {
                spans.push(Span::raw("  "));
                spans.push(Span::styled(
                    format!("[{index}] {} loading", view.glyphs.ellipsis),
                    view.style(Role::Dim),
                ));
            }
        }
        let line = Line::from(spans);
        if selected {
            line.style(view.style(Role::Selection))
        } else {
            line
        }
    }
}

/// The index `target` names right under the element list at `path` (`numbers[3]...`
/// under `numbers` is 3), if it names one.
fn element_index(path: &str, kind: ChildKind, target: &str) -> Option<usize>
{
    if kind != ChildKind::Elements {
        return None;
    }
    let rest = target.strip_prefix(path)?.strip_prefix('[')?;
    rest.split_once(']')?.0.trim().parse().ok()
}

/// Whether `summary` starts with the type's name (a struct or enum prints its own), so the
/// row need not show it again.
fn names_its_type(summary: &str, short_type: &str) -> bool
{
    let bare = short_type.split('<').next().unwrap_or(short_type);
    let last = bare.rsplit("::").next().unwrap_or(bare);
    !last.is_empty() && (summary.starts_with(bare) || summary.starts_with(last))
}

/// `text` cut to `width` characters with an ellipsis, or padded to it. A qualified name
/// (a static's `app::config::LIMIT`) loses its head instead, so its own name stays.
fn fit(text: &str, width: usize) -> String
{
    let count = text.chars().count();
    if count > width && text.contains("::") {
        let keep = width.saturating_sub(1);
        let mut cut = String::from('…');
        cut.extend(text.chars().skip(count - keep));
        cut
    } else if count > width {
        let mut cut: String = text.chars().take(width.saturating_sub(1)).collect();
        cut.push('…');
        cut
    } else {
        format!("{text:width$}")
    }
}

impl Pane for Variables
{
    fn id(&self) -> PaneId
    {
        PaneId::Variables
    }

    fn render(&self, view: &View<'_>, area: Rect, buf: &mut Buffer)
    {
        let model = view.model;
        let placeholder = match model.run {
            RunState::Starting => Some(STARTING),
            RunState::Running => Some(RUNNING),
            RunState::Stopped | RunState::Exited => None,
        };
        if let Some(text) = placeholder {
            Paragraph::new(Line::styled(text, view.style(Role::Dim)))
                .wrap(Wrap { trim: true })
                .render(area, buf);
            return;
        }
        // The last line is the selected row's full type name.
        let height = usize::from(area.height.saturating_sub(1)).max(1);
        self.height.set(height);
        let sections = self.sections(model);
        let top = self.top_for(sections, height);
        let first = sections.first_row_from(top);
        let rows = self.rows(model, first, height);
        // The Statics header is a section title: it keeps its whole name and does not
        // widen the values' name column.
        let header = self.frame_rows(model);
        let name_width = rows
            .iter()
            .enumerate()
            .filter(|&(i, _)| first + i != header)
            .filter_map(|(_, row)| row.node().map(|node| node.name.chars().count() + 2 * row.depth))
            .max()
            .unwrap_or(0)
            .min(NAME_WIDTH);
        let mut lines: Vec<Line<'static>> = (top..top + height)
            .map_while(|at| match sections.at(at) {
                SectionLine::Title(title) => Some(Line::styled(
                    title,
                    view.style(Role::Dim).add_modifier(ratatui::style::Modifier::BOLD),
                )),
                SectionLine::Row(index) => rows.get(index.checked_sub(first)?).map(|row| {
                    let width = if index == header {
                        statics::HEADER.len()
                    } else {
                        name_width.saturating_sub(2 * row.depth).max(1)
                    };
                    Self::line(view, row, width, index == self.selected)
                }),
            })
            .collect();
        lines.resize(height, Line::default());
        let detail = self
            .selected
            .checked_sub(first)
            .and_then(|index| rows.get(index))
            .and_then(Row::node)
            .and_then(|node| node.type_name.clone())
            .unwrap_or_default();
        lines.push(Line::styled(detail, view.style(Role::Dim)));
        // After an exit the last stop's values stay, dimmed.
        let style = if model.run == RunState::Exited {
            view.style(Role::Dim)
        } else {
            ratatui::style::Style::default()
        };
        Paragraph::new(lines).style(style).render(area, buf);
    }

    fn handle_key(&mut self, key: KeyEvent, model: &Model) -> KeyOutcome
    {
        if model.run != RunState::Stopped || key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
            return KeyOutcome::Ignored;
        }
        let total = self.total_rows(model);
        let last = total.saturating_sub(1);
        let page = self.height.get().max(1);
        match key.code {
            KeyCode::Up | KeyCode::Char('k') => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down | KeyCode::Char('j') => self.selected = (self.selected + 1).min(last),
            KeyCode::PageUp => self.selected = self.selected.saturating_sub(page),
            KeyCode::PageDown => self.selected = (self.selected + page).min(last),
            KeyCode::Home | KeyCode::Char('g') => self.selected = 0,
            KeyCode::End | KeyCode::Char('G') => self.selected = last,
            KeyCode::Right | KeyCode::Char('l') => self.expand(model),
            KeyCode::Left | KeyCode::Char('h') => self.collapse(model),
            KeyCode::Enter => self.toggle(model),
            KeyCode::Char(key @ ('w' | 'W' | 'm')) => {
                // A frame value or a watch as it is; a static by the path `print` takes.
                let part = self.locate(model, self.selected).0;
                let path = match self.selected_row(model) {
                    Some(Row {
                        path,
                        entry: Entry::Value { .. },
                        ..
                    }) if !path.is_empty() => match part {
                        Part::Frame => Some(path.to_owned()),
                        Part::Statics => statics::printable(path),
                    },
                    _ => None,
                };
                return match (path, key) {
                    (Some(path), 'w') => KeyOutcome::Watch(path),
                    (Some(path), 'W') => KeyOutcome::Handled(vec![Cmd::SetWatchpoint(path)]),
                    (Some(path), _) => KeyOutcome::Memory(path),
                    // Never nothing: say why the row has no value to take.
                    (None, 'w') => {
                        self.error = Some("w watches a value: select a variable or a static".to_owned());
                        KeyOutcome::Handled(Vec::new())
                    }
                    (None, 'W') => {
                        self.error = Some("W sets a watchpoint on a value: select a variable or a static".to_owned());
                        KeyOutcome::Handled(Vec::new())
                    }
                    (None, _) => {
                        self.error = Some("m shows the memory a value points at: select a variable or a static".to_owned());
                        KeyOutcome::Handled(Vec::new())
                    }
                };
            }
            _ => return KeyOutcome::Ignored,
        }
        self.clamp(model);
        KeyOutcome::Handled(self.requests(model))
    }

    /// A click selects the row; a click on its `▸`/`▾` also opens or closes it.
    fn click(&mut self, at: Position, model: &Model) -> KeyOutcome
    {
        // The last row is the type line, not a tree row.
        if model.run != RunState::Stopped || usize::from(at.y) >= self.height.get() {
            return KeyOutcome::Handled(Vec::new());
        }
        let SectionLine::Row(row) = self.sections(model).at(self.top.get() + usize::from(at.y)) else {
            // A section's title.
            return KeyOutcome::Handled(Vec::new());
        };
        if row >= self.total_rows(model) {
            return KeyOutcome::Handled(Vec::new());
        }
        self.selected = row;
        let glyph = self
            .selected_row(model)
            .filter(|row| matches!(row.entry, Entry::Value { .. }))
            .map(|row| 2 * row.depth);
        if glyph == Some(usize::from(at.x)) {
            self.toggle(model);
        }
        self.clamp(model);
        KeyOutcome::Handled(self.requests(model))
    }

    fn engine(&mut self, update: &Update) -> bool
    {
        match update {
            Update::Stopped(snapshot) => {
                self.tree.stopped(snapshot.stop_generation);
                self.statics.stopped(snapshot.stop_generation);
                true
            }
            Update::Running { .. } => {
                // An `:expand` waiting for pages ends with the stop they belong to.
                self.target = None;
                false
            }
            Update::Frame { stop_generation, .. }
            | Update::TaskSelected { stop_generation, .. }
            | Update::AsyncFrame { stop_generation, .. } => self.tree.frame(*stop_generation),
            Update::ChildrenFailed { path, start, .. } => self.tree.failed(path, *start) | self.statics.failed(path, *start),
            Update::StaticChildren {
                stop_generation,
                path,
                start,
                total,
                nodes,
            } => self.statics.page(*stop_generation, path, *start, *total, nodes.clone()),
            Update::Children {
                stop_generation,
                path,
                start,
                nodes,
            } => self.tree.page(*stop_generation, path, *start, nodes.clone()),
            _ => false,
        }
    }

    #[cfg(test)]
    fn footprint(&self) -> usize
    {
        self.tree.footprint() + self.statics.footprint()
    }

    fn wants(&mut self, model: &Model) -> Vec<Cmd>
    {
        let mut cmds = self.advance(model);
        self.clamp(model);
        cmds.extend(self.requests(model));
        cmds
    }

    fn expand_path(&mut self, path: &str) -> bool
    {
        self.target = Some(path.to_owned());
        self.error = None;
        true
    }

    fn take_error(&mut self) -> Option<String>
    {
        self.error.take()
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

impl Searchable for Variables
{
    /// Every row of the tree as it is expanded: the name, then the summary.
    fn search_rows(&self, model: &Model) -> Vec<String>
    {
        if !matches!(model.run, RunState::Stopped | RunState::Exited) {
            return Vec::new();
        }
        let total = self.total_rows(model);
        self.rows(model, 0, total)
            .iter()
            .map(|row| {
                row.node()
                    .map_or_else(String::new, |node| format!("{}  {}", node.name, node.summary))
            })
            .collect()
    }

    fn search_origin(&self, _model: &Model) -> Option<usize>
    {
        Some(self.selected)
    }

    fn reveal(&mut self, row: usize, model: &Model)
    {
        self.selected = row;
        self.clamp(model);
    }
}

#[cfg(test)]
mod tests;
