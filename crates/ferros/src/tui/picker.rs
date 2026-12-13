//! Open file / go to function (`docs/design/tui.md`, Tier 2): `o` opens a fuzzy picker over
//! the program's source files and functions, and `Enter` shows the chosen one in Source, so
//! `b` can put a breakpoint there before `c` runs to it.
//!
//! - **The list.** Read from the controller at a stop ([`Cmd::Listing`](super::msg::Cmd),
//!   over `Request::SourceFiles` and `Request::Functions`): every source file and every
//!   function with line information in the main executable and the loaded libraries with
//!   debug info. It is read again when `o` is pressed at a later stop (a library may have
//!   loaded); while the program runs, `o` opens the list the last stop read. At most
//!   [`LIMIT`] files and [`LIMIT`] functions are kept.
//! - **Matching.** Typing filters the list as the query is typed: an entry matches when the
//!   query's characters appear in its name in order, ignoring ASCII case ([`score`]). The
//!   best match is first: the name's last segment equal to the query, then the query whole at
//!   a segment start, then anywhere, then spread out; ties go to the program's own code, then
//!   the shorter name. An empty query lists every entry, files first.
//! - **Keys.** Every character types into the query; `Backspace` deletes one, `Ctrl-U` all.
//!   `↑↓` (or `Ctrl-P`/`Ctrl-N`), `PgUp`/`PgDn`, `Home`/`End` and the wheel move the
//!   selection. `Enter` closes the picker and shows the selected file (at its first line) or
//!   function (at its entry line) in Source, focused; the stop, frame and values stay. `Esc`
//!   closes it. `Ctrl-C`, `Ctrl-L` and `Ctrl-Z` act as always.

use std::cell::Cell;
use std::fmt::Write as _;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::{FrameOrigin, FunctionSymbol, SourceFile};
use ratatui::buffer::Buffer;
use ratatui::layout::{Margin, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, Paragraph, Widget as _};
use unicode_width::UnicodeWidthStr as _;

use super::glyphs::Glyphs;
use super::panes::source::display_path;
use super::statusbar;
use super::theme::{Role, Theme};

/// The most files, and the most functions, one read keeps.
pub const LIMIT: usize = 100_000;

/// The low bits of a match's sort key: its index in the list (at most `2 * LIMIT`).
const INDEX_MASK: u64 = (1 << 20) - 1;

/// How many of the best matches are sorted at each key; the rest when the selection nears
/// them.
const SORTED_FIRST: usize = 1_000;

/// The entry index a match's sort key holds.
fn index(key: u64) -> usize
{
    usize::try_from(key & INDEX_MASK).unwrap_or(0)
}

/// What the picker shows while the list is read.
pub const LOADING: &str = "reading files and functions";

/// What the picker shows when nothing matches.
pub const NO_MATCH: &str = "no file or function matches";

/// What `o` says before the first stop, when no list has been read yet.
pub const NOT_STOPPED: &str = "files and functions are read at a stop: press Ctrl-C to interrupt";

/// Whether an entry is a file or a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind
{
    /// A source file.
    File,
    /// A function.
    Function,
}

/// One file or function in the picker.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry
{
    /// File or function.
    pub kind: Kind,
    /// What is matched and shown: a function's name, a file's short path.
    pub name: String,
    /// A function's `file:line`, short; empty for a file.
    pub detail: String,
    /// The file as the debug info names it: what Source shows and a breakpoint matches.
    pub file: String,
    /// The line Source shows: a function's entry line, `1` for a file.
    pub line: u32,
    /// `0` for the program's own code, then dependencies, the standard library, unknown.
    rank: u8,
    /// `name`, ASCII-lowercased, for matching.
    lower: Box<[u8]>,
    /// The letters and digits in `name` ([`mask`]): an entry missing one of the query's
    /// cannot match, and is passed over without a scan.
    mask: u64,
}

/// How an origin sorts: the program's own code first.
const fn rank(origin: FrameOrigin) -> u8
{
    match origin {
        FrameOrigin::User => 0,
        FrameOrigin::Dependency => 1,
        FrameOrigin::Std => 2,
        FrameOrigin::Unknown => 3,
    }
}

impl Entry
{
    pub fn new(kind: Kind, name: String, detail: String, file: String, line: u32, origin: FrameOrigin) -> Self
    {
        let lower = name.as_bytes().to_ascii_lowercase().into_boxed_slice();
        let mask = mask(&lower);
        Self {
            kind,
            name,
            detail,
            file,
            line,
            rank: rank(origin),
            lower,
            mask,
        }
    }

    /// A source file, named relative to `roots` (`std/…` for the standard library).
    #[must_use]
    pub fn file(file: &SourceFile, roots: &[PathBuf]) -> Self
    {
        let name = display_path(&file.path, roots);
        Self::new(Kind::File, name, String::new(), file.path.clone(), 1, file.origin)
    }

    /// A function, with its entry's `file:line`.
    #[must_use]
    pub fn function(function: &FunctionSymbol, roots: &[PathBuf]) -> Self
    {
        let detail = format!("{}:{}", display_path(&function.file, roots), function.line);
        Self::new(
            Kind::Function,
            function.name.clone(),
            detail,
            function.file.clone(),
            function.line,
            function.origin,
        )
    }

    /// The picker's row text: kind, name and the function's place.
    #[must_use]
    pub fn row(&self) -> String
    {
        let kind = match self.kind {
            Kind::File => "file",
            Kind::Function => "fn  ",
        };
        if self.detail.is_empty() {
            format!("{kind}  {}", self.name)
        } else {
            format!("{kind}  {}  {}", self.name, self.detail)
        }
    }
}

/// One bit per ASCII letter and digit in `text` (lowercased).
fn mask(text: &[u8]) -> u64
{
    let mut mask = 0;
    for &byte in text {
        match byte {
            b'a'..=b'z' => mask |= 1 << (byte - b'a'),
            b'0'..=b'9' => mask |= 1 << (26 + byte - b'0'),
            _ => {}
        }
    }
    mask
}

/// Whether `name[at]` starts a segment: the start, or after a separator.
fn boundary(name: &[u8], at: usize) -> bool
{
    at == 0
        || matches!(
            name[at - 1],
            b':' | b'/' | b'_' | b'<' | b'>' | b' ' | b'.' | b'-' | b'(' | b','
        )
}

/// How well `query` (lowercased) matches `name` (lowercased); `None` when it does not, higher
/// is better.
///
/// - The last segment (after `::` or `/`, generic arguments aside) equal to `query`: 3,000.
/// - `query` whole at a segment start: 2,000; anywhere: 1,000; earlier is better.
/// - Otherwise its characters in order: one point each, more for one right after another or
///   at a segment start.
#[must_use]
pub fn score(name: &[u8], query: &[u8]) -> Option<i32>
{
    if query.is_empty() {
        return Some(0);
    }
    if query.len() > name.len() {
        return None;
    }
    let mut first = None;
    let mut at_boundary = None;
    let mut start = 0;
    while let Some(found) = find(&name[start..], query) {
        let at = start + found;
        first.get_or_insert(at);
        if boundary(name, at) {
            at_boundary = Some(at);
            break;
        }
        start = at + 1;
    }
    let penalty = |at: usize| i32::try_from(at.min(500)).unwrap_or(500);
    // Equal to the last segment: the name ends with the query, or with generic arguments.
    if first.is_some() && (name.ends_with(query) || name.last() == Some(&b'>')) && last_segment(name) == query {
        return Some(3_000);
    }
    if let Some(at) = at_boundary {
        return Some(2_000 - penalty(at));
    }
    if let Some(at) = first {
        return Some(1_000 - penalty(at));
    }
    // Spread out: greedy, left to right.
    let mut points = 0;
    let mut previous: Option<usize> = None;
    let mut at = 0;
    for &wanted in query {
        let found = name[at..].iter().position(|&byte| byte == wanted)? + at;
        points += 1;
        if previous.is_some_and(|previous| previous + 1 == found) {
            points += 4;
        }
        if boundary(name, found) {
            points += 6;
        }
        previous = Some(found);
        at = found + 1;
    }
    Some(points)
}

/// Where `needle` first appears in `haystack`.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize>
{
    let first = needle[0];
    let last_start = haystack.len().checked_sub(needle.len())?;
    let mut at = 0;
    while at <= last_start {
        let found = haystack[at..=last_start].iter().position(|&byte| byte == first)? + at;
        if haystack[found..found + needle.len()] == *needle {
            return Some(found);
        }
        at = found + 1;
    }
    None
}

/// The last segment of a name: after the last `::` or `/`, without generic arguments at
/// its end (`bump` of `<my_crate::Counter>::bump`, `identity` of `my_crate::identity::<u64>`).
fn last_segment(name: &[u8]) -> &[u8]
{
    let mut end = name.len();
    if name.last() == Some(&b'>') {
        let mut depth = 0_usize;
        for (at, &byte) in name.iter().enumerate().rev() {
            match byte {
                b'>' => depth += 1,
                b'<' => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        end = at;
                        break;
                    }
                }
                _ => {}
            }
        }
    }
    let head = name[..end].strip_suffix(b"::").unwrap_or(&name[..end]);
    let start = head
        .iter()
        .rposition(|&byte| byte == b':' || byte == b'/')
        .map_or(0, |at| at + 1);
    &head[start..]
}

/// What a key does while the picker is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PickerKey
{
    /// `Esc`: close it.
    Close,
    /// The query or the selection changed.
    Changed,
    /// `Enter`: close it and show this file at this line.
    Show(String, u32),
    /// Not one of its keys.
    Ignored,
}

/// The file and function list and the picker's query and selection.
#[derive(Debug, Default)]
pub struct Picker
{
    /// Files first, then functions, each in the controller's order.
    entries: Vec<Entry>,
    /// The stop the list was read at.
    read_at: Option<u64>,
    /// Files and functions the controller had past [`LIMIT`].
    dropped: usize,
    /// The picker is open.
    open: bool,
    /// A read was asked for and not answered.
    loading: bool,
    /// What was typed.
    query: String,
    /// The sort keys ([`INDEX_MASK`] holds the entry's index) of the entries that match
    /// `query`, best first for the first `sorted`; the rest are sorted when the selection
    /// nears them.
    matches: Vec<u64>,
    /// How many of `matches` are in order.
    sorted: usize,
    /// The query `matches` was computed for: a longer one only narrows them.
    matched: Option<String>,
    /// The selected index into `matches`.
    selected: usize,
    /// The first row the last draw showed.
    top: Cell<usize>,
    /// The rows the last draw showed, for paging.
    page: Cell<usize>,
}

impl Picker
{
    /// Whether the picker is open.
    #[must_use]
    pub const fn is_open(&self) -> bool
    {
        self.open
    }

    /// Whether the list was read at stop `stop_generation`.
    #[must_use]
    pub fn read_at(&self, stop_generation: u64) -> bool
    {
        self.read_at == Some(stop_generation)
    }

    /// Whether a read was asked for and not answered.
    #[must_use]
    pub const fn is_loading(&self) -> bool
    {
        self.loading
    }

    /// Whether a list was read at any stop.
    #[must_use]
    pub const fn has_list(&self) -> bool
    {
        self.read_at.is_some()
    }

    /// Open on the list read last, with an empty query.
    pub fn open(&mut self)
    {
        self.open = true;
        self.query.clear();
        self.refilter();
    }

    /// Open while the list is read.
    pub fn open_loading(&mut self)
    {
        self.loading = true;
        self.open();
    }

    /// Close; the list stays for the next `o`.
    pub fn close(&mut self)
    {
        self.open = false;
    }

    /// The read failed: close the picker if it waited for it.
    pub fn failed(&mut self)
    {
        if std::mem::take(&mut self.loading) {
            self.open = false;
        }
    }

    /// The list read at stop `stop_generation`: `files` and `functions`, of `total` the
    /// controller has. The query typed meanwhile is applied to it.
    pub fn loaded(&mut self, stop_generation: u64, entries: Vec<Entry>, total: usize)
    {
        self.dropped = total.saturating_sub(entries.len());
        self.entries = entries;
        self.read_at = Some(stop_generation);
        self.loading = false;
        self.matched = None;
        self.refilter();
    }

    /// The query typed.
    #[cfg(test)]
    #[must_use]
    pub fn query(&self) -> &str
    {
        &self.query
    }

    /// The matching entries, best first.
    #[cfg(test)]
    pub fn matches(&self) -> impl ExactSizeIterator<Item = &Entry>
    {
        self.matches.iter().map(|&key| &self.entries[index(key)])
    }

    /// The selected entry.
    #[must_use]
    pub fn selected(&self) -> Option<&Entry>
    {
        self.entries.get(index(*self.matches.get(self.selected)?))
    }

    /// Match the entries against the query, best first, and select the best.
    fn refilter(&mut self)
    {
        let query = self.query.as_bytes().to_ascii_lowercase();
        // A query that extends the last one can only match fewer of the same entries.
        let narrows = self
            .matched
            .as_ref()
            .is_some_and(|matched| !matched.is_empty() && self.query.starts_with(matched.as_str()));
        let candidates: Vec<usize> = if narrows {
            self.matches.iter().map(|&key| index(key)).collect()
        } else {
            (0..self.entries.len()).collect()
        };
        let entries = &self.entries;
        let wanted = mask(&query);
        // One sort key per match, best first: the score (higher first), the origin, the
        // name's length, then the list's order, packed so the sort compares integers.
        let mut keys: Vec<u64> = candidates
            .into_iter()
            .filter_map(|index| {
                let entry = &entries[index];
                if entry.mask & wanted != wanted {
                    return None;
                }
                let score = u64::try_from(score(&entry.lower, &query)?.clamp(0, 0xFF_FFFF)).unwrap_or(0);
                let length = u64::try_from(entry.lower.len().min(0xFFFF)).unwrap_or(0xFFFF);
                let index = u64::try_from(index).unwrap_or(INDEX_MASK) & INDEX_MASK;
                Some((0xFF_FFFF - score) << 40 | u64::from(entry.rank & 0xF) << 36 | length << 20 | index)
            })
            .collect();
        // Only the first rows are sorted now: a full sort of every match is the slow part of
        // a key on a large list, and the selection rarely goes far down.
        self.sorted = keys.len();
        if !query.is_empty() && keys.len() > SORTED_FIRST {
            keys.select_nth_unstable(SORTED_FIRST);
            keys[..SORTED_FIRST].sort_unstable();
            self.sorted = SORTED_FIRST;
        } else if !query.is_empty() {
            keys.sort_unstable();
        }
        self.matches = keys;
        self.matched = Some(self.query.clone());
        self.selected = 0;
        self.top.set(0);
    }

    /// Move the selection by `rows` (negative: up), within the matches.
    pub fn move_by(&mut self, rows: isize)
    {
        self.selected = self
            .selected
            .saturating_add_signed(rows)
            .min(self.matches.len().saturating_sub(1));
        // Sort the rest before the selection or the page below it reaches them.
        if self.selected + 2 * self.page.get().max(100) >= self.sorted {
            self.matches[self.sorted..].sort_unstable();
            self.sorted = self.matches.len();
        }
    }

    /// What `key` does while the picker is open.
    pub fn key(&mut self, key: KeyEvent) -> PickerKey
    {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if key.modifiers.contains(KeyModifiers::ALT) {
            return PickerKey::Ignored;
        }
        let page = isize::try_from(self.page.get().max(1)).unwrap_or(1);
        match key.code {
            KeyCode::Esc => return PickerKey::Close,
            KeyCode::Enter => {
                return match self.selected() {
                    Some(entry) => PickerKey::Show(entry.file.clone(), entry.line),
                    None => PickerKey::Ignored,
                };
            }
            KeyCode::Up => self.move_by(-1),
            KeyCode::Down => self.move_by(1),
            KeyCode::Char('p') if ctrl => self.move_by(-1),
            KeyCode::Char('n') if ctrl => self.move_by(1),
            KeyCode::PageUp => self.move_by(-page),
            KeyCode::PageDown => self.move_by(page),
            KeyCode::Home => self.move_by(isize::MIN),
            KeyCode::End => self.move_by(isize::MAX),
            KeyCode::Char('u') if ctrl => {
                self.query.clear();
                self.refilter();
            }
            KeyCode::Backspace => {
                if self.query.pop().is_none() {
                    return PickerKey::Ignored;
                }
                self.refilter();
            }
            KeyCode::Char(c) if !ctrl && !c.is_control() => {
                self.query.push(c);
                self.refilter();
            }
            _ => return PickerKey::Ignored,
        }
        PickerKey::Changed
    }

    /// Draw the picker over `body`: the query, then the matches.
    pub fn render(&self, theme: Theme, glyphs: &'static Glyphs, body: Rect, buf: &mut Buffer)
    {
        let inside = body.inner(Margin::new(2, 1));
        let area = if inside.width < 30 || inside.height < 6 {
            body
        } else {
            inside
        };
        // The query takes the first row inside the border.
        let page = usize::from(area.height.saturating_sub(3)).max(1);
        let text_width = usize::from(area.width.saturating_sub(4));
        self.page.set(page);
        let selected = self.selected;
        let top = self.top.get().min(selected).max((selected + 1).saturating_sub(page));
        self.top.set(top);

        let mut lines = vec![Line::from(vec![
            Span::styled("> ", theme.style(Role::Focus)),
            Span::raw(self.query.clone()),
            Span::styled(" ", theme.style(Role::Selection)),
        ])];
        if self.loading {
            lines.push(Line::styled(LOADING, theme.style(Role::Dim)));
        } else if self.matches.is_empty() {
            lines.push(Line::styled(NO_MATCH, theme.style(Role::Dim)));
        } else {
            lines.extend(self.matches.iter().enumerate().skip(top).take(page).map(|(row, &key)| {
                let mut text = self.entries[index(key)].row();
                if text.width() > text_width {
                    text = statusbar::cut(&text, text_width, glyphs.ellipsis);
                }
                if row == selected {
                    let pad = text_width.saturating_sub(text.width());
                    Line::styled(text + &" ".repeat(pad), theme.style(Role::Selection))
                } else {
                    Line::raw(text)
                }
            }));
        }

        let mut footer = format!(" {} of {}", self.matches.len(), self.entries.len());
        if self.dropped > 0 {
            let _ = write!(footer, " ({} more not listed)", self.dropped);
        }
        let _ = write!(footer, " {} Enter shows {} Esc closes ", glyphs.separator, glyphs.separator);
        let block = Block::bordered()
            .border_set(glyphs.focused_border)
            .border_style(theme.style(Role::Focus))
            .title(Line::styled(" Open file or function ", theme.style(Role::Focus)))
            .title_bottom(Line::styled(footer, theme.style(Role::Focus)).right_aligned());
        Clear.render(area, buf);
        let inner = block.inner(area).inner(Margin::new(1, 0));
        block.render(area, buf);
        Paragraph::new(lines).render(inner, buf);
    }
}

#[cfg(test)]
mod tests;
