//! `/` search in the focused pane: the per-pane [`Searchable`] trait, matching, and the
//! highlight drawn over a pane's content.
//!
//! Design: `docs/design/tui.md`, "Keymap (normal mode)". `/` opens a search line on the message
//! line; `Enter` searches the focused pane from its cursor (or its top line) forward, `]` and
//! `[` go to the next and previous match (`n` is step over), and `Esc` clears the search.
//!
//! - A pane searches **all** its rows, not only the ones on screen: Output finds a line far
//!   above or below the view and scrolls to it ([`Searchable::reveal`]).
//! - Past the last match the search wraps to the first (past the first, to the last) and the
//!   message line says `search wrapped`.
//! - The query is smart-case: all lowercase matches any case, any uppercase letter makes it
//!   exact.
//! - Every match on screen in the searched pane is drawn in [`Role::Match`] (reverse video and
//!   underline, so it shows on a selected row and without color) by [`highlight`], after the
//!   pane draws itself.
//!
//! [`Role::Match`]: super::theme::Role::Match

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;
use unicode_width::UnicodeWidthStr as _;

use super::state::Model;

/// A pane whose rows `/` searches.
pub trait Searchable
{
    /// The text of every row the pane can show, in order, including rows not on screen.
    fn search_rows(&self, model: &Model) -> Vec<String>;

    /// The row a new search starts after: the cursor's row, or the row above the top line of
    /// a pane without a cursor. `None` starts before the first row.
    fn search_origin(&self, model: &Model) -> Option<usize>;

    /// Bring row `row` (an index into [`search_rows`](Self::search_rows)) on screen and put
    /// the cursor on it when the pane has one.
    fn reveal(&mut self, row: usize, model: &Model);
}

/// Which way `]` and `[` go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction
{
    /// The next match (`Enter`, `]`).
    Forward,
    /// The previous match (`[`).
    Backward,
}

/// A search query, matched smart-case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query
{
    text: String,
    needle: Vec<char>,
    fold: bool,
}

impl Query
{
    /// A query for `text`: case-insensitive unless it has an uppercase letter.
    #[must_use]
    pub fn new(text: &str) -> Self
    {
        let fold = !text.chars().any(char::is_uppercase);
        let needle = text.chars().map(|c| fold_char(c, fold)).collect();
        Self {
            text: text.to_owned(),
            needle,
            fold,
        }
    }

    /// The text as typed.
    #[must_use]
    pub fn text(&self) -> &str
    {
        &self.text
    }

    /// Whether the query is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        self.needle.is_empty()
    }

    /// Where the query occurs in `haystack`, as `(start, len)` positions into it, not
    /// overlapping.
    fn find_in(&self, haystack: &[char]) -> Vec<(usize, usize)>
    {
        let len = self.needle.len();
        let mut found = Vec::new();
        if len == 0 || haystack.len() < len {
            return found;
        }
        let mut at = 0;
        while at + len <= haystack.len() {
            let hit = haystack[at..at + len]
                .iter()
                .zip(&self.needle)
                .all(|(&c, &n)| fold_char(c, self.fold) == n);
            if hit {
                found.push((at, len));
                at += len;
            } else {
                at += 1;
            }
        }
        found
    }

    /// Whether `text` contains the query.
    #[must_use]
    pub fn matches(&self, text: &str) -> bool
    {
        let chars: Vec<char> = text.chars().collect();
        !self.find_in(&chars).is_empty()
    }
}

/// `c` lowercased when folding.
fn fold_char(c: char, fold: bool) -> char
{
    if fold { c.to_lowercase().next().unwrap_or(c) } else { c }
}

/// A match a search moved to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Found
{
    /// The row it is on.
    pub row: usize,
    /// Its 1-based position among the matching rows.
    pub index: usize,
    /// How many rows match.
    pub total: usize,
    /// The search went past the last (or first) row to find it.
    pub wrapped: bool,
}

/// The matching row after `from` (`Forward`) or before it (`Backward`) in `rows`, wrapping
/// around the ends. `from` of `None` starts before the first row going forward and after the
/// last going backward.
#[must_use]
pub fn find<S: AsRef<str>>(rows: &[S], query: &Query, from: Option<usize>, direction: Direction) -> Option<Found>
{
    if query.is_empty() {
        return None;
    }
    let matching: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, row)| query.matches(row.as_ref()))
        .map(|(at, _)| at)
        .collect();
    let total = matching.len();
    let (position, wrapped) = match (direction, from) {
        (Direction::Forward, None) => (0, false),
        (Direction::Forward, Some(from)) => match matching.iter().position(|&row| row > from) {
            Some(at) => (at, false),
            None => (0, true),
        },
        (Direction::Backward, None) => (total.checked_sub(1)?, false),
        (Direction::Backward, Some(from)) => match matching.iter().rposition(|&row| row < from) {
            Some(at) => (at, false),
            None => (total.checked_sub(1)?, true),
        },
    };
    let row = *matching.get(position)?;
    Some(Found {
        row,
        index: position + 1,
        total,
        wrapped,
    })
}

/// Patch `style` onto every cell of `area` in `buf` that is part of a match of `query`, row
/// by row as drawn (a match cut by a pane's `…` is not marked).
pub fn highlight(buf: &mut Buffer, area: Rect, query: &Query, style: Style)
{
    let area = area.intersection(buf.area);
    for y in area.top()..area.bottom() {
        // Each drawn character and the column it starts at; a wide character's second cell
        // holds no character of its own.
        let mut chars = Vec::new();
        let mut columns = Vec::new();
        let mut x = area.left();
        while x < area.right() {
            let symbol = buf[(x, y)].symbol();
            for c in symbol.chars() {
                chars.push(c);
                columns.push(x);
            }
            x = x.saturating_add(u16::try_from(symbol.width().max(1)).unwrap_or(1));
        }
        for (start, len) in query.find_in(&chars) {
            let first = columns[start];
            let last = columns[start + len - 1];
            let width = u16::try_from(buf[(last, y)].symbol().width().max(1)).unwrap_or(1);
            for x in first..(last + width).min(area.right()) {
                // `set_style` patches: the cell keeps what `style` does not set.
                buf[(x, y)].set_style(style);
            }
        }
    }
}

#[cfg(test)]
mod tests
{
    use ratatui::style::Modifier;
    use ratatui::text::Line;
    use ratatui::widgets::Widget as _;

    use super::*;

    #[test]
    fn a_lowercase_query_matches_any_case_and_an_uppercase_one_is_exact()
    {
        let query = Query::new("needle");
        assert!(query.matches("a NEEDLE here"));
        assert!(query.matches("Needle"));
        assert!(!query.matches("need le"));
        let exact = Query::new("Needle");
        assert!(exact.matches("Needle"));
        assert!(!exact.matches("needle"));
        assert!(!Query::new("").matches("anything"));
    }

    #[test]
    fn forward_and_backward_go_to_the_next_and_previous_matching_row_and_wrap()
    {
        let rows = ["a", "x1", "b", "x2", "c", "x3"];
        let query = Query::new("x");
        let found = |from, direction| find(&rows, &query, from, direction).map(|f| (f.row, f.index, f.total, f.wrapped));
        assert_eq!(found(None, Direction::Forward), Some((1, 1, 3, false)));
        assert_eq!(found(Some(1), Direction::Forward), Some((3, 2, 3, false)));
        assert_eq!(found(Some(5), Direction::Forward), Some((1, 1, 3, true)));
        assert_eq!(found(Some(3), Direction::Backward), Some((1, 1, 3, false)));
        assert_eq!(found(Some(1), Direction::Backward), Some((5, 3, 3, true)));
        assert_eq!(found(None, Direction::Backward), Some((5, 3, 3, false)));
        assert_eq!(find(&rows, &Query::new("zzz"), None, Direction::Forward), None);
        assert_eq!(find(&rows, &Query::new(""), None, Direction::Forward), None);
    }

    #[test]
    fn a_single_match_found_again_from_itself_wraps_to_itself()
    {
        let rows = ["only match", "other"];
        let found = find(&rows, &Query::new("match"), Some(0), Direction::Forward).expect("found");
        assert_eq!((found.row, found.wrapped), (0, true));
    }

    #[test]
    fn highlight_patches_every_match_on_screen_and_keeps_the_rest()
    {
        let area = Rect::new(0, 0, 20, 2);
        let mut buf = Buffer::empty(area);
        Line::raw("ab Ab ab").render(Rect::new(0, 0, 20, 1), &mut buf);
        Line::raw("界ab").render(Rect::new(0, 1, 20, 1), &mut buf);
        let style = Style::new().add_modifier(Modifier::REVERSED);
        highlight(&mut buf, area, &Query::new("ab"), style);
        let reversed = |x, y| buf[(x, y)].style().add_modifier.contains(Modifier::REVERSED);
        for x in [0, 1, 3, 4, 6, 7] {
            assert!(reversed(x, 0), "column {x}");
        }
        for x in [2, 5, 8] {
            assert!(!reversed(x, 0), "column {x}");
        }
        // After a wide character, the match starts two columns in.
        assert!(!reversed(0, 1));
        assert!(reversed(2, 1) && reversed(3, 1));
    }
}
