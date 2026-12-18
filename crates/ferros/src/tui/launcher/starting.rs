//! The launcher while a chosen target starts on the event loop's worker: a spinner and
//! label on the message line, and only redraws, suspending and quitting act.

use crossterm::event::{Event, KeyCode, KeyModifiers};

use super::{LauncherAction, LauncherState};

/// A target being started by the event loop's worker, shown as a spinner and its label on
/// the message line while input other than quitting waits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Starting
{
    pub(super) label: String,
    /// The spinner frame, advanced by [`LauncherState::tick_starting`].
    pub(super) frame: usize,
    /// Quitting was asked for while starting: the loop quits once the start returns.
    pub(super) quit_pending: bool,
}

impl LauncherState
{
    /// Show `label` with a spinner while a target starts; input other than quitting waits.
    pub fn begin_starting(&mut self, label: String)
    {
        self.banner = None;
        self.completions.clear();
        self.starting = Some(Starting {
            label,
            frame: 0,
            quit_pending: false,
        });
    }

    /// Advance the starting spinner one frame.
    pub fn tick_starting(&mut self)
    {
        if let Some(starting) = &mut self.starting {
            starting.frame = starting.frame.wrapping_add(1);
        }
    }

    /// The start returned: stop the spinner. `true` when quitting was asked for meanwhile.
    pub fn finish_starting(&mut self) -> bool
    {
        self.starting.take().is_some_and(|starting| starting.quit_pending)
    }

    /// Whether a target is being started.
    #[must_use]
    pub fn is_starting(&self) -> bool
    {
        self.starting.is_some()
    }

    /// While a target starts only redraws, suspending and quitting act; a quit waits for
    /// the start to return, which cannot be cut short.
    pub(super) fn starting_action(event: &Event) -> LauncherAction
    {
        let Event::Key(key) = event else {
            return match event {
                Event::Resize(..) => LauncherAction::Redraw,
                _ => LauncherAction::None,
            };
        };
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        match key.code {
            KeyCode::Char('c') if ctrl => LauncherAction::Quit,
            KeyCode::Esc => LauncherAction::Quit,
            KeyCode::Char('l') if ctrl => LauncherAction::Clear,
            KeyCode::Char('z') if ctrl => LauncherAction::Suspend,
            _ => LauncherAction::None,
        }
    }

    /// Quitting was asked for while a target starts: say so and quit once it returns.
    pub fn defer_quit(&mut self)
    {
        if let Some(starting) = &mut self.starting {
            starting.quit_pending = true;
        }
    }
}
