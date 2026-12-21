//! The input thread: the only caller of [`crossterm::event::read`].
//!
//! crossterm forbids mixing event readers, so every key, mouse, paste, focus and resize
//! event reaches the UI thread through this one thread as [`Msg::Input`]. Key releases are
//! dropped here. The thread polls in short slices so it can be stopped and joined before
//! the terminal is restored.
//!
//! crossterm's `poll` never returns on a hung-up terminal (its window closed, `tmux
//! kill-server`): every read is end of file and crossterm reads again, at 100% CPU (issue
//! #964). So each slice first waits on the terminal itself
//! ([`platform::wait_for_terminal_input`]); a hang-up ends the thread with
//! [`Msg::InputFailed`], and crossterm is only asked for events it can return at once. A
//! reader that still does not stop is left behind after [`STOP_GRACE`], so quitting never
//! waits on it.
//!
//! crossterm reads a burst of input (a paste, fast typing) in one read and hands it out one
//! event at a time, so the terminal is empty while crossterm still holds keys. After an
//! event the next slice therefore only checks the terminal (no wait) before asking
//! crossterm again; waiting a whole slice per buffered key typed 20 keys a second (issue
//! #1297).

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyEventKind};
use ferros_utils::warn;

use super::msg::Msg;
use crate::platform;

/// How long one poll waits before the thread looks at its stop flag again.
const POLL_SLICE: Duration = Duration::from_millis(50);

/// How long [`InputThread::stop`] waits for the thread to end before leaving it behind.
const STOP_GRACE: Duration = Duration::from_millis(500);

/// What waiting on the terminal saw ([`platform::wait_for_terminal_input`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code, reason = "`Unknown` is made only on an OS without the check")]
pub enum TerminalInput
{
    /// Input is waiting.
    Ready,
    /// Nothing arrived within the wait.
    Idle,
    /// The terminal hung up; reading it only returns end of file.
    HungUp,
    /// This OS cannot tell; crossterm waits instead.
    Unknown,
}

/// The running input thread. [`stop`](Self::stop) ends and joins it.
pub struct InputThread
{
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl InputThread
{
    /// Start reading terminal events and sending them to `tx`.
    ///
    /// # Errors
    ///
    /// The thread could not be spawned.
    pub fn spawn(tx: Sender<Msg>) -> io::Result<Self>
    {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("ferros-tui-input".to_owned())
            .spawn(move || read_events(&tx, &flag))?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }

    /// Stop reading and wait for the thread to end (within one poll slice). A thread still
    /// running after [`STOP_GRACE`] (stuck in a read) is left behind, not joined.
    pub fn stop(&mut self)
    {
        self.stop.store(true, Ordering::SeqCst);
        let Some(handle) = self.handle.take() else {
            return;
        };
        let deadline = Instant::now() + STOP_GRACE;
        while !handle.is_finished() {
            if Instant::now() >= deadline {
                warn!("tui: the input thread did not stop within {STOP_GRACE:?}; leaving it");
                return;
            }
            thread::sleep(Duration::from_millis(5));
        }
        let _ = handle.join();
    }
}

impl Drop for InputThread
{
    fn drop(&mut self)
    {
        self.stop();
    }
}

/// Forward terminal events to `tx` until `stop` is set, the receiver is gone, or reading
/// fails or finds the terminal hung up.
fn read_events(tx: &Sender<Msg>, stop: &AtomicBool)
{
    let mut had_event = false;
    while !stop.load(Ordering::SeqCst) {
        let wait = crossterm_wait(platform::wait_for_terminal_input(terminal_wait(had_event)));
        let event = wait.and_then(|wait| {
            if event::poll(wait)? {
                event::read().map(Some)
            } else {
                Ok(None)
            }
        });
        had_event = matches!(event, Ok(Some(_)));
        let msg = match event {
            Ok(Some(event)) => match forward(event) {
                Some(event) => Msg::Input(event),
                None => continue,
            },
            Ok(None) => continue,
            Err(error) => {
                let _ = tx.send(Msg::InputFailed(error.to_string()));
                return;
            }
        };
        if tx.send(msg).is_err() {
            return;
        }
    }
}

/// How long to wait on the terminal: no time right after an event, when crossterm may still
/// hold more of the same burst; otherwise one slice. The terminal is still checked, so a
/// hang-up is seen either way.
const fn terminal_wait(had_event: bool) -> Duration
{
    if had_event { Duration::ZERO } else { POLL_SLICE }
}

/// How long crossterm may wait once waiting on the terminal saw `seen`: no time when the
/// terminal answered (crossterm may still hold parsed events, or a resize), one slice when
/// the OS cannot tell. A hang-up is an error, so crossterm never reads a hung-up terminal.
fn crossterm_wait(seen: io::Result<TerminalInput>) -> io::Result<Duration>
{
    match seen? {
        TerminalInput::Ready | TerminalInput::Idle => Ok(Duration::ZERO),
        TerminalInput::Unknown => Ok(POLL_SLICE),
        TerminalInput::HungUp => Err(io::Error::other("the terminal hung up")),
    }
}

/// The event to send to the UI thread, or `None` for one it never needs (a key release).
fn forward(event: Event) -> Option<Event>
{
    match &event {
        Event::Key(key) if key.kind == KeyEventKind::Release => None,
        _ => Some(event),
    }
}

#[cfg(test)]
mod tests
{
    use crossterm::event::{KeyCode, KeyEvent, KeyEventState, KeyModifiers};

    use super::*;

    fn key(kind: KeyEventKind) -> Event
    {
        Event::Key(KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::NONE,
            kind,
            state: KeyEventState::NONE,
        })
    }

    #[test]
    fn key_releases_are_dropped_and_everything_else_is_forwarded()
    {
        assert_eq!(forward(key(KeyEventKind::Release)), None);
        assert_eq!(forward(key(KeyEventKind::Press)), Some(key(KeyEventKind::Press)));
        assert_eq!(forward(key(KeyEventKind::Repeat)), Some(key(KeyEventKind::Repeat)));
        assert_eq!(forward(Event::Resize(80, 24)), Some(Event::Resize(80, 24)));
        assert_eq!(
            forward(Event::Paste("text".to_owned())),
            Some(Event::Paste("text".to_owned()))
        );
    }

    #[test]
    fn the_terminal_wait_is_skipped_only_right_after_an_event()
    {
        assert_eq!(terminal_wait(true), Duration::ZERO);
        assert_eq!(terminal_wait(false), POLL_SLICE);
    }

    #[test]
    fn a_hung_up_terminal_is_an_error_and_crossterm_waits_only_when_the_os_cannot_tell()
    {
        let error = crossterm_wait(Ok(TerminalInput::HungUp)).expect_err("a hang-up is an error");
        assert_eq!(error.to_string(), "the terminal hung up");
        assert_eq!(crossterm_wait(Ok(TerminalInput::Ready)).ok(), Some(Duration::ZERO));
        assert_eq!(crossterm_wait(Ok(TerminalInput::Idle)).ok(), Some(Duration::ZERO));
        assert_eq!(crossterm_wait(Ok(TerminalInput::Unknown)).ok(), Some(POLL_SLICE));
        assert!(crossterm_wait(Err(io::Error::other("poll failed"))).is_err());
    }
}
