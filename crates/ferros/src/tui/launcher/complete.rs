//! Filesystem path completion and shell-style argument splitting for the TUI launcher.

use std::fs;
use std::path::{Path, PathBuf};

/// Result of filesystem path completion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PathCompletion
{
    None,
    Single(String),
    Multiple
    {
        common: String,
        candidates: Vec<String>,
    },
}

/// Expand a leading `~` or `~/` using `home`.
pub(super) fn expand_tilde(raw: &str, home: Option<&Path>) -> PathBuf
{
    if let Some(home) = home {
        if raw == "~" {
            return home.to_path_buf();
        }
        if let Some(rest) = raw.strip_prefix("~/") {
            return home.join(rest);
        }
    }
    PathBuf::from(raw)
}

/// Complete a partial filesystem path `input` relative to `work_dir` (and `home_dir` for `~/`).
#[must_use]
pub fn complete_path(input: &str, work_dir: &Path, home_dir: Option<&Path>, dirs_only: bool) -> PathCompletion
{
    // `/` is one byte, so the split just past it is a char boundary.
    let (display_dir, name_prefix) = match input.rfind('/') {
        Some(slash) => input.split_at_checked(slash + 1).unwrap_or(("", input)),
        None => ("", input),
    };

    let search_dir = if display_dir.is_empty() {
        work_dir.to_path_buf()
    } else if display_dir == "~/" {
        match home_dir {
            Some(home) => home.to_path_buf(),
            None => return PathCompletion::None,
        }
    } else if let Some(rest) = display_dir.strip_prefix("~/") {
        match home_dir {
            Some(home) => home.join(rest),
            None => return PathCompletion::None,
        }
    } else {
        let path = Path::new(display_dir);
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            work_dir.join(path)
        }
    };

    let Ok(read_dir) = fs::read_dir(&search_dir) else {
        return PathCompletion::None;
    };

    let show_hidden = name_prefix.starts_with('.');
    let mut matches: Vec<String> = Vec::new();
    for entry in read_dir.flatten() {
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        if !name.starts_with(name_prefix) {
            continue;
        }
        let is_dir = entry.path().is_dir();
        if dirs_only && !is_dir {
            continue;
        }
        let mut completed = format!("{display_dir}{name}");
        if is_dir {
            completed.push('/');
        }
        matches.push(completed);
    }

    matches.sort();
    match matches.len() {
        0 => PathCompletion::None,
        1 => PathCompletion::Single(matches.remove(0)),
        _ => {
            let common = longest_common_prefix(&matches);
            PathCompletion::Multiple {
                common,
                candidates: matches,
            }
        }
    }
}

fn longest_common_prefix(items: &[String]) -> String
{
    let Some(first) = items.first() else {
        return String::new();
    };
    let mut end = first.len();
    for item in &items[1..] {
        let shared = first
            .chars()
            .zip(item.chars())
            .take_while(|(a, b)| a == b)
            .map(|(a, _)| a.len_utf8())
            .sum();
        end = end.min(shared);
    }
    // `end` sums whole chars of `first`'s shared prefix, so it is a char boundary.
    first.get(..end).unwrap_or_default().to_owned()
}

/// Split a shell-like argument string supporting `'single'`, `"double"`, and `\escape`.
///
/// # Errors
///
/// Returns an error if a single or double quote is not closed.
pub fn split_shell_words(input: &str) -> Result<Vec<String>, String>
{
    let mut words = Vec::new();
    let mut current = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(ch) = chars.next() {
        match quote {
            Some('\'') => {
                if ch == '\'' {
                    quote = None;
                } else {
                    current.push(ch);
                }
            }
            Some('"') => match ch {
                '"' => quote = None,
                '\\' => {
                    if let Some(&next) = chars.peek()
                        && matches!(next, '"' | '\\' | '$' | '`')
                    {
                        current.push(next);
                        chars.next();
                    } else {
                        current.push('\\');
                    }
                }
                _ => current.push(ch),
            },
            Some(_) => unreachable!(),
            None => match ch {
                c if c.is_ascii_whitespace() => {
                    if in_word {
                        words.push(std::mem::take(&mut current));
                        in_word = false;
                    }
                }
                '\'' | '"' => {
                    quote = Some(ch);
                    in_word = true;
                }
                '\\' => {
                    in_word = true;
                    if let Some(next) = chars.next() {
                        current.push(next);
                    } else {
                        current.push('\\');
                    }
                }
                _ => {
                    in_word = true;
                    current.push(ch);
                }
            },
        }
    }

    if let Some(open) = quote {
        return Err(format!("unterminated {open} quote"));
    }
    if in_word {
        words.push(current);
    }
    Ok(words)
}
