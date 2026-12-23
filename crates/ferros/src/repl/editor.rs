//! The interactive line editor: rustyline with command-name Tab completion
//! ([`CommandHelper`]) and gdb-style blank-Enter repeat ([`Repeat`]).
//!
//! Only [`Input::Editor`](super::Input::Editor) uses this; batch files and piped stdin
//! skip blank lines as before.

use std::io;
use std::path::Path;
use std::time::Duration;

use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::DefaultHistory;
use rustyline::validate::Validator;
use rustyline::{Context, Helper};

use super::{commands, is_skipped, split_line};
use crate::platform;
use crate::tui::input::TerminalInput;

/// Completes registered REPL command names and aliases in the first word of the line.
#[derive(Debug, Default, Clone, Copy)]
pub struct CommandHelper;

/// The completions for `line` with the cursor at byte `pos`: where the replaced word
/// starts and the candidates for it. Only the command name (the first word, cursor at
/// its end) completes; arguments get none.
#[must_use]
pub fn complete_command(line: &str, pos: usize) -> (usize, Vec<&'static str>)
{
    let Some((before, after)) = line.split_at_checked(pos) else {
        return (pos, Vec::new());
    };
    let prefix = before.trim_start();
    let start = before.len() - prefix.len();
    // Completing inside a word would split it; past the first word is an argument.
    if prefix.contains(char::is_whitespace) || after.starts_with(|c: char| !c.is_whitespace()) {
        return (pos, Vec::new());
    }
    (start, commands::names_starting_with(prefix))
}

impl Completer for CommandHelper
{
    type Candidate = Pair;

    fn complete(&self, line: &str, pos: usize, _ctx: &Context<'_>) -> rustyline::Result<(usize, Vec<Pair>)>
    {
        let (start, names) = complete_command(line, pos);
        let sole = names.len() == 1;
        let pairs = names
            .into_iter()
            .map(|name| Pair {
                display: name.to_owned(),
                // A sole match is the whole name: a space readies the arguments.
                replacement: if sole { format!("{name} ") } else { name.to_owned() },
            })
            .collect();
        Ok((start, pairs))
    }
}

impl Hinter for CommandHelper
{
    type Hint = String;
}

impl Highlighter for CommandHelper {}

impl Validator for CommandHelper {}

impl Helper for CommandHelper {}

/// The last repeatable command line, run again on a blank Enter.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Repeat
{
    last: Option<String>,
}

impl Repeat
{
    /// The line to run for the entered `line`: a blank line runs the last command again
    /// when that was [`commands::REPEATABLE`] (arguments and all), otherwise it is left
    /// blank (and skipped). A `#` comment changes nothing; any other line is remembered
    /// when it is repeatable and forgets the last one otherwise.
    pub fn resolve(&mut self, line: String) -> String
    {
        if line.trim().is_empty() {
            return self.last.clone().unwrap_or(line);
        }
        if is_skipped(&line) {
            return line;
        }
        self.last = split_line(&line)
            .filter(|(name, _)| commands::repeats(name))
            .map(|_| line.trim().to_owned());
        line
    }
}

/// Whether the terminal on stdin hung up (its window was closed).
fn terminal_is_closed() -> bool
{
    matches!(platform::wait_for_terminal_input(Duration::ZERO), Ok(TerminalInput::HungUp))
}

/// rustyline with [`CommandHelper`] and a [`Repeat`].
pub struct LineEditor
{
    editor: rustyline::Editor<CommandHelper, DefaultHistory>,
    repeat: Repeat,
}

impl LineEditor
{
    /// A new editor with the history loaded from `history`, if any.
    ///
    /// # Errors
    ///
    /// The editor's initialisation error.
    pub fn new(history: Option<&Path>) -> rustyline::Result<Self>
    {
        let mut editor = rustyline::Editor::new()?;
        editor.set_helper(Some(CommandHelper));
        if let Some(path) = history {
            let _ = editor.load_history(path);
        }
        Ok(Self {
            editor,
            repeat: Repeat::default(),
        })
    }

    /// Read one line with `prompt`, adding a non-blank one to the history, and resolve a
    /// blank Enter with [`Repeat`].
    ///
    /// # Errors
    ///
    /// rustyline's, including `Interrupted` (Ctrl-C) and `Eof` (Ctrl-D). A terminal that was
    /// closed is an `Io` error, not `Eof`: the user did not end the session.
    pub fn readline(&mut self, prompt: &str) -> Result<String, ReadlineError>
    {
        let line = self.editor.readline(prompt).map_err(|error| match error {
            ReadlineError::Eof if terminal_is_closed() => {
                io::Error::new(io::ErrorKind::BrokenPipe, "the terminal was closed").into()
            }
            error => error,
        })?;
        if !line.trim().is_empty() {
            let _ = self.editor.add_history_entry(line.as_str());
        }
        Ok(self.repeat.resolve(line))
    }

    /// Save the history to `path`.
    ///
    /// # Errors
    ///
    /// rustyline's write error.
    pub fn save_history(&mut self, path: &Path) -> rustyline::Result<()>
    {
        self.editor.save_history(path)
    }
}

#[cfg(test)]
mod tests
{
    use super::{Repeat, complete_command};

    const REPEATED: &[&str] = &[
        "next", "n", "step", "s", "finish", "stepi", "si", "continue", "c", "up 2", "down",
    ];
    const NOT_REPEATED: &[&str] = &["kill", "quit", "delete 1", "break main", "print x", "bogus"];

    #[test]
    fn completes_command_names_and_aliases_by_prefix()
    {
        assert_eq!(complete_command("ne", 2), (0, vec!["next"]));
        assert_eq!(complete_command("ste", 3), (0, vec!["step", "stepi", "step-filter"]));
        assert_eq!(complete_command("  bre", 5), (2, vec!["break", "breakpoints"]));
        assert_eq!(complete_command("fi", 2), (0, vec!["finish", "fin"]));
        let all = complete_command("", 0).1;
        assert!(all.contains(&"continue") && all.contains(&"q"), "{all:?}");
        assert_eq!(complete_command("zz", 2), (0, vec![]));
    }

    #[test]
    fn completes_only_the_command_name_at_its_end()
    {
        assert_eq!(complete_command("break ma", 8), (8, vec![]));
        assert_eq!(complete_command("nex", 1), (1, vec![]));
        assert_eq!(complete_command("ne", 9), (9, vec![]));
    }

    #[test]
    fn blank_enter_repeats_stepping_continue_and_frame_motion()
    {
        for line in REPEATED {
            let mut repeat = Repeat::default();
            assert_eq!(repeat.resolve((*line).to_owned()), *line);
            assert_eq!(repeat.resolve(String::new()), *line, "after {line}");
            assert_eq!(repeat.resolve("   ".to_owned()), *line, "after {line}");
        }
    }

    #[test]
    fn blank_enter_never_repeats_other_commands()
    {
        for line in NOT_REPEATED {
            let mut repeat = Repeat::default();
            repeat.resolve("next".to_owned());
            assert_eq!(repeat.resolve((*line).to_owned()), *line);
            assert_eq!(repeat.resolve(String::new()), "", "after {line}");
        }
        assert_eq!(Repeat::default().resolve(String::new()), "");
    }

    #[test]
    fn a_comment_keeps_the_last_repeatable_command()
    {
        let mut repeat = Repeat::default();
        repeat.resolve("step".to_owned());
        assert_eq!(repeat.resolve("# note".to_owned()), "# note");
        assert_eq!(repeat.resolve(String::new()), "step");
    }
}
