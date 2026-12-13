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
//! - `?` opens the help overlay ([`super::help`]) with the focused pane's keys first. While
//!   it is open, `Esc`, `?` and `q` close it, the scroll keys and the wheel scroll it,
//!   `Ctrl-C`, `Ctrl-L` and `Ctrl-Z` act as always, and every other key and click is dropped.
//! - `H` opens the stop history ([`super::history`]) the same way; `Enter` there shows the
//!   selected stop's line in Source (`overlays.rs`).
//! - A left click focuses the pane under the pointer (on its tab, frame or content) and
//!   hands a content click to the pane ([`super::mouse`]); the wheel scrolls the pane under
//!   the pointer without moving focus. With the mouse off no mouse event acts.
//! - A resize, zoom or `:layout` changes only where panes are drawn ([`LayoutState`]): focus,
//!   selection and every pane's own state stay. Below the minimum size only `q`, `Ctrl-C`,
//!   `Ctrl-L` and `Ctrl-Z` act.
//!
//! `:` opens the command line on the message line ([`AppState::command_line`], an editor with
//! history and completion: [`super::cmdline`]): it takes every key but `Ctrl-C`, `Ctrl-L` and
//! `Ctrl-Z`; `Enter` sends the line to the driver as [`Cmd::RunCommand`], whose text the
//! Console pane shows, and `Esc` cancels it. `:quit` quits at once, without `q`'s question. The commands the TUI
//! adds (`:mouse`, `:layout`, `:expand`, `:watch`, `:unwatch`, and `:help` with no argument or of one of those) run
//! here instead ([`super::commands`]); their text and errors go to the Console as a driver's
//! would. A failed command's
//! error is also shown on the message line, for [`ERROR_SHOWN`] or until the next key
//! ([`AppState::tick`]).
//!
//! `/` opens the search line the same way ([`AppState::search_line`]); `Enter` searches the
//! focused pane ([`super::search`]) and moves to the first match after its cursor, `]` and `[`
//! move to the next and previous match, and `Esc` clears the search. Moving in the searched
//! pane makes the next `]` or `[` start from where it now is.
//!
//! Exit paths (`docs/design/tui.md`, "Terminal restore"): `Ctrl-C` never ends ferros. It
//! interrupts a program that may be running; at a stop it shows [`QUIT_HINT`], and a second
//! one within [`DOUBLE_CTRL_C`] asks [`QUIT_PROMPT`]. `SIGTERM` and `SIGHUP` quit at once.
//! `Ctrl-Z` (or `SIGTSTP`) interrupts a program that may be running, waits for its stop, and
//! then asks the loop to suspend ([`Flow::suspend`]). `q` asks
//! [`KILL_PROMPT`](super::actions::run::KILL_PROMPT) first when quitting would kill a
//! launched program that is alive, and [`DETACH_PROMPT`](super::actions::attach::DETACH_PROMPT)
//! for an attached process.
//!
//! Run control (`c`, `n`, `s`, `f`, `i`, `r`) is decided in [`super::actions::run`]: a resume
//! or relaunch sent and not yet answered is [`AppState::pending`], and while it is a run key
//! only says so. `r` while the program lives asks
//! [`RELAUNCH_PROMPT`](super::actions::run::RELAUNCH_PROMPT). A question on the
//! message line ([`AppState::confirm`]) takes the next key: `y` does it, any other key closes
//! it.
//!
//! A lost program ([`Update::Lost`]) opens a modal that takes every key (`lost.rs`).
//!
//! Map: `mod.rs` (`AppState`, `update`), `model.rs` (`Model`, engine data), `render.rs` (the
//! status bar, body, message and hints lines), `run_keys.rs` (applying run-key outcomes, `may_run`), `values.rs` (`:expand`, `:watch`, `:unwatch`, `w`), `lost.rs` (the exited and lost-program states), `overlays.rs` (the help and stop history overlays' keys and wheel), `config.rs` (reading and applying `tui.toml`).

mod config;
pub use self::config::ConfigSource;
mod lost;
mod model;
mod overlays;
mod render;
mod run_keys;
mod values;

use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::layout::{Rect, Size};

pub use self::model::{Model, RunState};
use super::actions::run::{self, Confirm, Pending};
use super::cmdline::{CommandLine, Edit, History};
use super::commands::{self as tui_commands, TuiLine};
use super::glyphs::Glyphs;
use super::help::HelpOverlay;
use super::history::StopHistory;
use super::keymap::{Action, Keymap, Route};
use super::layout::{LayoutChoice, LayoutState, SizeClass};
use super::modal::LostModal;
use super::mouse::{self, Mouse};
use super::msg::{Cmd, ConsoleText, Msg, Update};
use super::pane::{KeyOutcome, PaneId, Panes};
use super::panes::breakpoints::BreakpointsPane;
use super::panes::console::ConsolePane;
use super::panes::output::OutputPane;
use super::panes::registers::RegistersPane;
use super::panes::source::SourcePane;
use super::panes::stack::StackPane;
use super::panes::threads::ThreadsPane;
use super::panes::variables::Variables;
use super::panic_strip;
use super::search::{self, Direction, Query};
use super::signals::Signal;
use super::statusbar::{Activity, SignalNames, no_signal_names};
use super::theme::{Role, Theme};

/// The hint `Ctrl-C` shows while the program is stopped: it never ends ferros.
pub const QUIT_HINT: &str = "press q to quit";

/// What a second `Ctrl-C` within [`DOUBLE_CTRL_C`] at a stop asks.
pub const QUIT_PROMPT: &str = "quit ferros? y quits, any other key stays";

/// How close two `Ctrl-C` presses at a stop must be to ask [`QUIT_PROMPT`].
pub const DOUBLE_CTRL_C: Duration = Duration::from_secs(1);

/// What `b` says when Source shows no line to put a breakpoint on.
pub const NO_LINE_TO_TOGGLE: &str = "no source line to put a breakpoint on: select a frame with source";

/// What the message line says while a `Ctrl-Z` waits for the running program to stop.
pub const SUSPEND_WAIT: &str = "interrupting the program before suspending";

/// What `]` and `[` say when there is no search.
pub const NO_SEARCH: &str = "no search: press / to search the focused pane";

/// What the message line says when a search went past the last (or first) match.
pub const SEARCH_WRAPPED: &str = "search wrapped";

/// A search made with `/`: what it looks for, in which pane, and the row it last moved to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Search
{
    /// The pane searched; its matches on screen are highlighted.
    pub pane: PaneId,
    /// What it looks for.
    pub query: Query,
    /// The row the last `Enter`, `]` or `[` moved to; `None` once the pane moved, so the next
    /// one starts from the pane's cursor.
    pub last: Option<usize>,
}

/// How long a command's error stays on the message line when no key is pressed.
pub const ERROR_SHOWN: Duration = Duration::from_secs(5);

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
#[expect(
    clippy::struct_excessive_bools,
    reason = "independent requests of one batch; the loop acts on each that is set"
)]
pub struct Flow
{
    /// Something visible changed: redraw.
    pub redraw: bool,
    /// Clear the terminal and draw everything again (`Ctrl-L`).
    pub clear: bool,
    /// Leave the loop and release the process.
    pub quit: bool,
    /// Interrupt the program through the driver's interrupter (it may be running).
    pub interrupt: bool,
    /// Give the terminal back and stop ferros until `fg` (`Ctrl-Z`, `SIGTSTP`).
    pub suspend: bool,
}

/// Everything the UI thread shows, and the rules for changing it.
#[derive(Debug)]
pub struct AppState
{
    /// Engine data the panes read.
    pub model: Model,
    /// The ten panes.
    pub panes: Panes,
    /// The focused pane.
    pub focus: PaneId,
    /// Where the panes go: size class, tab groups, zoom, changed-while-hidden marks.
    pub layout: LayoutState,
    /// Role to style.
    pub theme: Theme,
    /// The global keys: the defaults with the config file's `[keys]`.
    pub keymap: Keymap,
    /// The config file `:config reload` reads, and `--no-mouse`.
    pub config: ConfigSource,
    /// The glyph set.
    pub glyphs: &'static Glyphs,
    /// The message line, when it shows something.
    pub message: Option<Message>,
    /// The start line (`launched process <pid>`), shown until the first stop.
    pub started: String,
    /// A failure that ends the loop with an error (the terminal could not be read).
    pub failed: Option<String>,
    /// When `Ctrl-C` last showed [`QUIT_HINT`] at a stop.
    pub last_ctrl_c: Option<Instant>,
    /// A question on the message line ([`QUIT_PROMPT`], [`run::KILL_PROMPT`],
    /// [`run::RELAUNCH_PROMPT`], [`DETACH_PROMPT`](super::actions::attach::DETACH_PROMPT)):
    /// `y` does it, any other key closes it.
    pub confirm: Option<Confirm>,
    /// A resume or relaunch sent to the driver and not answered yet.
    pub pending: Option<Pending>,
    /// A `Ctrl-Z` waits for the program's stop before suspending.
    pub suspend_pending: bool,
    /// The `:` line being typed, when it is open.
    pub command_line: Option<CommandLine>,
    /// The `/` line being typed, when it is open.
    pub search_line: Option<String>,
    /// The search `]` and `[` move through, until `Esc` clears it.
    pub search: Option<Search>,
    /// The `:` lines run before, shared with the REPL's history file.
    pub history: History,
    /// A command error on the message line that goes away after [`ERROR_SHOWN`] or at the
    /// next key: the message, and when it was first seen by [`tick`](Self::tick).
    transient: Option<(Message, Option<Instant>)>,
    /// Mouse capture is wanted: on by default, off with `--no-mouse` or `:mouse off`. The
    /// event loop turns the terminal's capture on or off to match.
    pub mouse: bool,
    /// The help overlay, when `?` opened it.
    pub help: Option<HelpOverlay>,
    /// The past stops, and the overlay `H` opens on them.
    pub stops: StopHistory,
    /// The lost-program modal, when the debugger lost the program.
    pub lost: Option<LostModal>,
    /// The status bar's clock: time running and how long the driver has been busy.
    pub activity: Activity,
    /// Signal numbers to names for the status bar (the host's table in a real session).
    pub signals: SignalNames,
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
                .with(Box::new(ConsolePane::new()))
                .with(Box::new(OutputPane::new()))
                .with(Box::new(RegistersPane::new()))
                .with(Box::new(SourcePane::new()))
                .with(Box::new(StackPane::new()))
                .with(Box::new(ThreadsPane::new()))
                .with(Box::new(Variables::default())),
            focus: PaneId::Source,
            layout: LayoutState::new(),
            theme: Theme::color(),
            keymap: Keymap::default(),
            config: ConfigSource::default(),
            glyphs: Glyphs::select(false),
            message: None,
            started: started.into(),
            failed: None,
            last_ctrl_c: None,
            confirm: None,
            pending: None,
            suspend_pending: false,
            command_line: None,
            search_line: None,
            search: None,
            history: History::in_memory(),
            transient: None,
            mouse: true,
            help: None,
            stops: StopHistory::default(),
            lost: None,
            activity: Activity::default(),
            signals: no_signal_names,
            flow: Flow::default(),
        }
    }

    /// Use `theme` and `glyphs`.
    #[must_use]
    pub fn styled(mut self, theme: Theme, glyphs: &'static Glyphs) -> Self
    {
        self.theme = theme;
        self.glyphs = glyphs;
        self
    }

    /// Name signals with `signals` in the status bar (`SIGSEGV` rather than `11`).
    #[must_use]
    pub fn with_signal_names(mut self, signals: SignalNames) -> Self
    {
        self.signals = signals;
        self
    }

    /// The status bar's clock reads `now` while the driver is `busy` (or not): the running
    /// time and the spinner move on. Returns when to call again, if either will change.
    pub fn tick_activity(&mut self, now: Instant, busy: bool) -> Option<Instant>
    {
        let (changed, due) = self.activity.tick(now, self.model.run, busy);
        self.flow.redraw |= changed;
        due
    }

    /// Keep `:` lines in `history` (the REPL's file in a real session).
    #[must_use]
    pub fn with_history(mut self, history: History) -> Self
    {
        self.history = history;
        self
    }

    /// The clock reads `now`: a command error shown for [`ERROR_SHOWN`] goes away. Returns
    /// when to call again, if a message is waiting to go.
    pub fn tick(&mut self, now: Instant) -> Option<Instant>
    {
        let (message, since) = self.transient.as_mut()?;
        if self.message.as_ref() != Some(message) {
            // Something else replaced it.
            self.transient = None;
            return None;
        }
        let since = *since.get_or_insert(now);
        let until = since + ERROR_SHOWN;
        if now < until {
            return Some(until);
        }
        self.message = None;
        self.transient = None;
        self.flow.redraw = true;
        None
    }

    /// Show a command's error until [`ERROR_SHOWN`] has passed or a key is pressed.
    fn show_transient(&mut self, message: Message)
    {
        self.transient = Some((message.clone(), None));
        self.message = Some(message);
    }

    /// Start with the mouse on or off (`--no-mouse`).
    #[cfg(test)]
    #[must_use]
    pub const fn with_mouse(mut self, on: bool) -> Self
    {
        self.mouse = on;
        self
    }

    /// `:mouse on|off`: turn mouse capture on or off at runtime.
    pub fn set_mouse(&mut self, on: bool)
    {
        self.mouse = on;
        self.message = Some(Message::info(format!("mouse: {}", if on { "on" } else { "off" })));
        self.flow.redraw = true;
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
        if let Some(error) = self.panes.get_mut(PaneId::Variables).take_error() {
            // An `:expand` that found nothing.
            self.show_transient(Message::error(error));
            self.flow.redraw = true;
        }
        cmds
    }

    /// The reads the panes need for what they show now; the event loop also asks after
    /// each draw, when a pane knows its size.
    pub fn wants(&mut self) -> Vec<Cmd>
    {
        let model = &self.model;
        let layout = &self.layout;
        // An extra pane not opened yet is not shown, so it reads nothing.
        self.panes
            .iter_mut()
            .filter(|pane| !pane.id().is_extra() || layout.is_open(pane.id()))
            .flat_map(|pane| pane.wants(model))
            .collect()
    }

    /// The terminal is `size`: lay the panes out again. Focus and selection stay.
    pub fn resized(&mut self, size: Size)
    {
        self.layout.size = size;
        self.flow.redraw = true;
    }

    /// `:layout`: fix the size class, or follow the terminal size again (`auto`).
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
            Msg::Input(Event::Mouse(event)) => self.mouse_event(event),
            Msg::Input(_) => Vec::new(),
            Msg::InputFailed(error) => {
                self.failed = Some(format!("reading the terminal: {error}"));
                self.flow.quit = true;
                Vec::new()
            }
            Msg::Signal(signal) => self.signal(signal),
            Msg::Engine(update) => {
                let stop = matches!(
                    update,
                    Update::Stopped(_) | Update::Exited(_) | Update::Failed(_) | Update::Lost(_)
                );
                self.engine(update);
                if stop && std::mem::take(&mut self.suspend_pending) {
                    // The interrupt a `Ctrl-Z` sent has stopped the program: suspend now.
                    self.message = None;
                    self.flow.suspend = true;
                }
                Vec::new()
            }
        }
    }

    /// Act on a process signal.
    fn signal(&mut self, signal: Signal) -> Vec<Cmd>
    {
        match signal {
            // A normal quit, so the terminal is restored before the process is released.
            Signal::Terminate | Signal::Hangup => self.quit_now(),
            Signal::Suspend => self.action(Action::Suspend),
            // Continued after a stop ferros did not ask for: the screen may be stale.
            Signal::Continue => {
                self.flow.clear = true;
                self.flow.redraw = true;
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
        // A key ends a command error's display; the key still acts.
        if let Some((message, _)) = self.transient.take()
            && self.message.as_ref() == Some(&message)
        {
            self.message = None;
            self.flow.redraw = true;
        }
        if let Some(confirm) = self.confirm.take() {
            self.flow.redraw = true;
            self.message = None;
            let yes = matches!(key.code, KeyCode::Char('y' | 'Y')) && !key.modifiers.contains(KeyModifiers::CONTROL);
            if !yes {
                return Vec::new();
            }
            return match confirm {
                Confirm::Quit | Confirm::Detach => self.quit_now(),
                Confirm::Relaunch => self.send_run(Cmd::Relaunch, Pending::Relaunch),
            };
        }
        if self.lost.is_some() {
            return self.lost_key(key);
        }
        if self.layout.class() == SizeClass::TooSmall {
            // Nothing is drawn but the too-small screen: only quitting, redrawing and
            // suspending act.
            return match self.keymap.global(key) {
                Some(action @ (Action::Quit | Action::Interrupt | Action::Redraw | Action::Suspend)) => self.action(action),
                _ => Vec::new(),
            };
        }
        if self.command_line.is_some() {
            return match self.keymap.route(key, true) {
                Route::Global(action) => self.action(action),
                Route::Pane => self.command_key(key),
            };
        }
        if self.help.is_some() {
            return self.help_key(key);
        }
        if self.stops.is_open() {
            return self.history_key(key);
        }
        if self.search_line.is_some() {
            return match self.keymap.route(key, true) {
                Route::Global(action) => self.action(action),
                Route::Pane => self.search_key(key),
            };
        }
        let captures_text = self.panes.get(self.focus).captures_text();
        match self.keymap.route(key, captures_text) {
            Route::Global(action) => self.action(action),
            Route::Pane => {
                let outcome = self.panes.get_mut(self.focus).handle_key(key, &self.model);
                if outcome != KeyOutcome::Ignored {
                    self.moved(self.focus);
                }
                self.outcome(outcome)
            }
        }
    }

    /// Act on a mouse event, hit-tested against the layout the last draw used.
    fn mouse_event(&mut self, event: MouseEvent) -> Vec<Cmd>
    {
        // A quit prompt, the lost-program modal or a too-small screen takes keys only.
        if !self.mouse || self.confirm.is_some() || self.lost.is_some() {
            return Vec::new();
        }
        if let Some(help) = &mut self.help {
            // The overlay covers the panes: the wheel scrolls it, a click does nothing.
            let lines = match event.kind {
                MouseEventKind::ScrollUp => -mouse::SCROLL_LINES,
                MouseEventKind::ScrollDown => mouse::SCROLL_LINES,
                _ => return Vec::new(),
            };
            help.scroll_by(isize::from(lines));
            self.flow.redraw = true;
            return Vec::new();
        }
        if self.stops.is_open() {
            return self.history_mouse(event);
        }
        let screen = Rect::from((ratatui::layout::Position::ORIGIN, self.layout.size));
        let Some(action) = mouse::event(&self.layout, screen, self.focus, self.glyphs, event) else {
            return Vec::new();
        };
        self.flow.redraw = true;
        match action {
            Mouse::Focus(id) => {
                self.focus = id;
                Vec::new()
            }
            Mouse::Click(id, at) => {
                self.focus = id;
                self.moved(id);
                let outcome = self.panes.get_mut(id).click(at, &self.model);
                self.outcome(outcome)
            }
            Mouse::Scroll(id, lines) => {
                self.moved(id);
                self.panes.get_mut(id).scroll(lines, &self.model)
            }
        }
    }

    /// Act on what a pane did with a key or a click.
    fn outcome(&mut self, outcome: KeyOutcome) -> Vec<Cmd>
    {
        match outcome {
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
            KeyOutcome::Watch(path) => self.watch(&path),
        }
    }

    pub(super) fn action(&mut self, action: Action) -> Vec<Cmd>
    {
        self.flow.redraw = true;
        match action {
            Action::FocusNext => self.focus = self.layout.next(self.focus),
            Action::FocusPrevious => self.focus = self.layout.previous(self.focus),
            Action::Focus(id) => self.focus = id,
            Action::Zoom => self.layout.zoomed = !self.layout.zoomed,
            // Clear the search first, then leave zoom, then clear the message.
            Action::Back if self.search.is_some() => {
                self.search = None;
                self.message = None;
            }
            Action::Back if self.layout.zoomed => self.layout.zoomed = false,
            Action::Back => self.message = None,
            Action::Redraw => self.flow.clear = true,
            Action::Interrupt => self.ctrl_c(Instant::now()),
            Action::Suspend if self.may_run() => {
                // Stop the program first, so it does not run on while ferros is suspended.
                self.flow.interrupt = true;
                self.suspend_pending = true;
                self.message = Some(Message::info(SUSPEND_WAIT));
            }
            Action::Suspend => self.flow.suspend = true,
            Action::Quit => return self.run_outcome(run::quit(&self.model)),
            Action::Relaunch => return self.run_outcome(run::relaunch(&self.model, self.pending)),
            Action::Continue | Action::StepOver | Action::StepInto | Action::StepOut | Action::StepInstruction => {
                if let Some(outcome) = run::resume(action, &self.model, self.pending) {
                    return self.run_outcome(outcome);
                }
            }
            Action::CatchPanic => return self.catch_panic(),
            Action::ToggleBreakpoint => return self.toggle_breakpoint(),
            Action::Help => self.help = Some(HelpOverlay::new(self.focus)),
            Action::History => self.stops.open(),
            Action::CommandLine => self.command_line = Some(CommandLine::new()),
            Action::Search if self.panes.get(self.focus).searchable().is_some() => {
                self.search_line = Some(String::new());
            }
            Action::Search => {
                self.message = Some(Message::info(format!("nothing to search in {}", self.focus.title())));
            }
            Action::NextMatch => return self.next_match(Direction::Forward),
            Action::PreviousMatch => return self.next_match(Direction::Backward),
            Action::Caller => return self.shift_frame(1),
            Action::Callee => return self.shift_frame(-1),
        }
        Vec::new()
    }

    /// A key while the `:` line is open: edit it, run it (`Enter`) or close it (`Esc`).
    fn command_key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        self.flow.redraw = true;
        let Some(line) = self.command_line.as_mut() else {
            return Vec::new();
        };
        match line.key(key, &self.history) {
            Edit::Edited => {}
            Edit::Cancel => self.command_line = None,
            Edit::Run(line) => {
                self.command_line = None;
                self.history.add(&line);
                return self.run_command(&line);
            }
        }
        Vec::new()
    }

    /// A key while the `/` line is open: edit it, search (`Enter`) or close it (`Esc`).
    fn search_key(&mut self, key: KeyEvent) -> Vec<Cmd>
    {
        self.flow.redraw = true;
        let Some(line) = self.search_line.as_mut() else {
            return Vec::new();
        };
        match key.code {
            KeyCode::Esc => self.search_line = None,
            KeyCode::Backspace if line.is_empty() => self.search_line = None,
            KeyCode::Backspace => {
                line.pop();
            }
            KeyCode::Enter => {
                let line = self.search_line.take().unwrap_or_default();
                let query = Query::new(&line);
                if query.is_empty() {
                    return Vec::new();
                }
                self.search = Some(Search {
                    pane: self.focus,
                    query,
                    last: None,
                });
                return self.next_match(Direction::Forward);
            }
            KeyCode::Char(c) if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => line.push(c),
            _ => {}
        }
        Vec::new()
    }

    /// `]` or `[` (and `Enter` on the `/` line): move the focused pane to the next or previous
    /// match of the search, wrapping around its rows, and say where it is.
    fn next_match(&mut self, direction: Direction) -> Vec<Cmd>
    {
        let Some(search) = self.search.as_mut() else {
            self.message = Some(Message::info(NO_SEARCH));
            return Vec::new();
        };
        if search.pane != self.focus {
            // The search follows focus: `]` searches the pane now focused.
            search.pane = self.focus;
            search.last = None;
        }
        let Some(pane) = self.panes.get(self.focus).searchable() else {
            self.message = Some(Message::info(format!("nothing to search in {}", self.focus.title())));
            return Vec::new();
        };
        let rows = pane.search_rows(&self.model);
        let from = search.last.or_else(|| pane.search_origin(&self.model));
        let Some(found) = search::find(&rows, &search.query, from, direction) else {
            self.message = Some(Message::info(format!("no match for /{}", search.query.text())));
            return Vec::new();
        };
        search.last = Some(found.row);
        let position = format!("{}/{}", found.index, found.total);
        self.message = Some(if found.wrapped {
            Message {
                text: format!("{SEARCH_WRAPPED}  {position}"),
                role: Role::Warning,
            }
        } else {
            Message::info(format!("/{}  {position}", search.query.text()))
        });
        if let Some(pane) = self.panes.get_mut(self.focus).searchable_mut() {
            pane.reveal(found.row, &self.model);
        }
        Vec::new()
    }

    /// The user moved pane `id`: the next `]` or `[` there starts from where it now is.
    fn moved(&mut self, id: PaneId)
    {
        if let Some(search) = self.search.as_mut().filter(|search| search.pane == id) {
            search.last = None;
        }
    }

    /// Run a `:` line: `quit` (and its aliases) quits at once, a blank line does
    /// nothing, a command the TUI adds runs here ([`tui_commands::parse`]), and every other
    /// line goes to the driver.
    fn run_command(&mut self, line: &str) -> Vec<Cmd>
    {
        let Some((name, args)) = crate::repl::split_line(line) else {
            return Vec::new();
        };
        if matches!(name, "quit" | "q" | "exit") && args.is_empty() {
            // Typed out: the user meant it, as the REPL's `quit` does.
            return self.quit_now();
        }
        self.message = None;
        let Some(parsed) = tui_commands::parse(name, args) else {
            return vec![Cmd::RunCommand(line.trim().to_owned())];
        };
        let mut console = ConsoleText {
            input: Some(line.trim().to_owned()),
            ..ConsoleText::default()
        };
        let cmds = match parsed {
            Ok(command) => self.tui_command(command, &mut console),
            Err(error) => {
                console.error = Some(error);
                Vec::new()
            }
        };
        self.engine(Update::Console(console));
        self.flow.redraw = true;
        cmds
    }

    /// Run a command the TUI adds; its text goes to `console`.
    fn tui_command(&mut self, command: TuiLine, console: &mut ConsoleText) -> Vec<Cmd>
    {
        match command {
            TuiLine::Mouse(Some(on)) => self.set_mouse(on),
            TuiLine::Mouse(None) => {
                console.output = format!("mouse: {}\n", if self.mouse { "on" } else { "off" });
            }
            TuiLine::Layout(Some(choice)) => {
                self.set_layout(choice);
                console.output = format!("layout: {}\n", self.layout_text());
            }
            TuiLine::Layout(None) => console.output = format!("layout: {}\n", self.layout_text()),
            TuiLine::Expand(path) => return self.expand(&path, console),
            TuiLine::Watch(None) => console.output = self.model.watches.listing(),
            TuiLine::Watch(Some(path)) => return self.watch(&path),
            TuiLine::Unwatch(n) => return self.unwatch(n, console),
            TuiLine::HelpOverlay => {
                self.help = Some(HelpOverlay::with_commands(self.focus));
                console.output = tui_commands::command_list();
            }
            TuiLine::Help(command) => console.output = tui_commands::help_text(command),
            line @ (TuiLine::ConfigPath | TuiLine::ConfigReload) => self.config_command(&line, console),
        }
        Vec::new()
    }

    /// What `:layout` reports: the choice and, for `auto`, the class it picked.
    fn layout_text(&self) -> String
    {
        match self.layout.choice {
            LayoutChoice::Auto => format!("auto ({})", self.layout.class().name()),
            LayoutChoice::Fixed(class) => class.name().to_owned(),
        }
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

    /// `b`/`F9`: toggle a breakpoint on the Source cursor line (the selected frame's line
    /// until the cursor moves), from any pane. Before the first stop and after the program
    /// ended there is no process to edit; while it runs the edit is applied under an
    /// interrupt and confirmed on the message line.
    fn toggle_breakpoint(&mut self) -> Vec<Cmd>
    {
        if matches!(self.model.run, RunState::Starting | RunState::Exited) {
            return Vec::new();
        }
        let Some((file, line)) = self.panes.get(PaneId::Source).breakpoint_line(&self.model) else {
            self.message = Some(Message::info(NO_LINE_TO_TOGGLE));
            return Vec::new();
        };
        vec![Cmd::ToggleBreakpoint { file: file.into(), line }]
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
        self.answer_pending(&update);
        let panes: &[PaneId] = match &update {
            Update::Stopped(_) => &[Source, Variables, Stack, Threads, Breakpoints],
            // A read of another frame also moves the Source and Stack selection.
            Update::Frame { index, .. } if *index != self.model.selected_frame => &[Source, Variables, Stack],
            Update::Frame { .. } | Update::Children { .. } | Update::StaticChildren { .. } | Update::Watches { .. } => {
                &[Variables]
            }
            Update::Stack { .. } => &[Stack],
            Update::ThreadFrames { .. } => &[Threads],
            Update::Breakpoints(_) | Update::BreakpointChanged(_) | Update::BreakOnPanic(_) => &[Breakpoints, Source],
            Update::Output(_) | Update::OutputDropped { .. } | Update::Log(_) => &[Output],
            Update::Console(_) => &[Console],
            Update::Registers { .. } => &[PaneId::Registers],
            _ => &[],
        };
        let mut changed = false;
        for pane in self.panes.iter_mut() {
            changed |= pane.engine(&update);
        }

        let changed = self.engine_model(update) || changed;
        // The strip shows while the panic stop is the one shown.
        self.layout.panic_strip = self.model.panicked();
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
                // A stop (the relaunch's) means the debugger has the program again.
                self.lost = None;
                self.model.stopped(*snapshot);
                self.stops.record(&self.model, self.signals, Instant::now());
                if self.model.panicked() {
                    self.message = Some(Message::info(format!(
                        "{} {}",
                        self.glyphs.stopped,
                        panic_strip::STOP_MESSAGE
                    )));
                }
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
            Update::Watches { stop_generation, values } => self.model.watches_read(stop_generation, values),
            Update::Stack {
                stop_generation, frames, ..
            } => self.model.frames_read(stop_generation, frames),
            Update::Message(text) | Update::Refused(text) | Update::ChildrenFailed { message: text, .. } => {
                self.message = Some(Message::info(text));
                true
            }
            Update::Failed(error) => {
                self.message = Some(Message::error(error));
                true
            }
            Update::Lost(error) => {
                self.lose(error);
                true
            }
            Update::Console(entry) => {
                // The Console pane keeps the transcript (`Pane::engine`); an error also goes
                // to the message line.
                if let Some(error) = entry.error {
                    self.show_transient(Message::error(error));
                    return true;
                }
                false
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
            // The Variables and Threads panes keep their reads themselves, Source its code
            // lines (`Pane::engine`).
            Update::Children { .. }
            | Update::StaticChildren { .. }
            | Update::ThreadFrames { .. }
            | Update::Registers { .. }
            | Update::CodeLines { .. } => false,
        }
    }
}

#[cfg(test)]
mod tests;
