//! Single-line text editor and viewport slicing helpers for the TUI launcher.

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use unicode_width::{UnicodeWidthChar as _, UnicodeWidthStr as _};

use super::super::statusbar;

/// Single-line text editor used for form inputs and the attach filter.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct TextField
{
    pub(super) text: String,
    pub(super) cursor: usize,
}

impl TextField
{
    pub(super) fn set(&mut self, text: impl Into<String>)
    {
        self.text = text.into();
        self.cursor = self.text.len();
    }

    pub(super) fn insert_str(&mut self, s: &str)
    {
        let clean: String = s.chars().map(|ch| if ch == '\r' || ch == '\n' { ' ' } else { ch }).collect();
        self.text.insert_str(self.cursor, &clean);
        self.cursor += clean.len();
    }

    /// The text before the cursor and the text from it on. The cursor is always on a char
    /// boundary; were it not, the whole text counts as before it rather than panicking.
    fn halves(&self) -> (&str, &str)
    {
        self.text.split_at_checked(self.cursor).unwrap_or((&self.text, ""))
    }

    fn char_left(&self) -> usize
    {
        self.halves().0.char_indices().next_back().map_or(0, |(idx, _)| idx)
    }

    fn char_right(&self) -> usize
    {
        self.halves()
            .1
            .chars()
            .next()
            .map_or(self.text.len(), |ch| self.cursor + ch.len_utf8())
    }

    fn word_left(&self) -> usize
    {
        let trimmed = self.halves().0.trim_end();
        trimmed
            .rfind(|ch: char| ch.is_whitespace() || ch == '/')
            .map_or(0, |idx| idx + 1)
    }

    /// The end of the word after the cursor; `/` separates words, as in [`Self::word_left`].
    fn word_right(&self) -> usize
    {
        let separator = |ch: char| ch.is_whitespace() || ch == '/';
        let word = self.halves().1.trim_start_matches(separator);
        let rest = word.trim_start_matches(|ch: char| !separator(ch));
        self.text.len() - rest.len()
    }

    fn delete_to(&mut self, target: usize)
    {
        let (start, end) = if target < self.cursor {
            (target, self.cursor)
        } else {
            (self.cursor, target)
        };
        if start < end {
            self.text.replace_range(start..end, "");
            self.cursor = start;
        }
    }

    /// Apply a text-editing key. Returns `true` if handled.
    pub(super) fn handle_key(&mut self, key: KeyEvent) -> bool
    {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Backspace if alt => self.delete_to(self.word_left()),
            KeyCode::Backspace => self.delete_to(self.char_left()),
            KeyCode::Delete => self.delete_to(self.char_right()),
            KeyCode::Left if ctrl || alt => self.cursor = self.word_left(),
            KeyCode::Left => self.cursor = self.char_left(),
            KeyCode::Right if ctrl || alt => self.cursor = self.word_right(),
            KeyCode::Right => self.cursor = self.char_right(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Char('a') if ctrl && !alt => self.cursor = 0,
            KeyCode::Char('e') if ctrl && !alt => self.cursor = self.text.len(),
            KeyCode::Char('b') if ctrl && !alt => self.cursor = self.char_left(),
            KeyCode::Char('f') if ctrl && !alt => self.cursor = self.char_right(),
            KeyCode::Char('d') if ctrl && !alt => self.delete_to(self.char_right()),
            KeyCode::Char('u') if ctrl && !alt => self.delete_to(0),
            KeyCode::Char('k') if ctrl && !alt => self.delete_to(self.text.len()),
            KeyCode::Char('w') if ctrl && !alt => self.delete_to(self.word_left()),
            KeyCode::Char(ch) if !ctrl && !alt => {
                self.text.insert(self.cursor, ch);
                self.cursor += ch.len_utf8();
            }
            _ => return false,
        }
        true
    }
}

/// Truncate `text` to `width` display columns, appending `ellipsis` only when cut.
pub(super) fn truncate(text: &str, width: usize, ellipsis: &str) -> String
{
    if text.width() <= width {
        text.to_owned()
    } else {
        statusbar::cut(text, width, ellipsis)
    }
}

/// Keep `selected` visible within a viewport of `height` rows.
pub(super) const fn scroll_window(top: usize, selected: usize, height: usize) -> usize
{
    if selected < top {
        selected
    } else if selected >= top + height {
        selected + 1 - height
    } else {
        top
    }
}

/// Slice `text` to fit within `width` columns while keeping `cursor` (byte offset) visible.
/// Returns the visible slice and the cursor's display column within it.
pub(super) fn visible_window(text: &str, cursor: usize, width: usize) -> (String, usize)
{
    if width == 0 {
        return (String::new(), 0);
    }
    // A cursor past the end or inside a char counts from the char boundary at or before it.
    let (before, _) = text.split_at(text.floor_char_boundary(cursor));
    let before_w = before.width();
    if text.width() <= width {
        return (text.to_owned(), before_w);
    }
    let target_start = before_w.saturating_sub(width.saturating_sub(1));
    let mut col = 0;
    let mut start_byte = 0;
    for (idx, ch) in text.char_indices() {
        if col >= target_start {
            start_byte = idx;
            break;
        }
        col += ch.width().unwrap_or(0);
        start_byte = idx + ch.len_utf8();
    }
    let mut out = String::new();
    let mut out_w = 0;
    // `start_byte` comes from `char_indices`, so it is a char boundary.
    for ch in text.get(start_byte..).unwrap_or_default().chars() {
        let w = ch.width().unwrap_or(0);
        if out_w + w > width {
            break;
        }
        out.push(ch);
        out_w += w;
    }
    let cursor_col = before_w.saturating_sub(col).min(width.saturating_sub(1));
    (out, cursor_col)
}

#[cfg(test)]
mod tests
{
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    use super::{TextField, visible_window};

    #[test]
    fn visible_window_takes_a_cursor_inside_a_char_without_panicking()
    {
        // Byte 1 is inside `é`; the window counts from the boundary before it.
        assert_eq!(visible_window("é/x", 1, 10), ("é/x".to_owned(), 0));
        assert_eq!(visible_window("é/x", 99, 10), ("é/x".to_owned(), 3));
        let (_, col) = visible_window("ééééé", 3, 3);
        assert!(col <= 3);
    }

    #[test]
    fn a_cursor_inside_a_char_moves_without_panicking()
    {
        let mut field = TextField::default();
        field.set("é日");
        // Never set by the field itself; a stray offset counts the whole text as before it.
        field.cursor = 1;
        assert_eq!(field.halves(), ("é日", ""));
        assert_eq!(field.char_left(), "é".len());
        assert_eq!(field.char_right(), field.text.len());
        assert_eq!(field.word_right(), field.text.len());
        assert_eq!(field.word_left(), 0);
    }

    #[test]
    fn halves_split_at_the_cursor()
    {
        let mut field = TextField::default();
        field.set("ü/日本");
        field.cursor = "ü/".len();
        assert_eq!(field.halves(), ("ü/", "日本"));
    }

    #[test]
    fn visible_window_scrolls_wide_text_to_keep_the_cursor()
    {
        // Ten 2-column chars in 6 columns, cursor at the end: the last chars show.
        let text = "日".repeat(10);
        let (shown, col) = visible_window(&text, text.len(), 6);
        assert_eq!(shown, "日日");
        assert!(col <= 5, "{col}");
        // Cursor at the start shows the first chars.
        let (shown, col) = visible_window(&text, 0, 6);
        assert_eq!((shown.as_str(), col), ("日日日", 0));
    }

    #[test]
    fn non_ascii_words_move_by_whole_chars()
    {
        let mut field = TextField::default();
        field.set("~/bïn/日本 app");
        for _ in 0..4 {
            assert!(field.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL)));
            assert!(field.text.is_char_boundary(field.cursor));
        }
        for _ in 0..4 {
            assert!(field.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)));
            assert!(field.text.is_char_boundary(field.cursor));
        }
    }

    #[test]

    fn ctrl_or_alt_right_moves_to_the_end_of_the_next_word()
    {
        let mut field = TextField::default();
        field.set("~/bin/my app");
        field.cursor = 0;
        for (modifiers, cursor) in [
            (KeyModifiers::CONTROL, 1),
            (KeyModifiers::CONTROL, 5),
            (KeyModifiers::ALT, 8),
            (KeyModifiers::ALT, 12),
            (KeyModifiers::CONTROL, 12),
        ] {
            assert!(field.handle_key(KeyEvent::new(KeyCode::Right, modifiers)));
            assert_eq!(field.cursor, cursor, "{modifiers:?}");
        }
        assert!(field.handle_key(KeyEvent::new(KeyCode::Left, KeyModifiers::CONTROL)));
        assert_eq!(field.cursor, 9);
        assert!(field.handle_key(KeyEvent::new(KeyCode::Right, KeyModifiers::NONE)));
        assert_eq!(field.cursor, 10);
    }
}
