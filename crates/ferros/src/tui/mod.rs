//! The terminal UI: `ferros launch --tui` and `ferros attach --tui`.
//!
//! Design: `docs/design/tui.md`, section 4. Three threads, no async runtime:
//!
//! - the **UI thread** (the caller of [`run`]) owns the terminal and all display state. It
//!   receives every [`Msg`] on one `std::sync::mpsc` channel, applies it, and redraws only when
//!   something changed, at most once per [`FRAME`];
//! - the **input thread** ([`input`]) is the only reader of terminal events;
//! - the **driver thread** ([`driver`]) owns the [`Debugger`] and serves [`msg::Cmd`]s.
//!
//! The UI draws a placeholder frame until `q`; the panes are later tasks. `Ctrl-C` interrupts
//! the running program through the driver's interrupter. After the terminal is restored the
//! driver releases the process.
//!
//! Map: `mod.rs` (entry and UI loop), `terminal.rs` (setup and restore), `input.rs` (the input
//! thread), `driver.rs` (the driver thread), `msg.rs` (`Msg`, `Cmd`, `Update`, `StopSnapshot`).

mod driver;
mod input;
mod msg;
mod terminal;

use std::io::{self, Write as _};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};
use ferros_controller::Interrupter;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout};
use ratatui::text::Line;
use ratatui::widgets::{Block, Paragraph};

use self::driver::Driver;
use self::input::InputThread;
use self::msg::Msg;
use self::terminal::Tui;
use crate::repl::Debugger;
use crate::repl::output::released;

/// The shortest time between two redraws (about 60 frames a second). A burst of messages
/// inside one frame becomes one redraw.
pub const FRAME: Duration = Duration::from_millis(16);

/// The error `--tui` reports when stdin or stdout is not a terminal.
pub const NEEDS_TERMINAL: &str = "--tui needs a terminal: stdin and stdout must both be a terminal";

/// Run the TUI over a started `debugger` until the user quits, then restore the terminal,
/// release the process (kill a launch, detach an attach) and print what that did.
///
/// `started` is the start line (`launched process <pid>`). Returns `true` when nothing failed.
pub fn run(debugger: Debugger, started: &str) -> bool
{
    let (tx, rx) = mpsc::channel();
    let driver = match Driver::spawn(debugger, tx.clone()) {
        Ok(driver) => driver,
        Err(error) => {
            eprintln!("error: cannot start the TUI driver: {error}");
            return false;
        }
    };
    let mut ok = match ui(tx, &rx, &driver.interrupter(), started) {
        Ok(()) => true,
        Err(error) => {
            eprintln!("error: terminal UI: {error}");
            false
        }
    };
    match driver.quit() {
        Ok(quit) => {
            if let Some(line) = released(&quit) {
                println!("{line}");
            }
        }
        Err(error) => {
            eprintln!("error: {error}");
            ok = false;
        }
    }
    let _ = io::stdout().flush();
    ok
}

/// Own the terminal and run the UI loop; the terminal is restored on return.
fn ui(tx: mpsc::Sender<Msg>, rx: &Receiver<Msg>, interrupter: &Interrupter, started: &str) -> io::Result<()>
{
    let mut tui = Tui::enter()?;
    let mut input = InputThread::spawn(tx)?;
    let result = event_loop(&mut tui, rx, interrupter, App::new(started));
    // Join the reader before leaving raw mode, so no read races the restore.
    input.stop();
    tui.restore().and(result)
}

/// Apply messages and redraw when dirty, at most once per [`FRAME`], until the app quits.
fn event_loop(tui: &mut Tui, rx: &Receiver<Msg>, interrupter: &Interrupter, mut app: App) -> io::Result<()>
{
    let mut clock = FrameClock::default();
    loop {
        let msg = match clock.wait(Instant::now()) {
            Some(wait) if wait.is_zero() => {
                tui.terminal().draw(|frame| app.draw(frame))?;
                clock.drawn(Instant::now());
                continue;
            }
            Some(wait) => match rx.recv_timeout(wait) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => return Ok(()),
            },
            None => match rx.recv() {
                Ok(msg) => msg,
                Err(_) => return Ok(()),
            },
        };
        if is_ctrl_c(&msg) {
            // Straight to the controller, so a driver busy with a slow request does not
            // delay it. A stopped program ignores it.
            let _ = interrupter.interrupt();
        }
        match app.update(msg) {
            Flow::Quit => return Ok(()),
            Flow::Failed(error) => return Err(io::Error::other(error)),
            Flow::Redraw => clock.dirty(),
            Flow::Same => {}
        }
    }
}

/// Whether `msg` is a `Ctrl-C` key press (raw mode turns it into a key).
fn is_ctrl_c(msg: &Msg) -> bool
{
    matches!(msg, Msg::Input(Event::Key(key)) if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
}

/// When the next redraw is due: never while nothing changed, and not sooner than [`FRAME`]
/// after the last one.
#[derive(Debug, Default)]
struct FrameClock
{
    dirty: bool,
    last: Option<Instant>,
    /// Set until the first frame is drawn.
    drawn_once: bool,
}

impl FrameClock
{
    /// Something on screen changed.
    fn dirty(&mut self)
    {
        self.dirty = true;
    }

    /// A frame was drawn at `now`.
    fn drawn(&mut self, now: Instant)
    {
        self.dirty = false;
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
        let since = self.last.map_or(FRAME, |last| now.saturating_duration_since(last));
        Some(FRAME.saturating_sub(since))
    }
}

/// What the UI loop does after a message.
#[derive(Debug, PartialEq, Eq)]
enum Flow
{
    /// Nothing visible changed.
    Same,
    /// Redraw.
    Redraw,
    /// Leave the loop and release the process.
    Quit,
    /// Leave the loop with an error.
    Failed(String),
}

/// The skeleton's display state: a placeholder until the state model lands.
#[derive(Debug)]
struct App
{
    started: String,
    hint: Option<&'static str>,
}

impl App
{
    fn new(started: &str) -> Self
    {
        Self {
            started: started.to_owned(),
            hint: None,
        }
    }

    /// Apply one message.
    fn update(&mut self, msg: Msg) -> Flow
    {
        match msg {
            Msg::Input(Event::Key(key)) => self.key(key),
            Msg::Input(Event::Resize(..)) => Flow::Redraw,
            Msg::Input(_) | Msg::Engine(_) => Flow::Same,
            Msg::InputFailed(error) => Flow::Failed(format!("reading the terminal: {error}")),
        }
    }

    fn key(&mut self, key: KeyEvent) -> Flow
    {
        match key.code {
            KeyCode::Char('q') if !key.modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) => Flow::Quit,
            // Raw mode turns Ctrl-C into a key; it never ends ferros.
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                self.hint = Some("press q to quit");
                Flow::Redraw
            }
            _ => Flow::Same,
        }
    }

    fn draw(&self, frame: &mut Frame<'_>)
    {
        let block = Block::bordered().title(" ferros ");
        let inner = block.inner(frame.area());
        frame.render_widget(block, frame.area());
        let lines = vec![
            Line::from(self.started.clone()),
            Line::from(""),
            Line::from("The terminal UI is under construction."),
            Line::from(self.hint.unwrap_or("q quits")),
        ];
        let [middle] = Layout::vertical([Constraint::Length(4)])
            .flex(ratatui::layout::Flex::Center)
            .areas(inner);
        frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), middle);
    }
}

#[cfg(test)]
mod tests
{
    use crossterm::event::{KeyEventKind, KeyEventState};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    use super::*;

    fn key(code: KeyCode, modifiers: KeyModifiers) -> Msg
    {
        Msg::Input(Event::Key(KeyEvent {
            code,
            modifiers,
            kind: KeyEventKind::Press,
            state: KeyEventState::NONE,
        }))
    }

    #[test]
    fn q_quits_and_ctrl_c_only_shows_a_hint()
    {
        let mut app = App::new("launched process 1");
        assert_eq!(app.update(key(KeyCode::Char('x'), KeyModifiers::NONE)), Flow::Same);
        assert_eq!(app.update(key(KeyCode::Char('c'), KeyModifiers::CONTROL)), Flow::Redraw);
        assert_eq!(app.hint, Some("press q to quit"));
        assert_eq!(app.update(key(KeyCode::Char('q'), KeyModifiers::CONTROL)), Flow::Same);
        assert_eq!(app.update(key(KeyCode::Char('q'), KeyModifiers::NONE)), Flow::Quit);
    }

    #[test]
    fn a_resize_redraws_and_a_failed_read_ends_the_loop()
    {
        let mut app = App::new("");
        assert_eq!(app.update(Msg::Input(Event::Resize(80, 24))), Flow::Redraw);
        assert!(matches!(app.update(Msg::InputFailed("gone".to_owned())), Flow::Failed(_)));
    }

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
    fn the_placeholder_frame_shows_the_start_line_and_how_to_quit()
    {
        let app = App::new("launched process 1");
        let mut terminal = Terminal::new(TestBackend::new(60, 16)).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        let screen = format!("{:?}", terminal.backend().buffer());
        assert!(screen.contains("ferros"), "{screen}");
        assert!(screen.contains("launched process 1"), "{screen}");
        assert!(screen.contains("q quits"), "{screen}");
    }
}
