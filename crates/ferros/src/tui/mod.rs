//! The terminal UI: `ferros launch --tui` and `ferros attach --tui`.
//!
//! Design: `docs/design/tui.md`, section 4. Three threads, no async runtime:
//!
//! - the **UI thread** (the caller of [`run`]) owns the terminal and all display state. It
//!   receives every [`Msg`] on one `std::sync::mpsc` channel, applies it, and redraws only when
//!   something changed: at once for a key or a stop, otherwise at most once per [`FRAME`], so
//!   a burst of output becomes one redraw;
//! - the **input thread** ([`input`]) is the only reader of terminal events;
//! - the **driver thread** ([`driver`]) owns the [`Debugger`] and serves [`msg::Cmd`]s.
//!
//! The UI thread applies each message to an [`AppState`] (`state/`) and sends the
//! [`msg::Cmd`]s it returns to the driver. `Ctrl-C` also interrupts the running program
//! straight through the driver's interrupter. After the terminal is restored the driver
//! releases the process.
//!
//! A fourth thread watches process signals (`signals.rs`): `SIGTERM` and `SIGHUP` quit as `q`
//! does, and `SIGTSTP` suspends as `Ctrl-Z` does, so the terminal is restored on every way
//! out (`docs/design/tui.md`, "Terminal restore").
//!
//! Map: `mod.rs` (entry and UI loop), `terminal.rs` (setup and restore), `input.rs` (the input
//! thread), `driver.rs` (the driver thread; `driver/commands.rs` runs `:` lines, `driver/tasks.rs` reads async tasks), `msg.rs` (`Msg`, `Cmd`, `Update`, `StopSnapshot`), `signals.rs` (process signals and the forced
//! test panic), `marks.rs` (marks that tell a test when the screen has settled),
//! `state/` (`AppState`, the `Model`, drawing), `pane.rs` (the `Pane` trait and registry), `panes/` (one module per pane; `panes/threads/tasks.rs` is the Threads pane's Async Tasks view), `ring.rs` (the
//! output ring), `tree.rs` (the Variables value tree), `typename.rs` (short type names for the tree),
//! `cmdline.rs` (the `:` line editor, history and completion), `commands.rs` (the `:` commands the TUI adds), `config.rs` (the `[tui]` tables of `config.toml`), `keymap.rs` (global keys), `launcher.rs` (`ferros tui` launch dialog and attach process picker), `actions/run.rs` (run control: `c n s f i r q`), `search.rs` (`/` search), `help.rs` (the `?` overlay and the hints line), `statusbar.rs` (the top line), `mouse.rs` (mouse hit-testing), `layout.rs` (size classes, tab groups, zoom), `modal.rs` (the lost-program modal), `panic_strip.rs` (the `panicked` strip at a `catch panic` stop), `theme.rs` (roles to styles), `syntax.rs` (Rust token
//! coloring), `glyphs.rs` (Unicode and ASCII glyphs), `gutter.rs` (breakpoints from the Source gutter), `test_util.rs` (snapshot and style helpers).

#![allow(
    clippy::large_stack_arrays,
    reason = "derived `Debug` and `PartialEq` on structs of many fields, and small arrays of `&str`, trip it (a known \
              false positive)"
)]

mod actions;
mod cmdline;
mod commands;
pub mod config;
mod driver;
mod glyphs;
mod gutter;
mod help;
mod history;
pub mod input;
mod keymap;
pub mod launcher;
mod layout;
mod marks;
mod modal;
mod mouse;
mod msg;
mod pane;
mod panes;
mod panic_strip;
#[cfg(test)]
mod perf_tests;
mod picker;
mod ring;
mod search;
pub mod signals;
mod source_cache;
mod state;
mod statusbar;
mod syntax;
mod terminal;
#[cfg(test)]
mod test_util;
mod theme;
mod tree;
mod typename;
mod watch;

use std::io::{self, Write as _};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use ferros_utils::debug;

use self::cmdline::History;
use self::driver::Driver;
use self::glyphs::Glyphs;
use self::input::InputThread;
use self::msg::{Cmd, Msg, Update};
use self::state::AppState;
pub use self::state::ConfigSource;
use self::terminal::Tui;
pub use self::theme::ColorChoice;
use self::theme::Theme;
use crate::platform::{self, SignalWatch};
use crate::repl::Debugger;
use crate::repl::output::released;
use crate::termination;

/// The shortest time between two redraws (about 60 frames a second). A burst of messages
/// inside one frame becomes one redraw.
pub const FRAME: Duration = Duration::from_millis(16);

/// The error `--tui` reports when stdin or stdout is not a terminal.
pub const NEEDS_TERMINAL: &str = "--tui needs a terminal: stdin and stdout must both be a terminal";

/// What the TUI starts with, final: the command line, the environment and the config file
/// already applied over each other by the CLI ([`crate::config`]).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Settings
{
    /// When to use color (`--color`, `NO_COLOR`, `tui.color`); `auto` here means color.
    pub color: ColorChoice,
    /// ASCII glyphs and borders (`--ascii`, `FERROS_ASCII`, `tui.ascii`).
    pub ascii: bool,
    /// The config file, `HOME` and `--no-mouse`, for `:config reload`.
    pub config: ConfigSource,
    /// The file's `[tui]` tables.
    pub section: config::Section,
    /// The errors that kept `[tui]` from being used; the TUI's defaults are then.
    pub errors: Vec<String>,
    /// The `:` line's history file, shared with the REPL.
    pub history: Option<PathBuf>,
    /// The launched program runs on a terminal ferros holds (`--stdin tty`), so the Output
    /// pane can type into it.
    pub program_input: bool,
    /// What the CLI said before the screen opened (config errors, the `--resign` copy, a
    /// missing-entitlement warning), one notice per entry, some of several lines: logged
    /// to the Console, the first error or warning also on the message line.
    pub notices: Vec<String>,
}

/// Run the TUI over a started `debugger` until the user quits, then restore the terminal,
/// release the process (kill a launch, detach an attach) and print what that did.
///
/// `started` is the start line (`launched process <pid>`). `startup` holds the `-c` command
/// lines the driver runs before the first stop is shown. `settings` picks the theme, glyphs,
/// keys and history. `termination` covered `SIGTERM` and `SIGHUP` during the start; it ends
/// once the TUI catches them itself. Returns `true` when nothing failed.
pub fn run(
    debugger: Debugger,
    started: &str,
    startup: Vec<String>,
    settings: Settings,
    termination: Option<termination::Watch>,
) -> bool
{
    run_inner(debugger, started, startup, settings, None, termination)
}

/// Run the TUI over a started `debugger` reusing the terminal and message queue of
/// [`launcher::run`], without leaving the alternate screen. A signal that arrived since the
/// launcher last read `inbox` is served first.
pub fn run_on(debugger: Debugger, started: &str, startup: Vec<String>, settings: Settings, tui: Tui, inbox: Inbox) -> bool
{
    signals::hold_handoff();
    run_inner(debugger, started, startup, settings, Some((tui, inbox)), None)
}

/// The UI thread's message queue with the [`SignalWatch`] that feeds it. The launcher hands
/// it to the debugging TUI whole, so `SIGTERM` and `SIGHUP` are caught, and kept, at every
/// moment between the two (issue #1438).
pub struct Inbox
{
    tx: mpsc::Sender<Msg>,
    rx: Receiver<Msg>,
    signals: SignalWatch,
}

impl Inbox
{
    /// A new queue that receives process signals from now on.
    ///
    /// # Errors
    ///
    /// The signals cannot be caught.
    fn open() -> io::Result<Self>
    {
        let (tx, rx) = mpsc::channel();
        let signals = watch_signals(&tx)?;
        Ok(Self { tx, rx, signals })
    }
}

/// Send process signals to `tx` as [`Msg::Signal`] while the watch is alive.
fn watch_signals(tx: &mpsc::Sender<Msg>) -> io::Result<SignalWatch>
{
    let tx = tx.clone();
    platform::watch_tui_signals(move |signal| {
        let _ = tx.send(Msg::Signal(signal));
    })
}

/// Drop what is queued except signals: keys typed at the launcher are not meant for the
/// debugging TUI.
fn keep_signals(tx: &mpsc::Sender<Msg>, rx: &Receiver<Msg>)
{
    // Collected first: sending while draining would never end.
    let queued: Vec<Msg> = rx.try_iter().collect();
    for msg in queued {
        if matches!(msg, Msg::Signal(_)) {
            let _ = tx.send(msg);
        }
    }
}

fn run_inner(
    debugger: Debugger,
    started: &str,
    startup: Vec<String>,
    settings: Settings,
    launcher: Option<(Tui, Inbox)>,
    termination: Option<termination::Watch>,
) -> bool
{
    let theme = Theme::choose(settings.color, None);
    let glyphs = Glyphs::choose(settings.ascii, None);
    // crossterm reads `NO_COLOR` on its own; make it follow the theme instead, so
    // `--color always` overrides `NO_COLOR` and `--color never` writes no color reset either.
    crossterm::style::force_color_output(theme.has_color());
    // Before the driver runs the startup lines: a signal meanwhile waits for the UI loop.
    let (existing_tui, tx, rx, signals) = if let Some((tui, inbox)) = launcher {
        (Some(tui), inbox.tx, inbox.rx, Ok(inbox.signals))
    } else {
        let (tx, rx) = mpsc::channel();
        let signals = watch_signals(&tx);
        (None, tx, rx, signals)
    };
    drop(termination);
    let driver = match Driver::spawn_with(debugger, tx.clone(), startup) {
        Ok(driver) => driver,
        Err(error) => {
            if let Some(mut tui) = existing_tui {
                let _ = tui.restore();
            }
            for notice in &settings.notices {
                eprintln!("{notice}");
            }
            eprintln!("error: cannot start the TUI driver: {error}");
            return false;
        }
    };
    let mut app = AppState::new(started)
        .styled(theme, glyphs)
        .with_history(History::load(settings.history))
        .with_signal_names(platform::signal_name);
    app.model.program_input = settings.program_input;
    let loader_errors = !settings.errors.is_empty();
    let mut notices = settings.notices;
    if let Some(error) = app.load_config(settings.config, &settings.section, settings.errors)
        && !loader_errors
    {
        // Key conflicts, found only here (the loader's errors are in `notices` already): the
        // Console lists them with the rest. Before a screen of our own opens they also go to
        // stderr, where they are still there after the TUI closes.
        if existing_tui.is_none() {
            eprintln!("{error}");
        }
        notices.push(error.to_string());
    }
    app.startup_notices(&notices);
    // The terminal may be gone (its window closed): a failed write here must not panic, as
    // `println!` would, so every line below ignores its error.
    let mut ok = match ui(tx, &rx, &driver, app, existing_tui, signals) {
        Ok(()) => true,
        Err(error) => {
            let _ = writeln!(io::stderr(), "error: terminal UI: {error}");
            false
        }
    };
    match driver.quit() {
        Ok(quit) => {
            if let Some(line) = released(&quit) {
                let _ = writeln!(io::stdout(), "{line}");
            }
        }
        Err(error) => {
            let _ = writeln!(io::stderr(), "error: {error}");
            ok = false;
        }
    }
    let _ = io::stdout().flush();
    ok
}

/// Own the terminal and run the UI loop; the terminal is restored on return.
fn ui(
    tx: mpsc::Sender<Msg>,
    rx: &Receiver<Msg>,
    driver: &Driver,
    mut app: AppState,
    existing_tui: Option<Tui>,
    signals: io::Result<SignalWatch>,
) -> io::Result<()>
{
    let _signals = signals?;
    let mut tui = match existing_tui {
        Some(mut tui) => {
            tui.set_mouse(app.mouse)?;
            tui
        }
        None => Tui::enter(app.mouse)?,
    };
    let mut input = Input {
        thread: InputThread::spawn(tx.clone())?,
        tx,
    };
    app.resized(tui.terminal().size()?);
    let result = event_loop(&mut tui, rx, driver, &mut input, app);
    // Join the reader before leaving raw mode, so no read races the restore.
    input.thread.stop();
    tui.restore().and(result)
}

/// The input thread and the sender it was given, to start it again after a suspend.
struct Input
{
    thread: InputThread,
    tx: mpsc::Sender<Msg>,
}

impl Input
{
    /// Stop reading the terminal while `call` runs, then read it again.
    fn paused<T>(&mut self, call: impl FnOnce() -> io::Result<T>) -> io::Result<T>
    {
        self.thread.stop();
        let result = call();
        self.thread = InputThread::spawn(self.tx.clone())?;
        result
    }
}

/// Apply messages and redraw when dirty, at most once per [`FRAME`], until the app quits.
fn event_loop(tui: &mut Tui, rx: &Receiver<Msg>, driver: &Driver, input: &mut Input, mut app: AppState) -> io::Result<()>
{
    let mut clock = FrameClock::default();
    let test_panic = signals::debug_switch(signals::TEST_PANIC_ENV);
    loop {
        // A command error shown long enough goes away; `due` is when the next one does.
        let now = Instant::now();
        // Read before the tick, which then sees the same driver and takes the spinner down,
        // and before the channel, which then holds everything the driver sent.
        let settled = driver.settled();
        let due = match (app.tick(now), app.tick_activity(now, driver.busy())) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        if app.take_flow().redraw {
            clock.dirty();
        }
        let msg = match clock.wait(now) {
            Some(wait) if wait.is_zero() => {
                tui.terminal().draw(|frame| app.draw(frame))?;
                let drawn = Instant::now();
                if let Some((generation, arrived)) = clock.stop.take() {
                    // The manual check of the stop budget (`docs/design/tui.md`, section 5).
                    debug!(
                        "tui: stop {generation} drawn {} us after its snapshot arrived",
                        drawn.saturating_duration_since(arrived).as_micros()
                    );
                }
                clock.drawn(drawn);
                // A debug build's real-process test of the panic hooks, once a stop is shown.
                assert!(
                    !(test_panic && app.model.run != state::RunState::Starting),
                    "{}",
                    signals::TEST_PANIC_MESSAGE
                );
                // A pane that learned its size may need reads for its rows.
                for cmd in app.wants() {
                    driver.send(cmd);
                }
                continue;
            }
            wait => match next_msg(rx, tui, wait.map(|wait| now + wait), due, settled)? {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
        };
        if let Msg::Input(event) = &msg {
            tui.marks().handled(event);
        }
        let keyed = draws_at_once(&msg);
        let stop = match &msg {
            Msg::Engine(Update::Stopped(snapshot)) => Some((snapshot.stop_generation, Instant::now())),
            _ => None,
        };
        for cmd in app.update(msg) {
            // `Driver::quit` sends the quit after the terminal is restored.
            if cmd != Cmd::Quit {
                driver.send(cmd);
            }
        }
        let flow = app.take_flow();
        if flow.interrupt {
            // Straight to the controller, so a driver busy with a slow request does not
            // delay it. A stopped program ignores it.
            let _ = driver.interrupter().interrupt();
        }
        if let Some(error) = app.failed.take() {
            return Err(io::Error::other(error));
        }
        if flow.quit {
            return Ok(());
        }
        if flow.suspend {
            if let Err(error) = input.paused(|| tui.suspend(platform::suspend_self)) {
                app.message = Some(state::Message::error(format!("cannot suspend: {error}")));
            }
            clock.dirty();
            continue;
        }
        if tui_mouse_changed(tui, &app)? {
            clock.dirty();
        }
        if flow.clear {
            tui.clear()?;
        }
        if flow.redraw || flow.clear {
            if keyed {
                clock.urgent();
            } else {
                clock.dirty();
            }
        }
        if stop.is_some() {
            clock.stop = stop;
        }
    }
}

/// The next message. Times out at `frame`, when a frame is owed, or else at `due`, when the
/// clock changes something on screen. With no frame owed the screen is up to date, which the
/// test marks say before the sleep ([`marks`]).
fn next_msg(
    rx: &Receiver<Msg>,
    tui: &mut Tui,
    frame: Option<Instant>,
    due: Option<Instant>,
    settled: bool,
) -> io::Result<Result<Msg, RecvTimeoutError>>
{
    let mut until = frame.or(due);
    if frame.is_none() {
        if let Ok(msg) = rx.try_recv() {
            return Ok(Ok(msg));
        }
        tui.sleeping(settled)?;
        if tui.marks().on() && !settled {
            let recheck = Instant::now() + marks::RECHECK;
            until = Some(due.map_or(recheck, |due| due.min(recheck)));
        }
    }
    Ok(match until {
        Some(until) => rx.recv_timeout(until.saturating_duration_since(Instant::now())),
        None => rx.recv().map_err(RecvTimeoutError::from),
    })
}

/// Whether the screen `msg` changes is drawn without waiting out the [`FRAME`]: input and
/// stops, which the user waits on. Other engine updates (output, pages) coalesce.
const fn draws_at_once(msg: &Msg) -> bool
{
    matches!(msg, Msg::Input(_) | Msg::Engine(Update::Stopped(_)))
}

/// Turn mouse capture on or off when the app's setting changed (`:mouse`); returns whether
/// it did.
fn tui_mouse_changed(tui: &mut Tui, app: &AppState) -> io::Result<bool>
{
    if tui.mouse() == app.mouse {
        return Ok(false);
    }
    tui.set_mouse(app.mouse)?;
    Ok(true)
}

/// When the next redraw is due: never while nothing changed, at once for input, and
/// otherwise not sooner than [`FRAME`] after the last one, so a burst of engine updates
/// becomes one redraw.
#[derive(Debug, Default)]
struct FrameClock
{
    dirty: bool,
    /// Input or a stop changed the screen: draw without waiting out the frame, so a local
    /// action is drawn within one frame of its key and a stop as soon as it arrives
    /// (`docs/design/tui.md`, section 5).
    urgent: bool,
    last: Option<Instant>,
    /// Set until the first frame is drawn.
    drawn_once: bool,
    /// The stop applied and not drawn yet, with when its snapshot arrived; logged at the
    /// draw that shows it.
    stop: Option<(u64, Instant)>,
}

impl FrameClock
{
    /// Something on screen changed.
    fn dirty(&mut self)
    {
        self.dirty = true;
    }

    /// Input or a stop changed something on screen: draw it now.
    fn urgent(&mut self)
    {
        self.dirty = true;
        self.urgent = true;
    }

    /// A frame was drawn at `now`.
    fn drawn(&mut self, now: Instant)
    {
        self.dirty = false;
        self.urgent = false;
        self.drawn_once = true;
        self.last = Some(now);
    }

    /// How long to wait at `now` before drawing: `None` when nothing needs drawing (wait for
    /// a message), zero when a frame is due now.
    fn wait(&self, now: Instant) -> Option<Duration>
    {
        if self.drawn_once && !self.dirty {
            return None;
        }
        if self.urgent {
            return Some(Duration::ZERO);
        }
        let since = self.last.map_or(FRAME, |last| now.saturating_duration_since(last));
        Some(FRAME.saturating_sub(since))
    }
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn the_first_frame_is_due_at_once_and_later_ones_only_when_dirty_and_a_frame_apart()
    {
        let start = Instant::now();
        let mut clock = FrameClock::default();
        assert_eq!(clock.wait(start), Some(Duration::ZERO));
        clock.drawn(start);
        assert_eq!(clock.wait(start + FRAME * 10), None, "nothing changed");

        clock.dirty();
        let soon = start + Duration::from_millis(4);
        assert_eq!(clock.wait(soon), FRAME.checked_sub(Duration::from_millis(4)));
        assert_eq!(clock.wait(start + FRAME), Some(Duration::ZERO));
        clock.drawn(start + FRAME);
        assert_eq!(clock.wait(start + FRAME * 2), None);
    }

    #[test]
    fn a_signal_the_launcher_did_not_read_survives_the_handoff_and_its_keys_do_not()
    {
        use crossterm::event::{Event, KeyCode};

        use super::signals::Signal;

        let (tx, rx) = mpsc::channel();
        for msg in [
            Msg::Input(Event::Key(KeyCode::Enter.into())),
            Msg::Signal(Signal::Terminate),
            Msg::Input(Event::Key(KeyCode::Char('c').into())),
        ] {
            tx.send(msg).expect("queue a message");
        }
        keep_signals(&tx, &rx);
        assert!(matches!(rx.try_recv(), Ok(Msg::Signal(Signal::Terminate))));
        assert!(rx.try_recv().is_err(), "a key reached the debugging TUI");
    }

    #[test]
    fn keys_and_stops_draw_at_once_and_output_coalesces()
    {
        use crossterm::event::{Event, KeyCode};
        use ferros_controller::{Output, OutputStream};

        use super::test_util::{MAIN_THREAD, breakpoint_stop};

        assert!(draws_at_once(&Msg::Input(Event::Key(KeyCode::Char('j').into()))));
        assert!(draws_at_once(&Msg::Engine(breakpoint_stop(1, MAIN_THREAD))));
        assert!(!draws_at_once(&Msg::Engine(Update::Output(vec![Output {
            stream: OutputStream::Stdout,
            text: "y\n".to_owned(),
        }]))));
        assert!(!draws_at_once(&Msg::Engine(Update::Running { thread: None })));
    }

    /// A key or a stop right after a draw is drawn at once, not a frame later; another
    /// engine update after it still waits out the frame.
    #[test]
    fn input_is_drawn_at_once_and_engine_updates_wait_for_the_frame()
    {
        let start = Instant::now();
        let mut clock = FrameClock::default();
        clock.drawn(start);
        clock.urgent();
        let soon = start + Duration::from_millis(1);
        assert_eq!(clock.wait(soon), Some(Duration::ZERO));
        clock.drawn(soon);
        clock.dirty();
        assert_eq!(clock.wait(soon), Some(FRAME));
    }
}
