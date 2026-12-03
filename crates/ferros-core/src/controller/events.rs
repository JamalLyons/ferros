//! Bounded event channel for [`Controller`](super::Controller).
//!
//! Non-output events ([`ControllerEvent::Continued`], [`ControllerEvent::Stopped`],
//! [`ControllerEvent::Exited`], [`ControllerEvent::WaitFailed`]) are never dropped and
//! keep their relative order. [`ControllerEvent::Output`] is bounded by total queued
//! bytes: when new output would exceed the limit, the oldest queued output is dropped
//! (and a single chunk larger than the limit keeps only its newest suffix), counting the
//! dropped bytes. Consecutive output chunks from the same stream are coalesced up to
//! [`COALESCE_LIMIT`] bytes.

use std::collections::VecDeque;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::ControllerEvent;

/// Maximum size in bytes of a single coalesced [`ControllerEvent::Output`] chunk.
const COALESCE_LIMIT: usize = super::stdio::CHUNK;

/// Create a bounded controller event channel with `max_output_bytes` of output capacity.
pub(super) fn channel(max_output_bytes: usize) -> (EventSender, EventReceiver)
{
    let shared = Arc::new(Shared {
        max_output_bytes,
        state: Mutex::new(State {
            queue: VecDeque::new(),
            queued_output_bytes: 0,
            dropped_output_bytes: 0,
            senders: 1,
            receiver_dropped: false,
        }),
        changed: Condvar::new(),
    });
    (
        EventSender {
            shared: Arc::clone(&shared),
        },
        EventReceiver { shared },
    )
}

struct Shared
{
    max_output_bytes: usize,
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared
{
    fn lock(&self) -> MutexGuard<'_, State>
    {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct State
{
    queue: VecDeque<ControllerEvent>,
    queued_output_bytes: usize,
    dropped_output_bytes: u64,
    senders: usize,
    receiver_dropped: bool,
}

impl State
{
    fn pop_front(&mut self) -> Option<ControllerEvent>
    {
        let event = self.queue.pop_front()?;
        if let ControllerEvent::Output(output) = &event {
            self.queued_output_bytes -= output.text.len();
        }
        Some(event)
    }

    fn push(&mut self, event: ControllerEvent, max_output_bytes: usize)
    {
        let ControllerEvent::Output(mut output) = event else {
            self.queue.push_back(event);
            return;
        };
        if output.text.is_empty() {
            return;
        }
        if max_output_bytes == 0 {
            self.dropped_output_bytes += output.text.len() as u64;
            return;
        }
        while self.queued_output_bytes + output.text.len() > max_output_bytes {
            let Some(pos) = self
                .queue
                .iter()
                .position(|queued| matches!(queued, ControllerEvent::Output(_)))
            else {
                break;
            };
            if let Some(ControllerEvent::Output(old)) = self.queue.remove(pos) {
                self.queued_output_bytes -= old.text.len();
                self.dropped_output_bytes += old.text.len() as u64;
            }
        }
        if output.text.len() > max_output_bytes {
            let mut start = output.text.len() - max_output_bytes;
            while !output.text.is_char_boundary(start) {
                start += 1;
            }
            self.dropped_output_bytes += start as u64;
            output.text.drain(..start);
            if output.text.is_empty() {
                return;
            }
        }
        if let Some(ControllerEvent::Output(last)) = self.queue.back_mut()
            && last.stream == output.stream
            && last.text.len() + output.text.len() <= COALESCE_LIMIT
        {
            self.queued_output_bytes += output.text.len();
            last.text.push_str(&output.text);
            return;
        }
        self.queued_output_bytes += output.text.len();
        self.queue.push_back(ControllerEvent::Output(output));
    }
}

pub(super) struct EventSender
{
    shared: Arc<Shared>,
}

impl EventSender
{
    /// Enqueue `event`, returning `false` if the receiver has already been dropped.
    pub(super) fn send(&self, event: ControllerEvent) -> bool
    {
        let mut state = self.shared.lock();
        if state.receiver_dropped {
            return false;
        }
        state.push(event, self.shared.max_output_bytes);
        self.shared.changed.notify_one();
        true
    }
}

impl Clone for EventSender
{
    fn clone(&self) -> Self
    {
        let mut state = self.shared.lock();
        state.senders += 1;
        drop(state);
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl Drop for EventSender
{
    fn drop(&mut self)
    {
        let mut state = self.shared.lock();
        state.senders -= 1;
        if state.senders == 0 {
            self.shared.changed.notify_all();
        }
    }
}

pub(super) struct EventReceiver
{
    shared: Arc<Shared>,
}

impl EventReceiver
{
    pub(super) fn recv(&self) -> Option<ControllerEvent>
    {
        let mut state = self.shared.lock();
        loop {
            if let Some(event) = state.pop_front() {
                return Some(event);
            }
            if state.senders == 0 {
                return None;
            }
            state = self.shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    pub(super) fn recv_timeout(&self, timeout: Duration) -> std::result::Result<ControllerEvent, RecvTimeoutError>
    {
        let deadline = Instant::now() + timeout;
        let mut state = self.shared.lock();
        loop {
            if let Some(event) = state.pop_front() {
                return Ok(event);
            }
            if state.senders == 0 {
                return Err(RecvTimeoutError::Disconnected);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RecvTimeoutError::Timeout);
            }
            state = self
                .shared
                .changed
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    pub(super) fn drain(&self) -> Vec<ControllerEvent>
    {
        let mut state = self.shared.lock();
        let mut events = Vec::with_capacity(state.queue.len());
        while let Some(event) = state.pop_front() {
            events.push(event);
        }
        events
    }

    pub(super) fn dropped_output_bytes(&self) -> u64
    {
        self.shared.lock().dropped_output_bytes
    }
}

impl Drop for EventReceiver
{
    fn drop(&mut self)
    {
        let mut state = self.shared.lock();
        state.receiver_dropped = true;
        state.queue.clear();
        state.queued_output_bytes = 0;
    }
}
