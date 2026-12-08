//! Per-test in-memory ring-buffer `tracing` subscriber.
//!
//! Installed as a thread-local default on each [`super::run`] worker thread (never as a
//! process-wide global subscriber, so parallel tests under plain `cargo test` stay isolated).
//! When a test panics, stalls at launch, or times out, the harness dumps the recent events to
//! stderr; passing tests stay quiet.

use std::collections::VecDeque;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, PoisonError};

use tracing_subscriber::filter::LevelFilter;
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::util::SubscriberInitExt as _;

/// Maximum number of recent engine events retained per test.
pub(super) const EVENT_RING_CAPACITY: usize = 200;

/// Thread-safe bounded ring buffer of formatted tracing events.
#[derive(Clone)]
pub(super) struct EventRing
{
    state: Arc<Mutex<RingState>>,
}

struct RingState
{
    capacity: usize,
    events: VecDeque<String>,
    dropped: usize,
}

impl Default for EventRing
{
    fn default() -> Self
    {
        Self::with_capacity(EVENT_RING_CAPACITY)
    }
}

impl EventRing
{
    pub(super) fn with_capacity(capacity: usize) -> Self
    {
        Self {
            state: Arc::new(Mutex::new(RingState {
                capacity,
                events: VecDeque::with_capacity(capacity),
                dropped: 0,
            })),
        }
    }

    /// Install a thread-local `tracing` subscriber that records events into this ring buffer
    /// until the returned guard is dropped.
    pub(super) fn install_default(&self) -> impl Drop
    {
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(LevelFilter::DEBUG)
            .with_writer(RingMakeWriter(Arc::clone(&self.state)))
            .finish()
            .set_default()
    }

    /// Format the buffered events for display on test failure, or `None` if nothing was
    /// recorded.
    pub(super) fn format_dump(&self) -> Option<String>
    {
        let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.events.is_empty() && state.dropped == 0 {
            return None;
        }
        let mut out = String::new();
        if state.dropped > 0 {
            use std::fmt::Write as _;
            let _ = writeln!(
                out,
                "--- last {} engine events ({} earlier events dropped) ---",
                state.events.len(),
                state.dropped
            );
        } else {
            use std::fmt::Write as _;
            let _ = writeln!(out, "--- engine events ({}) ---", state.events.len());
        }
        for event in &state.events {
            out.push_str(event);
            if !event.ends_with('\n') {
                out.push('\n');
            }
        }
        out.push_str("--- end engine events ---");
        Some(out)
    }

    /// Print the buffered events to stderr if any were recorded.
    pub(super) fn dump_to_stderr(&self)
    {
        if let Some(dump) = self.format_dump() {
            eprintln!("{dump}");
        }
    }
}

struct RingMakeWriter(Arc<Mutex<RingState>>);

impl<'a> MakeWriter<'a> for RingMakeWriter
{
    type Writer = EventWriter;

    fn make_writer(&'a self) -> Self::Writer
    {
        EventWriter {
            buffer: Vec::new(),
            state: Arc::clone(&self.0),
        }
    }
}

struct EventWriter
{
    buffer: Vec<u8>,
    state: Arc<Mutex<RingState>>,
}

impl Write for EventWriter
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize>
    {
        self.buffer.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()>
    {
        Ok(())
    }
}

impl Drop for EventWriter
{
    fn drop(&mut self)
    {
        if self.buffer.is_empty() {
            return;
        }
        let line = String::from_utf8_lossy(&self.buffer).into_owned();
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.capacity == 0 {
            state.dropped += 1;
            return;
        }
        if state.events.len() == state.capacity {
            state.events.pop_front();
            state.dropped += 1;
        }
        state.events.push_back(line);
    }
}
