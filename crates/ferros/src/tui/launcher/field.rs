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

    fn char_left(&self) -> usize
    {
        self.text[..self.cursor].char_indices().next_back().map_or(0, |(idx, _)| idx)
    }

    fn char_right(&self) -> usize
    {
        self.text[self.cursor..]
            .chars()
            .next()
            .map_or(self.text.len(), |ch| self.cursor + ch.len_utf8())
    }

    fn word_left(&self) -> usize
    {
        let before = &self.text[..self.cursor];
        let trimmed = before.trim_end();
        trimmed
            .rfind(|ch: char| ch.is_whitespace() || ch == '/')
            .map_or(0, |idx| idx + 1)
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
    let before = &text[..cursor.min(text.len())];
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
    for ch in text[start_byte..].chars() {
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
