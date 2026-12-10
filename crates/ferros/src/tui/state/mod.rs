//! The TUI's state: a pure `update(msg) -> Vec<Cmd>` model every pane plugs into.
//!
//! Design: `docs/design/tui.md`, sections 3 and 4. The UI thread owns one [`AppState`]. Each
//! [`Msg`] goes through [`AppState::update`], which changes display state and the engine
//! [`Model`] and returns the [`Cmd`]s for the driver thread. It never blocks and never calls
//! the controller, so it is tested without a terminal or a process (T1 tests below). The
//! event loop then asks [`AppState::take_flow`] whether to redraw, clear or quit.
//!
//! Focus and selection rules:
//!
//! - A **stop** selects the stopped thread and the frame the engine selected, and refreshes
//!   every pane. It never moves focus.
//! - A read stamped with an earlier `stop_generation` is dropped.
//! - Keys go to the focused pane unless they are global ([`super::keymap`]).
//!
//! Map: `mod.rs` (`AppState`, `update`), `model.rs` (`Model`, engine data), `render.rs` (the
//! status bar, body, message and hints lines).

mod model;
mod render;

use crossterm::event::{Event, KeyEvent};

pub use self::model::{Model, RunState};
use super::glyphs::Glyphs;
use super::keymap::{self, Action, Route};
use super::msg::{Cmd, Msg, Update};
use super::pane::{KeyOutcome, PaneId, Panes};
use super::theme::{Role, Theme};

/// The hint `Ctrl-C` shows while the program is stopped: it never ends ferros.
pub const QUIT_HINT: &str = "press q to quit";

/// A line for the message line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message
{
    /// The text, with its `error:` or `warning:` word when it has one.
    pub text: String,
    /// How it is styled.
    pub role: Role,
}

impl Message
{
    /// A plain message.
    #[must_use]
    pub fn info(text: impl Into<String>) -> Self
    {
        Self {
            text: text.into(),
            role: Role::Normal,
        }
    }

    /// An error: the word `error:`, then `text`, in the error role.
    #[must_use]
    pub fn error(text: impl std::fmt::Display) -> Self
    {
        Self {
            text: format!("error: {text}"),
            role: Role::Error,
        }
    }
}

/// What the event loop does after a batch of updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Flow
{
    /// Something visible changed: redraw.
    pub redraw: bool,
    /// Clear the terminal and draw everything again (`Ctrl-L`).
    pub clear: bool,
    /// Leave the loop and release the process.
    pub quit: bool,
}

/// Everything the UI thread shows, and the rules for changing it.
#[derive(Debug)]
pub struct AppState
{
    /// Engine data the panes read.
    pub model: Model,
    /// The seven panes.
    pub panes: Panes,
    /// The focused pane.
    pub focus: PaneId,
    /// Role to style.
    pub theme: Theme,
    /// The glyph set.
    pub glyphs: &'static Glyphs,
    /// The message line, when it shows something.
    pub message: Option<Message>,
    /// The start line (`launched process <pid>`), shown until the first stop.
    pub started: String,
    /// A failure that ends the loop with an error (the terminal could not be read).
    pub failed: Option<String>,
    flow: Flow,
}

impl AppState
{
    /// A state with placeholder panes, Source focused, the color theme and Unicode glyphs.
    #[must_use]
    pub fn new(started: impl Into<String>) -> Self
    {
        Self {
            model: Model::default(),
            panes: Panes::placeholders(),
            focus: PaneId::Source,
            theme: Theme::color(),
            glyphs: Glyphs::select(false),
            message: None,
            started: started.into(),
            failed: None,
            flow: Flow::default(),
        }
    }

    /// Use `theme` and `glyphs`.
    #[cfg_attr(not(test), expect(dead_code, reason = "--color, NO_COLOR and --ascii choose them (#834)"))]
    #[must_use]
    pub fn styled(mut self, theme: Theme, glyphs: &'static Glyphs) -> Self
    {
        self.theme = theme;
        self.glyphs = glyphs;
        self
    }

    /// Apply one message; return the commands for the driver thread.
    pub fn update(&mut self, msg: Msg) -> Vec<Cmd>
    {
        match msg {
            Msg::Input(Event::Key(key)) => self.key(key),
            Msg::Input(Event::Resize(..)) => {
                self.flow.redraw = true;
                Vec::new()
            }
            Msg::Input(_) => Vec::new(),
            Msg::InputFailed(error) => {
                self.failed = Some(format!("reading the terminal: {error}"));
                self.flow.quit = true;
                Vec::new()
            }
            Msg::Engine(update) => {
                self.engine(update);
                Vec::new()
            }
        }
    }

    /// What the loop does now; resets it.
    pub fn take_flow(&mut self) -> Flow
    {
        std::mem::take(&mut self.flow)
    }

    /// Route a key to a global action or the focused pane.
    fn key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        let captures_text = self.panes.get(self.focus).captures_text();
        match keymap::route(key, captures_text) {
            Route::Global(action) => self.action(action),
            Route::Pane => match self.panes.get_mut(self.focus).handle_key(key, &self.model) {
                KeyOutcome::Ignored => Vec::new(),
                KeyOutcome::Handled(cmds) => {
                    self.flow.redraw = true;
                    cmds
                }
            },
        }
    }

    fn action(&mut self, action: Action) -> Vec<Cmd>
    {
        self.flow.redraw = true;
        match action {
            Action::FocusNext => self.focus = self.focus.next(),
            Action::FocusPrevious => self.focus = self.focus.previous(),
            Action::Focus(id) => self.focus = id,
            Action::Back => self.message = None,
            Action::Redraw => self.flow.clear = true,
            // Interrupting a running program is the run-control task's; at a stop, or
            // until then, Ctrl-C only says how to quit.
            Action::Interrupt => self.message = Some(Message::info(QUIT_HINT)),
            Action::Quit => {
                self.flow.quit = true;
                return vec![Cmd::Quit];
            }
        }
        Vec::new()
    }

    /// Apply a driver report.
    fn engine(&mut self, update: Update)
    {
        let changed = match update {
            Update::Stopped(snapshot) => {
                self.model.stopped(*snapshot);
                true
            }
            Update::Running { .. } => {
                self.model.running();
                true
            }
            Update::Exited(event) => {
                self.model.exited(event);
                true
            }
            Update::Breakpoints(breakpoints) => {
                self.model.breakpoints = breakpoints;
                true
            }
            Update::BreakpointChanged(breakpoint) => {
                self.model.breakpoint_changed(*breakpoint);
                true
            }
            Update::Frame {
                stop_generation,
                index,
                nodes,
            } => self.model.frame_read(stop_generation, index, nodes),
            Update::Message(text) => {
                self.message = Some(Message::info(text));
                true
            }
            Update::Failed(error) => {
                self.message = Some(Message::error(error));
                true
            }
            Update::Released(_) => {
                self.flow.quit = true;
                false
            }
            // Owned by panes not built yet (Output, Console, Variables paging).
            Update::Output(_)
            | Update::OutputDropped { .. }
            | Update::Log(_)
            | Update::Children { .. }
            | Update::Console(_) => false,
        };
        self.flow.redraw |= changed;
    }
}

#[cfg(test)]
mod tests;
