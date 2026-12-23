//! Marks that tell a real-process test when the screen has settled.
//!
//! A key can cause several frames: its own, then one per engine answer it asked for, then one
//! for the reads a pane that learned its size asks for. So neither the end of a frame nor a
//! pause in the output says that a key's work is done. The UI loop knows: every message is
//! handled, nothing is left to draw, and the driver has nothing queued. With
//! `FERROS_TUI_TEST_MARKS=1` it writes that to the terminal each time it goes to sleep, as an
//! OSC sequence that terminals ignore:
//!
//! ```text
//! ESC ] 7770 ; ferros ; <keys handled> ; <idle|busy> ESC \
//! ```
//!
//! `busy` means the screen is up to date but the driver still works on a request (a startup
//! `continue`, a launch). The count is of key, mouse and paste events since ferros started,
//! so a test knows whether the keys it typed are among them. The reader is
//! `ferros_tests::tui_screen`. Only a debug build honors the variable
//! ([`debug_switch`](super::signals::debug_switch)).

use std::io::{self, Write};
use std::time::Duration;

use crossterm::event::Event;

/// The environment variable that turns the marks on in a debug build.
pub const TEST_MARKS_ENV: &str = "FERROS_TUI_TEST_MARKS";

/// How long the UI loop sleeps at most while marks are on and work is pending: the driver
/// finishes a request after sending its answers, which wakes nobody.
pub const RECHECK: Duration = Duration::from_millis(2);

/// The marks' state: what was handled and what the last mark said.
#[derive(Debug, Default)]
pub struct Marks
{
    on: bool,
    /// Key, mouse and paste events handled.
    handled: u64,
    /// The last mark written, unless something else was written after it.
    last: Option<(u64, bool)>,
}

impl Marks
{
    /// Marks, written only when `on`.
    pub const fn new(on: bool) -> Self
    {
        Self {
            on,
            handled: 0,
            last: None,
        }
    }

    /// Whether marks are written.
    pub const fn on(&self) -> bool
    {
        self.on
    }

    /// `event` was applied to the state.
    pub const fn handled(&mut self, event: &Event)
    {
        if matches!(event, Event::Key(_) | Event::Mouse(_) | Event::Paste(_)) {
            self.handled += 1;
        }
    }

    /// Something else was, or is about to be, written to the terminal.
    pub const fn written(&mut self)
    {
        self.last = None;
    }

    /// The loop is about to sleep with the screen up to date; `idle` when no work is pending.
    /// Writes a mark to `out` unless the last thing written says the same.
    ///
    /// # Errors
    ///
    /// The mark could not be written.
    pub fn sleeping(&mut self, out: &mut impl Write, idle: bool) -> io::Result<()>
    {
        let now = (self.handled, idle);
        if !self.on || self.last == Some(now) {
            return Ok(());
        }
        let state = if idle { "idle" } else { "busy" };
        write!(out, "\x1b]7770;ferros;{};{state}\x1b\\", self.handled)?;
        out.flush()?;
        self.last = Some(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests
{
    use crossterm::event::KeyCode;

    use super::*;

    #[test]
    fn a_mark_is_written_once_per_change_and_again_after_other_output()
    {
        let mut marks = Marks::new(true);
        let mut out = Vec::new();
        marks.sleeping(&mut out, false).expect("write");
        marks.sleeping(&mut out, false).expect("write");
        marks.handled(&Event::Key(KeyCode::Char('j').into()));
        marks.handled(&Event::Resize(80, 24));
        marks.sleeping(&mut out, true).expect("write");
        marks.written();
        marks.sleeping(&mut out, true).expect("write");
        assert_eq!(
            String::from_utf8(out).expect("ASCII"),
            "\x1b]7770;ferros;0;busy\x1b\\\x1b]7770;ferros;1;idle\x1b\\\x1b]7770;ferros;1;idle\x1b\\"
        );
    }

    #[test]
    fn nothing_is_written_when_off()
    {
        let mut marks = Marks::new(false);
        let mut out = Vec::new();
        marks.sleeping(&mut out, true).expect("write");
        assert_eq!(out, b"");
    }
}
