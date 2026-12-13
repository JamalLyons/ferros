//! The Watch section at the top of the Variables pane (`super::super::watch` keeps the list).
//!
//! With no watches the pane is the frame's values alone. With watches it has two sections,
//! each under a title line: `Watch`, one row per watch (opened like a local), then `Locals`,
//! the frame's arguments and locals. The titles are lines on screen, not rows: the selection,
//! search and `:expand` count only value rows, and [`Sections`] maps between the two.

use ferros_controller::ValueNode;

use crate::tui::state::Model;
use crate::tui::tree::{Roots, Tree};

/// The Watch section's title.
pub const WATCH_TITLE: &str = "Watch";

/// The frame's section's title, under the watches.
pub const LOCALS_TITLE: &str = "Locals";

/// The pane's roots: the watches, then the selected frame's values.
#[must_use]
pub fn roots(model: &Model) -> Roots<'_>
{
    Roots::new(model.watches.nodes(), &model.nodes)
}

/// What a line on screen is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Line
{
    /// A section title.
    Title(&'static str),
    /// Value row `n`.
    Row(usize),
}

/// Where the sections fall: how many value rows the watches take, and whether the titles
/// are shown at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sections
{
    /// The value rows of the Watch section, open children included.
    watch_rows: usize,
    /// Whether there are watches, and so titles.
    titled: bool,
}

impl Sections
{
    /// The sections of `model` as `tree` opens them.
    #[must_use]
    pub fn of(tree: &Tree, model: &Model) -> Self
    {
        Self::new(tree, model.watches.nodes())
    }

    /// The sections with `watches` as the Watch section's roots.
    #[must_use]
    pub fn new(tree: &Tree, watches: &[ValueNode]) -> Self
    {
        Self {
            watch_rows: tree.total_rows(watches),
            titled: !watches.is_empty(),
        }
    }

    /// The value rows above the frame's values.
    #[must_use]
    pub const fn watch_rows(self) -> usize
    {
        self.watch_rows
    }

    /// The screen line of value row `row`.
    #[must_use]
    pub const fn line_of(self, row: usize) -> usize
    {
        match (self.titled, row < self.watch_rows) {
            (false, _) => row,
            (true, true) => row + 1,
            (true, false) => row + 2,
        }
    }

    /// What screen line `line` shows.
    #[must_use]
    pub const fn at(self, line: usize) -> Line
    {
        if !self.titled {
            return Line::Row(line);
        }
        if line == 0 {
            Line::Title(WATCH_TITLE)
        } else if line <= self.watch_rows {
            Line::Row(line - 1)
        } else if line == self.watch_rows + 1 {
            Line::Title(LOCALS_TITLE)
        } else {
            Line::Row(line - 2)
        }
    }

    /// The first value row on or after screen line `line`.
    #[must_use]
    pub const fn first_row_from(self, line: usize) -> usize
    {
        match self.at(line) {
            Line::Row(row) => row,
            // A title is followed by the first row of its section.
            Line::Title(_) => self.at(line + 1).row_or(self.watch_rows),
        }
    }
}

impl Line
{
    /// The value row, or `fallback` for a title.
    const fn row_or(self, fallback: usize) -> usize
    {
        match self {
            Self::Row(row) => row,
            Self::Title(_) => fallback,
        }
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    fn sections(watch_rows: usize, titled: bool) -> Sections
    {
        Sections { watch_rows, titled }
    }

    #[test]
    fn without_watches_lines_are_rows()
    {
        let plain = sections(0, false);
        assert_eq!(plain.at(0), Line::Row(0));
        assert_eq!(plain.line_of(3), 3);
    }

    #[test]
    fn titles_sit_above_each_section()
    {
        // Two watch rows (one watch open on a child), then the locals.
        let titled = sections(2, true);
        let lines: Vec<Line> = (0..6).map(|line| titled.at(line)).collect();
        assert_eq!(
            lines,
            [
                Line::Title(WATCH_TITLE),
                Line::Row(0),
                Line::Row(1),
                Line::Title(LOCALS_TITLE),
                Line::Row(2),
                Line::Row(3),
            ]
        );
        for row in 0..4 {
            assert_eq!(titled.at(titled.line_of(row)), Line::Row(row));
        }
        assert_eq!(titled.first_row_from(0), 0);
        assert_eq!(titled.first_row_from(3), 2);
    }
}

#[cfg(test)]
mod app_tests;
