//! The input thread: the only caller of [`crossterm::event::read`].
//!
//! crossterm forbids mixing event readers, so every key, mouse, paste, focus and resize
//! event reaches the UI thread through this one thread as [`Msg::Input`]. Key releases are
//! dropped here. The thread polls in short slices so it can be stopped and joined before
//! the terminal is restored.

use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crossterm::event::{self, Event, KeyEventKind};

use super::msg::Msg;

/// How long one poll waits before the thread looks at its stop flag again.
const POLL_SLICE: Duration = Duration::from_millis(50);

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

    /// Stop reading and wait for the thread to end (within one poll slice).
    pub fn stop(&mut self)
    {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for InputThread
{
    fn drop(&mut self)
    {
        self.stop();
    }
}

/// Forward terminal events to `tx` until `stop` is set, the receiver is gone, or reading fails.
fn read_events(tx: &Sender<Msg>, stop: &AtomicBool)
{
    while !stop.load(Ordering::SeqCst) {
        let event = match event::poll(POLL_SLICE) {
            Ok(false) => continue,
            Ok(true) => event::read(),
            Err(error) => Err(error),
        };
        let msg = match event {
            Ok(event) => match forward(event) {
                Some(event) => Msg::Input(event),
                None => continue,
            },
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
}
