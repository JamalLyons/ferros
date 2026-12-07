use std::time::{Duration, Instant};

#[cfg(doc)]
use super::MockBackend;
use super::memory::write_bytes;
use super::{Inner, MockState, invalid_state};
use crate::backend::{BackendResult, ImageLoadNotifier, LoadedImage, ResumeRequest, StopEvent};
use crate::types::{Address, Registers, ThreadId};

/// A change to the mock process applied when a [`MockStop`] is delivered.
#[derive(Debug, Clone)]
enum Effect
{
    SetPc(ThreadId, Address),
    SetRegisters(ThreadId, Registers),
    AddThread(ThreadId, Registers),
    RemoveThread(ThreadId),
    WriteMemory(Address, Vec<u8>),
    AddImage(LoadedImage),
    SetImageLoadNotifier(Option<ImageLoadNotifier>),
}

/// One scripted stop: the event `wait` returns, plus what changed in the process.
///
/// Effects are applied in the order they were added, at the moment the stop is
/// delivered by `wait` (for simultaneous stops, the effects of the whole group are applied
/// when the first of them is delivered, since the whole process stopped at once). If an
/// effect is impossible (for example it names an unknown thread), `wait` returns
/// [`BackendError::InvalidState`] describing the script error and the stop stays queued.
#[derive(Debug, Clone)]
pub struct MockStop
{
    pub(super) event: StopEvent,
    effects: Vec<Effect>,
    pub(super) expected_resume: Option<ResumeRequest>,
}

impl MockStop
{
    /// A stop that reports `event` and changes nothing else.
    #[must_use]
    pub fn new(event: StopEvent) -> Self
    {
        Self {
            event,
            effects: Vec::new(),
            expected_resume: None,
        }
    }

    /// The event `wait` returns for this stop.
    #[must_use]
    pub fn event(&self) -> &StopEvent
    {
        &self.event
    }

    /// Set `thread`'s pc when the stop is delivered.
    #[must_use]
    pub fn set_pc(mut self, thread: ThreadId, pc: Address) -> Self
    {
        self.effects.push(Effect::SetPc(thread, pc));
        self
    }

    /// Replace `thread`'s registers when the stop is delivered.
    #[must_use]
    pub fn set_registers(mut self, thread: ThreadId, registers: Registers) -> Self
    {
        self.effects.push(Effect::SetRegisters(thread, registers));
        self
    }

    /// Create a new thread (which must not exist yet) when the stop is delivered.
    #[must_use]
    pub fn add_thread(mut self, thread: ThreadId, registers: Registers) -> Self
    {
        self.effects.push(Effect::AddThread(thread, registers));
        self
    }

    /// Remove an existing thread when the stop is delivered.
    #[must_use]
    pub fn remove_thread(mut self, thread: ThreadId) -> Self
    {
        self.effects.push(Effect::RemoveThread(thread));
        self
    }

    /// Overwrite mapped memory when the stop is delivered (the process wrote it).
    #[must_use]
    pub fn write_memory(mut self, address: Address, data: impl Into<Vec<u8>>) -> Self
    {
        self.effects.push(Effect::WriteMemory(address, data.into()));
        self
    }

    /// Add `image` to the mock's loaded image list when the stop is delivered.
    #[must_use]
    pub fn add_image(mut self, image: LoadedImage) -> Self
    {
        self.effects.push(Effect::AddImage(image));
        self
    }

    /// Set the mock's image-load notifier when the stop is delivered.
    #[must_use]
    pub fn set_image_load_notifier(mut self, notifier: Option<ImageLoadNotifier>) -> Self
    {
        self.effects.push(Effect::SetImageLoadNotifier(notifier));
        self
    }

    /// Require the `resume` that leads to this stop to be exactly `request`.
    ///
    /// A different request makes `resume` return [`BackendError::InvalidState`] naming
    /// both requests; the mock stays *Stopped* and the script is unchanged.
    #[must_use]
    pub fn expect_resume(mut self, request: ResumeRequest) -> Self
    {
        self.expected_resume = Some(request);
        self
    }
}

/// What happens just before a counted `resume` checks for pending events.
#[derive(Debug, Clone)]
pub(super) enum Race
{
    /// These stops arrive (see [`MockBackend::stop_before_nth_resume`]).
    Stops(Vec<MockStop>),
    /// A stop arrives and the target dies (see [`MockBackend::die_refusing_nth_resume`]).
    Death(StopEvent, Duration),
}

impl Inner
{
    /// Consume one outstanding interrupt. A queued interrupt (one per call) is taken
    /// before the single default flag. The "script wins" mark is one shot, cleared
    /// once no interrupt remains.
    pub(super) fn take_interrupt(&mut self)
    {
        if self.queued_interrupts > 0 {
            self.queued_interrupts -= 1;
        } else {
            self.interrupt_requested = false;
        }
        if self.queued_interrupts == 0 {
            self.script_beats_interrupt = false;
            self.interrupt_requested = false;
        }
    }

    /// `wait` on a target that died after a refused resume: its terminal event once it is
    /// published, sleeping for it when `timeout` reaches that far; otherwise the timeout
    /// is slept out and nothing is returned. The lock is held while sleeping, which only
    /// delays other handles' inspection.
    pub(super) fn wait_for_death(&mut self, event: StopEvent, due: Instant, timeout: Option<Duration>) -> Option<StopEvent>
    {
        let now = Instant::now();
        let remaining = due.saturating_duration_since(now);
        match timeout {
            Some(timeout) if timeout < remaining => {
                std::thread::sleep(timeout);
                None
            }
            _ => {
                std::thread::sleep(remaining);
                Some(self.deliver(event))
            }
        }
    }

    /// Deliver an event: terminal events end the process, others leave it stopped.
    pub(super) fn deliver(&mut self, event: StopEvent) -> StopEvent
    {
        if event.is_terminal() {
            self.end_process();
        } else {
            self.state = MockState::Stopped;
        }
        event
    }

    /// Apply the effects of `stops` to copies of the threads and memory, then commit.
    pub(super) fn apply_effects(&mut self, stops: &[MockStop]) -> BackendResult<()>
    {
        if stops.iter().all(|stop| stop.effects.is_empty()) {
            return Ok(());
        }
        let mut threads = self.threads.clone();
        let mut memory = self.memory.clone();
        let mut images = self.images.clone();
        let mut notifier = self.image_load_notifier;
        for effect in stops.iter().flat_map(|stop| &stop.effects) {
            let script_error = |what: String| invalid_state(format!("mock script error: {what}"));
            match effect {
                Effect::SetPc(thread, pc) => {
                    threads
                        .get_mut(&thread.0)
                        .ok_or_else(|| script_error(format!("set_pc on unknown thread {}", thread.0)))?
                        .pc = *pc;
                }
                Effect::SetRegisters(thread, registers) => {
                    *threads
                        .get_mut(&thread.0)
                        .ok_or_else(|| script_error(format!("set_registers on unknown thread {}", thread.0)))? =
                        registers.clone();
                }
                Effect::AddThread(thread, registers) => {
                    if threads.insert(thread.0, registers.clone()).is_some() {
                        return Err(script_error(format!("add_thread: thread {} already exists", thread.0)));
                    }
                }
                Effect::RemoveThread(thread) => {
                    threads
                        .remove(&thread.0)
                        .ok_or_else(|| script_error(format!("remove_thread on unknown thread {}", thread.0)))?;
                }
                Effect::WriteMemory(address, data) => {
                    write_bytes(&mut memory, *address, data)
                        .map_err(|error| script_error(format!("write_memory effect: {error}")))?;
                }
                Effect::AddImage(image) => {
                    images.push(image.clone());
                }
                Effect::SetImageLoadNotifier(next) => {
                    notifier = *next;
                }
            }
        }
        self.threads = threads;
        self.memory = memory;
        self.images = images;
        self.image_load_notifier = notifier;
        Ok(())
    }

    pub(super) fn die(&mut self, event: StopEvent)
    {
        assert!(event.is_terminal(), "die: {event:?} is not a terminal event");
        assert_eq!(self.state, MockState::Stopped, "die: the mock is not stopped");
        self.pending.push_back(event);
    }
}
