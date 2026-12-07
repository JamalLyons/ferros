//! Bounded event channel for [`Controller`](super::Controller).
//!
//! Non-output events ([`ControllerEvent::Continued`], [`ControllerEvent::Stopped`],
//! [`ControllerEvent::Exited`], [`ControllerEvent::WaitFailed`],
//! [`ControllerEvent::Log`], [`ControllerEvent::BreakpointChanged`], and
//! [`ControllerEvent::OutputDropped`]) are never dropped and keep their relative order.
//! [`ControllerEvent::Output`] is bounded by approximate total queued memory: each
//! queued `Output` event charges [`OUTPUT_EVENT_OVERHEAD`] plus its text length against
//! `max_output_bytes`. When new output would exceed the limit, the oldest queued output
//! is evicted and replaced in-place by a [`ControllerEvent::OutputDropped`] marker (merged
//! with any adjacent marker); a single chunk larger than the limit keeps only its newest
//! suffix with a drop marker ahead of it. Consecutive output chunks from the same stream
//! are coalesced up to [`COALESCE_LIMIT`] bytes, adding only their text length.

use std::collections::VecDeque;
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::ControllerEvent;

/// Maximum size in bytes of a single coalesced [`ControllerEvent::Output`] chunk.
const COALESCE_LIMIT: usize = super::stdio::CHUNK;

/// Fixed per-event memory overhead charged against
/// [`ControllerOptions::max_queued_output_bytes`](super::ControllerOptions::max_queued_output_bytes)
/// for each queued [`ControllerEvent::Output`] event (covering the enum discriminant,
/// `String` header, and allocator metadata).
pub const OUTPUT_EVENT_OVERHEAD: usize = 64;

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
            self.queued_output_bytes -= OUTPUT_EVENT_OVERHEAD + output.text.len();
        }
        Some(event)
    }

    fn record_dropped_back(&mut self, bytes: u64)
    {
        if bytes == 0 {
            return;
        }
        self.dropped_output_bytes += bytes;
        if let Some(ControllerEvent::OutputDropped { bytes: prev }) = self.queue.back_mut() {
            *prev += bytes;
        } else {
            self.queue.push_back(ControllerEvent::OutputDropped { bytes });
        }
    }

    fn evict_output_at(&mut self, pos: usize)
    {
        let Some(ControllerEvent::Output(old)) = self.queue.get(pos) else {
            return;
        };
        let text_len = old.text.len();
        self.queued_output_bytes -= OUTPUT_EVENT_OVERHEAD + text_len;
        let dropped = text_len as u64;
        self.dropped_output_bytes += dropped;

        if pos > 0
            && let Some(ControllerEvent::OutputDropped { bytes }) = self.queue.get_mut(pos - 1)
        {
            *bytes += dropped;
            self.queue.remove(pos);
            if let Some(&ControllerEvent::OutputDropped { bytes: next }) = self.queue.get(pos) {
                if let Some(ControllerEvent::OutputDropped { bytes }) = self.queue.get_mut(pos - 1) {
                    *bytes += next;
                }
                self.queue.remove(pos);
            }
        } else if let Some(ControllerEvent::OutputDropped { bytes }) = self.queue.get_mut(pos + 1) {
            *bytes += dropped;
            self.queue.remove(pos);
        } else if let Some(slot) = self.queue.get_mut(pos) {
            *slot = ControllerEvent::OutputDropped { bytes: dropped };
        }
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
        if max_output_bytes <= OUTPUT_EVENT_OVERHEAD {
            self.record_dropped_back(output.text.len() as u64);
            return;
        }
        // Coalescing onto the back event adds no per-event overhead.
        if let Some(ControllerEvent::Output(last)) = self.queue.back()
            && last.stream == output.stream
            && last.text.len() + output.text.len() <= COALESCE_LIMIT
            && self.queued_output_bytes + output.text.len() <= max_output_bytes
        {
            if let Some(ControllerEvent::Output(last)) = self.queue.back_mut() {
                self.queued_output_bytes += output.text.len();
                last.text.push_str(&output.text);
            }
            return;
        }
        let needed = OUTPUT_EVENT_OVERHEAD + output.text.len();
        while self.queued_output_bytes + needed > max_output_bytes {
            let Some(pos) = self
                .queue
                .iter()
                .position(|queued| matches!(queued, ControllerEvent::Output(_)))
            else {
                break;
            };
            self.evict_output_at(pos);
        }
        let max_text = max_output_bytes - OUTPUT_EVENT_OVERHEAD;
        if output.text.len() > max_text {
            let mut start = output.text.len() - max_text;
            while !output.text.is_char_boundary(start) {
                start += 1;
            }
            self.record_dropped_back(start as u64);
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
        self.queued_output_bytes += OUTPUT_EVENT_OVERHEAD + output.text.len();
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
        let Some(deadline) = Instant::now().checked_add(timeout) else {
            return self.recv().ok_or(RecvTimeoutError::Disconnected);
        };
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

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn recv_timeout_max_duration_does_not_panic()
    {
        let (tx, rx) = channel(1024);
        drop(tx);
        assert!(matches!(rx.recv_timeout(Duration::MAX), Err(RecvTimeoutError::Disconnected)));
    }
}
