//! A one-time reminder printed when the session start takes long.
//!
//! On macOS, the first `task_for_pid` of a launch or attach can wait on the Developer Tools
//! Access dialog, which may open behind another window. [`Reminder::start`] arms a timer
//! for the start; if the start is still running after the delay, the reminder is written
//! once. Dropping the [`Reminder`] (the start returned) cancels it, so a fast start prints
//! nothing.

use std::io::Write;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// How long the start may run before the reminder is written.
pub const DELAY: Duration = Duration::from_secs(5);

/// An armed reminder; dropping it cancels the reminder if it has not been written yet.
pub struct Reminder
{
    cancel: Option<Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Reminder
{
    /// Write `message` (one line) to the writer `open` returns, once, if this reminder is
    /// still alive after `delay`. `open` runs on the timer thread only when the delay
    /// passes, so the caller must not hold a lock on that writer while the reminder lives.
    pub fn start<W, F>(message: String, delay: Duration, open: F) -> Self
    where
        W: Write,
        F: FnOnce() -> W + Send + 'static,
    {
        let (cancel, cancelled) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("ferros-slow-start".into())
            .spawn(move || {
                // A send or a dropped sender is a cancel; only a timeout writes.
                if matches!(cancelled.recv_timeout(delay), Err(RecvTimeoutError::Timeout)) {
                    let mut out = open();
                    let _ = writeln!(out, "{message}");
                    let _ = out.flush();
                }
            })
            .ok();
        Self {
            cancel: Some(cancel),
            thread,
        }
    }
}

impl Drop for Reminder
{
    fn drop(&mut self)
    {
        if let Some(cancel) = self.cancel.take() {
            let _ = cancel.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests
{
    use std::io;
    use std::sync::{Arc, Mutex};

    use super::*;

    #[derive(Clone, Default)]
    struct Shared(Arc<Mutex<Vec<u8>>>);

    impl Write for Shared
    {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize>
        {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()>
        {
            Ok(())
        }
    }

    impl Shared
    {
        fn text(&self) -> String
        {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
        }
    }

    #[test]
    fn a_start_that_returns_before_the_delay_prints_nothing()
    {
        let out = Shared::default();
        let writer = out.clone();
        let reminder = Reminder::start("waiting".into(), Duration::from_secs(60), move || writer);
        drop(reminder);
        assert_eq!(out.text(), "");
    }

    #[test]
    fn a_start_still_running_after_the_delay_prints_the_message_once()
    {
        let out = Shared::default();
        let writer = out.clone();
        let reminder = Reminder::start("waiting".into(), Duration::from_millis(10), move || writer);
        thread::sleep(Duration::from_millis(200));
        drop(reminder);
        assert_eq!(out.text(), "waiting\n");
    }

    #[test]
    fn dropping_after_the_reminder_was_written_does_not_write_again()
    {
        let out = Shared::default();
        let writer = out.clone();
        let reminder = Reminder::start("waiting".into(), Duration::ZERO, move || writer);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(out.text(), "waiting\n");
        drop(reminder);
        assert_eq!(out.text(), "waiting\n");
    }
}
