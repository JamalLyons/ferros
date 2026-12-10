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
//! - Keys go to the focused pane unless they are global ([`super::keymap`]). `u` and `d`
//!   select the caller and callee frame from any pane.
//! - A resize, zoom or `:layout` changes only where panes are drawn ([`LayoutState`]): focus,
//!   selection and every pane's own state stay. Below the minimum size only `q`, `Ctrl-C` and
//!   `Ctrl-L` act.
//!
//! Map: `mod.rs` (`AppState`, `update`), `model.rs` (`Model`, engine data), `render.rs` (the
//! status bar, body, message and hints lines).

mod model;
mod render;

use crossterm::event::{Event, KeyEvent};
use ratatui::layout::Size;

pub use self::model::{Model, RunState};
use super::glyphs::Glyphs;
use super::keymap::{self, Action, Route};
use super::layout::{LayoutChoice, LayoutState, SizeClass};
use super::msg::{Cmd, Msg, Update};
use super::pane::{KeyOutcome, PaneId, Panes};
use super::panes::breakpoints::BreakpointsPane;
use super::panes::output::OutputPane;
use super::panes::source::SourcePane;
use super::panes::stack::StackPane;
use super::panes::variables::Variables;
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
    /// Where the panes go: size class, tab groups, zoom, changed-while-hidden marks.
    pub layout: LayoutState,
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
            panes: Panes::placeholders()
                .with(Box::new(BreakpointsPane::new()))
                .with(Box::new(OutputPane::new()))
                .with(Box::new(SourcePane::new()))
                .with(Box::new(StackPane::new()))
                .with(Box::new(Variables::default())),
            focus: PaneId::Source,
            layout: LayoutState::new(),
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
        let mut cmds = self.apply(msg);
        // A pane on screen now is seen: its tab loses the changed mark.
        self.layout.focused(self.focus);
        self.layout.settle(self.focus);
        if !self.flow.quit {
            cmds.extend(self.wants());
        }
        cmds
    }

    /// The reads the panes need for what they show now; the event loop also asks after
    /// each draw, when a pane knows its size.
    pub fn wants(&mut self) -> Vec<Cmd>
    {
        let model = &self.model;
        self.panes.iter_mut().flat_map(|pane| pane.wants(model)).collect()
    }

    /// The terminal is `size`: lay the panes out again. Focus and selection stay.
    pub fn resized(&mut self, size: Size)
    {
        self.layout.size = size;
        self.flow.redraw = true;
    }

    /// `:layout`: fix the size class, or follow the terminal size again (`auto`).
    #[cfg_attr(not(test), expect(dead_code, reason = "`:layout` is wired by the TUI-commands task (#826)"))]
    pub fn set_layout(&mut self, choice: LayoutChoice)
    {
        self.layout.choice = choice;
        self.layout.settle(self.focus);
        self.flow.redraw = true;
    }

    fn apply(&mut self, msg: Msg) -> Vec<Cmd>
    {
        match msg {
            Msg::Input(Event::Key(key)) => self.key(key),
            Msg::Input(Event::Resize(width, height)) => {
                self.resized(Size::new(width, height));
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
        if self.layout.class() == SizeClass::TooSmall {
            // Nothing is drawn but the too-small screen: only quitting and redrawing act.
            return match keymap::global(key) {
                Some(action @ (Action::Quit | Action::Interrupt | Action::Redraw)) => self.action(action),
                _ => Vec::new(),
            };
        }
        let captures_text = self.panes.get(self.focus).captures_text();
        match keymap::route(key, captures_text) {
            Route::Global(action) => self.action(action),
            Route::Pane => match self.panes.get_mut(self.focus).handle_key(key, &self.model) {
                KeyOutcome::Ignored => Vec::new(),
                KeyOutcome::Handled(cmds) => {
                    self.flow.redraw = true;
                    cmds
                }
                KeyOutcome::Show { file, line } => {
                    self.flow.redraw = true;
                    if self.panes.get_mut(PaneId::Source).show(&file, line, &self.model) {
                        self.focus = PaneId::Source;
                    }
                    Vec::new()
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
            Action::Zoom => self.layout.zoomed = !self.layout.zoomed,
            // Leave zoom first, then clear the message.
            Action::Back if self.layout.zoomed => self.layout.zoomed = false,
            Action::Back => self.message = None,
            Action::Redraw => self.flow.clear = true,
            // Interrupting a running program is the run-control task's; at a stop, or
            // until then, Ctrl-C only says how to quit.
            Action::Interrupt => self.message = Some(Message::info(QUIT_HINT)),
            Action::Quit => {
                self.flow.quit = true;
                return vec![Cmd::Quit];
            }
            Action::CatchPanic => return self.catch_panic(),
            Action::Caller => return self.shift_frame(1),
            Action::Callee => return self.shift_frame(-1),
        }
        Vec::new()
    }

    /// `P`: turn catch panic the other way. Before the first stop and after the program
    /// ended there is nothing to change.
    fn catch_panic(&self) -> Vec<Cmd>
    {
        if matches!(self.model.run, RunState::Starting | RunState::Exited) {
            return Vec::new();
        }
        vec![Cmd::SetBreakOnPanic(!self.model.break_on_panic)]
    }

    /// `u` (caller, `+1`) or `d` (callee, `-1`): select that frame of the stopped thread.
    ///
    /// The index changes when the driver's [`Update::Frame`]
    /// arrives, so Source and Variables move with the stack. A step's stop selects the
    /// engine's frame again ([`Model::stopped`]).
    fn shift_frame(&self, delta: isize) -> Vec<Cmd>
    {
        if self.model.run != RunState::Stopped {
            return Vec::new();
        }
        let Some(next) = self.model.selected_frame.checked_add_signed(delta) else {
            return Vec::new();
        };
        if next >= self.model.frames.len() {
            return Vec::new();
        }
        vec![Cmd::SelectFrame(next)]
    }

    /// Apply a driver report.
    fn engine(&mut self, update: Update)
    {
        use PaneId::{Breakpoints, Console, Output, Source, Stack, Threads, Variables};
        let panes: &[PaneId] = match &update {
            Update::Stopped(_) => &[Source, Variables, Stack, Threads, Breakpoints],
            // A read of another frame also moves the Source and Stack selection.
            Update::Frame { index, .. } if *index != self.model.selected_frame => &[Source, Variables, Stack],
            Update::Frame { .. } | Update::Children { .. } => &[Variables],
            Update::Stack { .. } => &[Stack],
            Update::Breakpoints(_) | Update::BreakpointChanged(_) | Update::BreakOnPanic(_) => &[Breakpoints],
            Update::Output(_) | Update::OutputDropped { .. } | Update::Log(_) => &[Output],
            Update::Console(_) => &[Console],
            _ => &[],
        };
        let mut changed = false;
        for pane in self.panes.iter_mut() {
            changed |= pane.engine(&update);
        }
        let changed = self.engine_model(update) || changed;
        if changed {
            self.layout.changed(panes, self.focus);
        }
        self.flow.redraw |= changed;
    }

    /// Apply a driver report to the model; returns whether anything visible changed.
    fn engine_model(&mut self, update: Update) -> bool
    {
        match update {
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
                if let Some(text) = self.model.breakpoint_changed(*breakpoint) {
                    self.message = Some(Message::info(text));
                }
                true
            }
            Update::BreakOnPanic(enabled) => {
                self.model.break_on_panic = enabled;
                self.message = Some(Message::info(format!("catch panic: {}", if enabled { "on" } else { "off" })));
                true
            }
            Update::Frame {
                stop_generation,
                index,
                nodes,
            } => self.model.frame_read(stop_generation, index, nodes),
            Update::Stack {
                stop_generation, frames, ..
            } => self.model.frames_read(stop_generation, frames),
            Update::Message(text) | Update::ChildrenFailed { message: text, .. } => {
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
            Update::Output(chunks) => {
                self.model.output.push_output(&chunks);
                true
            }
            Update::OutputDropped { bytes } => {
                self.model.output.push_dropped(bytes);
                true
            }
            Update::Log(message) => {
                self.model.output.push_log(&message);
                true
            }
            // The Variables pane keeps its pages itself (`Pane::engine`); the Console pane is
            // not built yet.
            Update::Children { .. } | Update::Console(_) => false,
        }
    }
}

#[cfg(test)]
mod tests;
