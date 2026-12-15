//! The `:` command line: a one-line editor on the message line, its history, and completion
//! of command names.
//!
//! Design: `docs/design/tui.md`, "Command line". [`CommandLine`] holds the text and the cursor
//! and turns a key into an [`Edit`]; [`AppState`](super::state::AppState) opens it on `:`,
//! sends an [`Edit::Run`] line to the driver and closes it on [`Edit::Cancel`].
//!
//! Keys (emacs-style, as the REPL's editor):
//!
//! - `Left`/`Right` (`Ctrl-B`/`Ctrl-F`) move one character, `Alt-B`/`Alt-F` and
//!   `Ctrl-Left`/`Ctrl-Right` one word, `Home`/`End` (`Ctrl-A`/`Ctrl-E`) to either end;
//! - `Backspace` and `Delete` (`Ctrl-D`) delete a character, `Ctrl-W` and `Alt-Backspace` the
//!   word before the cursor, `Alt-D` the word after it, `Ctrl-U` and `Ctrl-K` everything before
//!   and after it. `Backspace` on an empty line closes it;
//! - `Up`/`Down` (`Ctrl-P`/`Ctrl-N`) walk the [`History`]; `Down` past the newest entry brings
//!   back the line being typed;
//! - `Tab` completes the command name under the cursor from the REPL registry
//!   ([`commands::COMMANDS`], names and aliases) and the commands the TUI adds
//!   ([`super::commands`]): one match completes it and adds a space,
//!   several extend it to their common prefix (`br` to `break`);
//! - `Enter` runs the line ([`Edit::Run`]) and `Esc` cancels it.
//!
//! A word is a run of non-whitespace. The history is the REPL's own file
//! ([`crate::config::history`]), read and written with the same `rustyline` file history, so a
//! line typed in either front end is in the other's history.

use std::fmt;
use std::path::PathBuf;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ferros_utils::warn;
use rustyline::history::{FileHistory, History as _};

use crate::repl::commands;

/// What a key did to the line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Edit
{
    /// The line or the cursor may have changed; the line stays open.
    Edited,
    /// `Enter`: run this line and close the editor.
    Run(String),
    /// `Esc`, or `Backspace` on an empty line: close the editor.
    Cancel,
}

/// The text being typed after `:` and where the cursor is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandLine
{
    text: String,
    /// A byte offset on a character boundary of `text`.
    cursor: usize,
    /// The history entry shown, counted from the oldest, while `Up`/`Down` walk it.
    browse: Option<usize>,
    /// The line being typed before `Up` replaced it.
    draft: String,
}

impl CommandLine
{
    /// An empty line.
    #[must_use]
    pub fn new() -> Self
    {
        Self::default()
    }

    /// A line that starts with `text`, the cursor at its end (`g` in Memory opens
    /// `:memory `).
    #[must_use]
    pub fn with_text(text: &str) -> Self
    {
        Self {
            text: text.to_owned(),
            cursor: text.len(),
            ..Self::default()
        }
    }

    /// The text typed so far.
    #[must_use]
    pub fn text(&self) -> &str
    {
        &self.text
    }

    /// The cursor's byte offset in [`text`](Self::text).
    #[must_use]
    pub const fn cursor(&self) -> usize
    {
        self.cursor
    }

    /// Apply `key`, with `history` for `Up` and `Down`.
    pub fn key(&mut self, key: KeyEvent, history: &History) -> Edit
    {
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        let alt = key.modifiers.contains(KeyModifiers::ALT);
        match key.code {
            KeyCode::Esc => return Edit::Cancel,
            KeyCode::Enter => return Edit::Run(std::mem::take(&mut self.text)),
            KeyCode::Backspace if self.text.is_empty() => return Edit::Cancel,
            KeyCode::Backspace if alt => self.delete_to(self.word_left()),
            KeyCode::Backspace => self.delete_to(self.char_left()),
            KeyCode::Delete => self.delete_to(self.char_right()),
            KeyCode::Left if ctrl || alt => self.cursor = self.word_left(),
            KeyCode::Right if ctrl || alt => self.cursor = self.word_right(),
            KeyCode::Left => self.cursor = self.char_left(),
            KeyCode::Right => self.cursor = self.char_right(),
            KeyCode::Home => self.cursor = 0,
            KeyCode::End => self.cursor = self.text.len(),
            KeyCode::Up => self.older(history),
            KeyCode::Down => self.newer(history),
            KeyCode::Tab if !ctrl && !alt => return self.complete(),
            KeyCode::Char(c) if ctrl && !alt => match c {
                'a' => self.cursor = 0,
                'e' => self.cursor = self.text.len(),
                'b' => self.cursor = self.char_left(),
                'f' => self.cursor = self.char_right(),
                'd' => self.delete_to(self.char_right()),
                'w' => self.delete_to(self.word_left()),
                'u' => self.delete_to(0),
                'k' => self.delete_to(self.text.len()),
                'p' => self.older(history),
                'n' => self.newer(history),
                _ => {}
            },
            KeyCode::Char(c) if alt && !ctrl => match c {
                'b' => self.cursor = self.word_left(),
                'f' => self.cursor = self.word_right(),
                'd' => self.delete_to(self.word_right()),
                _ => {}
            },
            KeyCode::Char(c) if !ctrl && !alt => {
                self.text.insert(self.cursor, c);
                self.cursor += c.len_utf8();
            }
            _ => {}
        }
        Edit::Edited
    }

    /// Replace the whole line, cursor at its end.
    fn set(&mut self, text: String)
    {
        self.cursor = text.len();
        self.text = text;
    }

    /// Delete between the cursor and `to` (either side); the cursor ends at the lower end.
    fn delete_to(&mut self, to: usize)
    {
        let (start, end) = if to < self.cursor {
            (to, self.cursor)
        } else {
            (self.cursor, to)
        };
        self.text.replace_range(start..end, "");
        self.cursor = start;
    }

    /// The text before the cursor and the text from it on. The cursor is always on a char
    /// boundary; were it not, the whole line counts as before it rather than panicking.
    fn halves(&self) -> (&str, &str)
    {
        self.text.split_at_checked(self.cursor).unwrap_or((&self.text, ""))
    }

    /// The boundary of the character before the cursor.
    fn char_left(&self) -> usize
    {
        self.halves().0.char_indices().next_back().map_or(0, |(at, _)| at)
    }

    /// The boundary of the character after the cursor.
    fn char_right(&self) -> usize
    {
        self.halves()
            .1
            .chars()
            .next()
            .map_or(self.cursor, |c| self.cursor + c.len_utf8())
    }

    /// The start of the word before the cursor: skip whitespace, then the word.
    fn word_left(&self) -> usize
    {
        let before = self.halves().0.trim_end();
        before.trim_end_matches(|c: char| !c.is_whitespace()).len()
    }

    /// The end of the word after the cursor: skip whitespace, then the word.
    fn word_right(&self) -> usize
    {
        let word = self.halves().1.trim_start();
        let rest = word.trim_start_matches(|c: char| !c.is_whitespace());
        self.text.len() - rest.len()
    }

    /// `Up`: the entry before the one shown, keeping the typed line as the draft.
    fn older(&mut self, history: &History)
    {
        let next = match self.browse {
            None if history.len() == 0 => return,
            None => {
                self.draft = self.text.clone();
                history.len() - 1
            }
            Some(0) => return,
            Some(at) => at - 1,
        };
        self.browse = Some(next);
        if let Some(entry) = history.get(next) {
            self.set(entry.to_owned());
        }
    }

    /// `Down`: the entry after the one shown, or the draft past the newest.
    fn newer(&mut self, history: &History)
    {
        let Some(at) = self.browse else { return };
        if at + 1 < history.len() {
            self.browse = Some(at + 1);
            if let Some(entry) = history.get(at + 1) {
                self.set(entry.to_owned());
            }
        } else {
            self.browse = None;
            let draft = std::mem::take(&mut self.draft);
            self.set(draft);
        }
    }

    /// `Tab`: complete the command name the cursor ends, when it is the line's first word.
    fn complete(&mut self) -> Edit
    {
        let (before, after) = self.halves();
        let prefix = before.trim_start();
        if prefix.contains(char::is_whitespace) {
            return Edit::Edited;
        }
        // Only at the end of the name: completing inside a word would split it.
        if after.starts_with(|c: char| !c.is_whitespace()) {
            return Edit::Edited;
        }
        let names = command_names(prefix);
        let Some(common) = common_prefix(&names) else {
            return Edit::Edited;
        };
        // Every name starts with `prefix`, so their common prefix does too.
        let mut insert = common.strip_prefix(prefix).unwrap_or_default().to_owned();
        if names.len() == 1 && !after.starts_with(' ') {
            insert.push(' ');
        }
        self.text.insert_str(self.cursor, &insert);
        self.cursor += insert.len();
        Edit::Edited
    }
}

/// Every command name and alias of the REPL registry, then every command the TUI adds
/// ([`super::commands::COMMANDS`]) but the [`SHADOWED`](super::commands::SHADOWED) ones, that
/// starts with `prefix`, in `help` order.
#[must_use]
pub fn command_names(prefix: &str) -> Vec<&'static str>
{
    commands::COMMANDS
        .iter()
        .flat_map(|command| command.names().iter().copied())
        .chain(
            super::commands::COMMANDS
                .iter()
                .map(|command| command.name)
                .filter(|name| !super::commands::SHADOWED.contains(name)),
        )
        .filter(|name| name.starts_with(prefix))
        .collect()
}

/// The longest prefix every name in `names` shares; `None` when there are none.
fn common_prefix<'a>(names: &[&'a str]) -> Option<&'a str>
{
    let (first, rest) = names.split_first()?;
    // Each step narrows to a char boundary of `first`: where a char differs, or where the
    // shorter of the two ends (both prefixes of each other up to there).
    let shared = rest.iter().fold(*first, |shared, name| {
        let len = shared
            .char_indices()
            .zip(name.chars())
            .find(|((_, a), b)| a != b)
            .map_or_else(|| shared.len().min(name.len()), |((at, _), _)| at);
        shared.get(..len).unwrap_or_default()
    });
    Some(shared)
}

/// The command lines run before, oldest first, shared with the REPL through its history file.
pub struct History
{
    entries: FileHistory,
    path: Option<PathBuf>,
}

impl History
{
    /// The history of `path` (none when `None`); a missing or unreadable file is an empty
    /// history that is created on the first [`add`](Self::add).
    #[must_use]
    pub fn load(path: Option<PathBuf>) -> Self
    {
        let mut entries = FileHistory::new();
        if let Some(path) = &path
            && path.exists()
            && let Err(error) = entries.load(path)
        {
            warn!("could not read the history from {}: {error}", path.display());
        }
        Self { entries, path }
    }

    /// A history kept in memory only.
    #[must_use]
    pub fn in_memory() -> Self
    {
        Self::load(None)
    }

    /// Remember `line` (trimmed; a blank line is not kept) and append it to the file.
    pub fn add(&mut self, line: &str)
    {
        let line = line.trim();
        if line.is_empty() {
            return;
        }
        let _ = self.entries.add(line);
        if let Some(path) = &self.path
            && let Err(error) = self.entries.append(path)
        {
            warn!("could not save the history to {}: {error}", path.display());
        }
    }

    /// How many entries there are.
    #[must_use]
    pub fn len(&self) -> usize
    {
        self.entries.len()
    }

    /// The entry at `index`, counted from the oldest.
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&str>
    {
        (index < self.entries.len()).then(|| self.entries[index].as_str())
    }
}

impl fmt::Debug for History
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        f.debug_struct("History")
            .field("len", &self.entries.len())
            .field("path", &self.path)
            .finish()
    }
}

#[cfg(test)]
mod tests;
