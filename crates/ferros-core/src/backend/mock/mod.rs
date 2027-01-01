//! # An in-memory [`Backend`] for testing engine code
//!
//! [`MockBackend`] pretends to be one debugged process: it has a memory map, threads
//! with registers, loaded images, and a *script* of the stops the "process" will make.
//! It follows the state machine and error contract documented on [`Backend`] strictly
//! (the one deliberate difference is that `wait` never blocks, see below),
//! so engine code (breakpoints, stepping) can be unit-tested on any machine without a
//! real process.
//!
//! The module exists in this crate's own tests and, for other crates, behind the
//! `test-util` feature of `ferros-core`.
//!
//! ## How the script works
//!
//! The test enqueues [`MockStop`] values with [`MockBackend::script`]. Each one is one
//! stop: a [`StopEvent`] plus optional side effects (move a thread's pc, replace its
//! registers, add or remove a thread, change memory) that are applied at the moment the
//! stop is delivered. Every `resume` followed by `wait` consumes the next script entry,
//! whatever the [`ResumeRequest`] asked for: the mock does not execute instructions.
//! To check that the engine asked for the right resume, give the stop an expectation with
//! [`MockStop::expect_resume`]; a different request makes `resume` fail.
//!
//! [`MockBackend::script_simultaneous`] enqueues several stops that happen at once (for
//! example two threads hitting breakpoints): the first `wait` returns the first event and
//! the following `wait` calls return the others, as the contract describes.
//!
//! When the target is running and the script is empty, `wait(Some(_))` returns
//! `Ok(None)` immediately (it never sleeps, so tests stay fast) and `wait(None)` returns
//! [`BackendError::InvalidState`] (a real backend would block forever; the mock refuses
//! rather than hang the test). The one exception is a target that dies after a refused
//! resume ([`MockBackend::die_refusing_nth_resume`]): its terminal event comes after a
//! real delay, and `wait` sleeps for it ([`MockBackend::publish_death`] ends the delay).
//!
//! ## Inspecting the mock afterwards
//!
//! `MockBackend` is a cheap handle: [`Clone`] gives a second handle to the *same* mock.
//! A test keeps one clone and hands the other to the engine (as a `Box<dyn Backend>` or a
//! generic `B: Backend`), then inspects the recorded calls, memory and registers through
//! its own clone. Inspection helpers ([`MockBackend::calls`], [`MockBackend::peek_memory`],
//! [`MockBackend::peek_registers`], [`MockBackend::state`], ...) never record a call.
//!
//! ## Example
//!
//! ```ignore
//! use ferros_core::backend::mock::{MockBackend, MockCall, MockStop, arm64_registers};
//! use ferros_core::backend::{Backend, LaunchSpec, ResumeRequest, StopEvent};
//! use ferros_core::types::{Address, ThreadId};
//!
//! let thread = ThreadId::new(1);
//! let mock = MockBackend::new()
//!     .with_thread(thread, arm64_registers())
//!     .with_region(Address::new(0x1000), "r-x", vec![0; 16]);
//! mock.script(MockStop::new(StopEvent::Exited { code: 0 }).expect_resume(ResumeRequest::continue_all()));
//!
//! let mut backend: Box<dyn Backend> = Box::new(mock.clone());
//! backend.launch(&LaunchSpec::new("/bin/prog")).unwrap();
//! backend.resume(&ResumeRequest::continue_all()).unwrap();
//! assert_eq!(backend.wait(None).unwrap(), Some(StopEvent::Exited { code: 0 }));
//!
//! assert_eq!(mock.calls().len(), 3);
//! assert!(matches!(mock.calls()[0], MockCall::Launch(_)));
//! ```

mod backend;
mod calls;
mod memory;
mod script;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

pub use self::calls::{MockCall, MockCallKind};
use self::memory::{Region, read_bytes};
pub use self::script::MockStop;
use self::script::Race;
#[cfg(doc)]
use super::{Backend, ResumeRequest};
use super::{BackendError, BackendResult, ImageLoadNotifier, LoadedImage, StopEvent};
use crate::arch::Arch;
#[cfg(doc)]
use crate::arch::Arm64;
use crate::types::{Address, Architecture, ProcessId, Registers, ThreadId};

/// Arm64 register set with every register zero and the 31 general registers (x0-x30)
/// present, ready to pass to [`MockBackend::with_thread`].
#[must_use]
pub fn arm64_registers() -> Registers
{
    let mut registers = Registers::new().with_arch(Architecture::Arm64);
    registers.general = vec![0; 31];
    registers
}

/// Which state of the [`Backend`] state machine the mock is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MockState
{
    /// No process: before `launch`/`attach`, or after `kill`, `detach` or a terminal event.
    NoProcess,
    /// The process exists and is stopped.
    Stopped,
    /// The process has been resumed and has not reported a stop yet.
    Running,
}

/// A [`Registers`] value that can be compared with `==`.
///
/// [`Registers`] does not implement [`PartialEq`], so [`MockCall::WriteRegisters`] stores
/// it in this wrapper. Two values are equal when every register, the floating-point state
/// and the architecture are equal.
#[derive(Debug, Clone)]
pub struct MockRegisters(pub Registers);

impl PartialEq for MockRegisters
{
    fn eq(&self, other: &Self) -> bool
    {
        let (a, b) = (&self.0, &other.0);
        a.pc == b.pc
            && a.sp == b.sp
            && a.fp == b.fp
            && a.general == b.general
            && a.status == b.status
            && a.vector == b.vector
            && a.floating == b.floating
            && a.architecture() == b.architecture()
    }
}

impl Eq for MockRegisters {}

impl From<Registers> for MockRegisters
{
    fn from(registers: Registers) -> Self
    {
        Self(registers)
    }
}

#[derive(Debug)]
struct Inner
{
    state: MockState,
    pid: ProcessId,
    architecture: Architecture,
    /// The configured `arch()`, from [`MockBackend::with_arch`]; `None` means the
    /// default for `architecture`.
    arch: Option<Arc<dyn Arch>>,
    threads: BTreeMap<u64, Registers>,
    /// Names from [`MockBackend::with_thread_name`]; a thread without one is unnamed.
    thread_names: BTreeMap<u64, String>,
    memory: BTreeMap<u64, Region>,
    images: Vec<LoadedImage>,
    /// Where the mock dynamic loader reports image loads, if configured.
    image_load_notifier: Option<ImageLoadNotifier>,
    /// One entry per future resume; each entry is one or more simultaneous stops.
    script: VecDeque<Vec<MockStop>>,
    /// Events of the last stop not yet returned by `wait`.
    pending: VecDeque<StopEvent>,
    /// Stops that arrive while the target is stopped, just before the `resume` this many
    /// resumes from now (one-based) checks for pending events; one race per refused
    /// resume, counted down in queue order.
    racing: VecDeque<(usize, Race)>,
    /// The terminal event of a target that died after a refused resume, and when it is
    /// published (see [`MockBackend::die_refusing_nth_resume`]).
    dying: Option<(StopEvent, Instant)>,
    interrupt_requested: bool,
    /// Stops queued by [`MockBackend::queue_each_interrupt`], one per `interrupt` call.
    queued_interrupts: usize,
    /// Each `interrupt` while running queues its own stop. See
    /// [`MockBackend::queue_each_interrupt`].
    queue_each_interrupt: bool,
    /// `interrupt` while running queues nothing. See [`MockBackend::drop_interrupts`].
    drop_interrupts: bool,
    /// The next scripted stop wins over an interrupt. See
    /// [`MockBackend::script_wins_over_interrupt`].
    script_beats_interrupt: bool,
    /// Running `wait`s that return nothing and leave the script queued. See
    /// [`MockBackend::hold_scripted_stops`].
    holds: usize,
    /// Hardware watchpoint slots, and as many hardware breakpoint slots.
    debug_slots: usize,
    calls: Vec<MockCall>,
    failures: VecDeque<(MockCallKind, usize, BackendError)>,
    /// What to run before the next `wait` or `interrupt` (see
    /// [`MockBackend::before_next_wait`]).
    before_wait: Option<Hook>,
    before_interrupt: Option<Hook>,
}

/// Something a test does in the middle of the engine's work.
struct Hook(Box<dyn FnOnce() + Send>);

impl std::fmt::Debug for Hook
{
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
    {
        f.write_str("Hook")
    }
}

/// In-memory, scripted implementation of [`Backend`]. See the [module documentation](self).
///
/// Cloning gives another handle to the same mock (shared state), so a test can keep one
/// handle for assertions while the engine owns the other.
#[derive(Debug, Clone)]
pub struct MockBackend
{
    inner: Arc<Mutex<Inner>>,
}

impl Default for MockBackend
{
    fn default() -> Self
    {
        Self::new()
    }
}

fn invalid_state(message: impl Into<String>) -> BackendError
{
    BackendError::InvalidState(message.into())
}

fn unknown_thread(thread: ThreadId) -> BackendError
{
    BackendError::NotFound(format!("thread {thread} does not exist"))
}

impl Inner
{
    /// Record `call`, then fail if an injected failure matches its kind.
    fn begin(&mut self, call: MockCall) -> BackendResult<()>
    {
        let kind = call.kind();
        self.calls.push(call);
        if let Some(index) = self.failures.iter().position(|(k, _, _)| *k == kind) {
            let remaining = &mut self.failures[index].1;
            *remaining -= 1;
            if *remaining == 0 {
                let (_, _, error) = self.failures.remove(index).expect("queued failure");
                return Err(error);
            }
        }
        Ok(())
    }

    fn require_stopped(&self, call: &str) -> BackendResult<()>
    {
        match self.state {
            MockState::Stopped => Ok(()),
            MockState::NoProcess => Err(invalid_state(format!("{call}: no process"))),
            MockState::Running => Err(invalid_state(format!("{call}: the target is running"))),
        }
    }

    /// The slots `call` may use, if the target is stopped and `wanted` fit.
    fn debug_slots(&self, call: &str, wanted: usize) -> BackendResult<usize>
    {
        self.require_stopped(call)?;
        if wanted > self.debug_slots {
            return Err(BackendError::Unsupported(format!(
                "{call}: {wanted} do not fit in {} slots",
                self.debug_slots
            )));
        }
        Ok(self.debug_slots)
    }

    fn require_process(&self, call: &str) -> BackendResult<()>
    {
        if self.state == MockState::NoProcess {
            Err(invalid_state(format!("{call}: no process")))
        } else {
            Ok(())
        }
    }

    fn end_process(&mut self)
    {
        self.state = MockState::NoProcess;
        self.pending.clear();
        self.racing.clear();
        self.dying = None;
        self.interrupt_requested = false;
        self.queued_interrupts = 0;
        self.script_beats_interrupt = false;
    }
}

impl MockBackend
{
    /// An arm64 mock with pid 1, no threads, no memory, no images and an empty script.
    #[must_use]
    pub fn new() -> Self
    {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                state: MockState::NoProcess,
                pid: ProcessId::new(1),
                architecture: Architecture::Arm64,
                arch: None,
                threads: BTreeMap::new(),
                thread_names: BTreeMap::new(),
                memory: BTreeMap::new(),
                images: Vec::new(),
                image_load_notifier: None,
                script: VecDeque::new(),
                pending: VecDeque::new(),
                racing: VecDeque::new(),
                dying: None,
                interrupt_requested: false,
                queued_interrupts: 0,
                queue_each_interrupt: false,
                drop_interrupts: false,
                script_beats_interrupt: false,
                holds: 0,
                debug_slots: 0,
                calls: Vec::new(),
                failures: VecDeque::new(),
                before_wait: None,
                before_interrupt: None,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner>
    {
        // A panic in another test thread must not hide this mock's state.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Pid returned by `launch` (default 1). `attach(pid)` replaces it with `pid`.
    #[must_use]
    pub fn with_pid(self, pid: ProcessId) -> Self
    {
        self.lock().pid = pid;
        self
    }

    /// Architecture reported by `architecture()` (default [`Architecture::Arm64`]).
    /// `write_registers` rejects registers of any other architecture.
    #[must_use]
    pub fn with_architecture(self, architecture: Architecture) -> Self
    {
        {
            let mut inner = self.lock();
            inner.architecture = architecture;
            inner.arch = None;
        }
        self
    }

    /// Architecture knowledge returned by `arch()`, as a platform backend configures it
    /// for its target (default: [`Arm64::new`] for arm64, an error otherwise). Also sets
    /// `architecture()` to `arch.architecture()`.
    #[must_use]
    pub fn with_arch(self, arch: impl Arch + 'static) -> Self
    {
        {
            let mut inner = self.lock();
            inner.architecture = arch.architecture();
            inner.arch = Some(Arc::new(arch));
        }
        self
    }

    /// Add a thread with its initial registers (replacing an existing thread of that id).
    #[must_use]
    pub fn with_thread(self, thread: ThreadId, registers: Registers) -> Self
    {
        self.lock().threads.insert(thread.raw(), registers);
        self
    }

    /// Give the target `slots` hardware watchpoints and as many hardware breakpoints
    /// (default: none). Programming them has no effect of its own: script the stops. These
    /// calls are not recorded.
    #[must_use]
    pub fn with_debug_slots(self, slots: usize) -> Self
    {
        self.lock().debug_slots = slots;
        self
    }

    /// Name `thread`, as `thread_name` reports it while the thread exists (default: unnamed).
    #[must_use]
    pub fn with_thread_name(self, thread: ThreadId, name: impl Into<String>) -> Self
    {
        self.lock().thread_names.insert(thread.raw(), name.into());
        self
    }

    /// Map `bytes` at `start` with `permissions` (such as `"r-x"`).
    ///
    /// Adjacent regions may touch; reads and writes then cross between them.
    ///
    /// # Panics
    ///
    /// If `bytes` is empty, the region would extend past the end of the address space,
    /// or it overlaps a region already mapped: these are mistakes in the test setup.
    #[must_use]
    pub fn with_region(self, start: Address, permissions: &str, bytes: impl Into<Vec<u8>>) -> Self
    {
        let bytes = bytes.into();
        let start_value = start.value();
        assert!(!bytes.is_empty(), "mock region at {start_value:#x} is empty");
        let end = start_value
            .checked_add(bytes.len() as u64)
            .unwrap_or_else(|| panic!("mock region at {start_value:#x} overflows the address space"));
        memory::insert_region(&mut self.lock().memory, start_value, end, permissions, bytes);
        self
    }

    /// Add a loaded image reported by `images()`.
    #[must_use]
    pub fn with_image(self, image: LoadedImage) -> Self
    {
        self.lock().images.push(image);
        self
    }

    /// Replace the live loader image list (for load/unload and relocation tests).
    pub fn set_images(&self, images: Vec<LoadedImage>)
    {
        self.lock().images = images;
    }

    /// Configure the mock dynamic loader's image-load notifier site.
    #[must_use]
    pub fn with_image_load_notifier(self, notifier: ImageLoadNotifier) -> Self
    {
        self.lock().image_load_notifier = Some(notifier);
        self
    }

    /// Replace the mock dynamic loader's image-load notifier site.
    pub fn set_image_load_notifier(&self, notifier: Option<ImageLoadNotifier>)
    {
        self.lock().image_load_notifier = notifier;
    }

    /// Remove the region mapped at `start`.
    ///
    /// # Panics
    /// If no region starts at `start`: a mistake in the test setup.
    pub fn unmap_region(&self, start: Address)
    {
        memory::unmap_region(&mut self.lock().memory, start);
    }

    /// Overwrite bytes already mapped at `address`.
    ///
    /// # Panics
    ///
    /// If any byte is unmapped: a mistake in the test setup.
    pub fn overwrite_memory(&self, address: Address, data: &[u8])
    {
        memory::overwrite_memory(&mut self.lock().memory, address, data);
    }

    /// Enqueue one stop, delivered by the `wait` after a future `resume`.
    pub fn script(&self, stop: MockStop)
    {
        self.lock().script.push_back(vec![stop]);
    }

    /// Enqueue several stops that happen at once after one future `resume`.
    ///
    /// The first `wait` returns the first event; subsequent `wait` calls return the others
    /// in order, and `resume` is refused until all are drained. Every stop's
    /// [`expect_resume`](MockStop::expect_resume), if set, must match that resume. Put a
    /// terminal event last: once delivered, the process is gone and the rest are dropped.
    /// An empty group is ignored.
    pub fn script_simultaneous(&self, stops: impl IntoIterator<Item = MockStop>)
    {
        let stops: Vec<MockStop> = stops.into_iter().collect();
        if !stops.is_empty() {
            self.lock().script.push_back(stops);
        }
    }

    /// Make the next `count` [`Backend::wait`] calls while running return `Ok(None)`
    /// and leave the script queued.
    ///
    /// `wait(None)` in that window returns [`BackendError::InvalidState`] rather than
    /// blocking. The count is not cleared when the process ends.
    pub fn hold_scripted_stops(&self, count: usize)
    {
        self.lock().holds = count;
    }

    /// Run `hook` on the engine's thread when it next calls [`Backend::wait`], before the
    /// mock does anything for that call. It can script a stop, send a request or block, so a
    /// test fixes the order of two things that race instead of waiting for it. Used once; a
    /// second hook replaces one that has not run.
    pub fn before_next_wait(&self, hook: impl FnOnce() + Send + 'static)
    {
        self.lock().before_wait = Some(Hook(Box::new(hook)));
    }

    /// [`before_next_wait`](Self::before_next_wait), for [`Backend::interrupt`].
    pub fn before_next_interrupt(&self, hook: impl FnOnce() + Send + 'static)
    {
        self.lock().before_interrupt = Some(Hook(Box::new(hook)));
    }

    /// Each [`Backend::interrupt`] while running queues its own
    /// [`StopEvent::Interrupted`], delivered by later `wait` calls one at a time.
    ///
    /// The default interrupt is one flag: a second call before `wait` does not queue
    /// another stop. This opts into a non-conforming backend whose interrupt is not
    /// idempotent before `wait`, to test callers that guard against one. A scripted stop marked with [`script_wins_over_interrupt`](Self::script_wins_over_interrupt)
    /// still wins over one queued interrupt.
    pub fn queue_each_interrupt(&self)
    {
        self.lock().queue_each_interrupt = true;
    }

    /// [`Backend::interrupt`] while running succeeds and records the call, but queues
    /// no stop. Later `wait` calls see whatever the script already had.
    pub fn drop_interrupts(&self)
    {
        self.lock().drop_interrupts = true;
    }

    /// Hold the next scripted stop until [`Backend::interrupt`] is called, then deliver
    /// that stop from the interrupt's `wait` instead of [`StopEvent::Interrupted`].
    ///
    /// This models a stop that won the race against an interrupt. Until the interrupt, a
    /// `wait` with a timeout returns `Ok(None)` and leaves the script queued, so a
    /// controller's wait slices do not take the stop early. One shot: the interrupt's
    /// `wait` consumes the stop, or reports [`StopEvent::Interrupted`] when the script is
    /// empty. An interrupt that was not marked this way still jumps ahead of the script.
    pub fn script_wins_over_interrupt(&self)
    {
        self.lock().script_beats_interrupt = true;
    }

    /// Simulate the process dying on its own (for example killed from outside) while it
    /// is *Stopped*: `event` is queued as a pending terminal event, as the contract
    /// requires of a real backend. The next `wait` returns it and the mock goes to
    /// *NoProcess*; until then `resume` is refused.
    ///
    /// # Panics
    ///
    /// If `event` is not terminal or the mock is not *Stopped* (to script a death while
    /// running, enqueue a terminal [`MockStop`] instead).
    pub fn die(&self, event: StopEvent)
    {
        self.lock().die(event);
    }

    /// Simulate stops that arrive while the target is *Stopped*, after the engine's last
    /// drain and just before the next `resume` checks for pending events: that `resume`
    /// applies their effects, queues their events as pending, and is refused with
    /// [`BackendError::StopPending`] (the macOS backend's refusal for the same race). The
    /// following `wait` calls return the events. Each call races one future resume; an
    /// empty group is ignored. A resume that fails earlier (an injected failure, no
    /// process, running) does not count.
    pub fn stop_before_next_resume(&self, stops: impl IntoIterator<Item = MockStop>)
    {
        self.stop_before_nth_resume(1, stops);
    }

    /// As [`stop_before_next_resume`](Self::stop_before_next_resume), for the `nth`
    /// counted resume (one-based) after earlier races have fired, so an internal resume
    /// in the middle of an engine operation can be raced.
    ///
    /// # Panics
    ///
    /// Panics if `nth` is zero.
    pub fn stop_before_nth_resume(&self, nth: usize, stops: impl IntoIterator<Item = MockStop>)
    {
        assert!(nth > 0, "resume index must be one-based");
        let stops: Vec<MockStop> = stops.into_iter().collect();
        if !stops.is_empty() {
            self.lock().racing.push_back((nth, Race::Stops(stops)));
        }
    }

    /// Simulate a target that dies right after a stop refused one of its resumes: the
    /// `nth` counted resume (one-based, counted with the races of
    /// [`stop_before_nth_resume`](Self::stop_before_nth_resume)) is refused with
    /// [`BackendError::StopPending`], and the target dies before the engine takes that
    /// stop. As the macOS backend does for a dead task, the stop itself is dropped, and the
    /// terminal `event` is published `delay` after the refusal (`Duration::ZERO` makes it
    /// available to the next `wait`).
    ///
    /// From the refusal on the mock stays *Stopped* until `wait` returns `event`: every
    /// `write_memory` fails with [`BackendError::NotFound`] (the task is gone) and every
    /// `resume` with [`BackendError::InvalidState`] (death pending, as on macOS). A `wait`
    /// before `event` is due sleeps its timeout out and returns `Ok(None)`, or sleeps until
    /// the event is due when the timeout reaches that far (`wait(None)` always does). This
    /// is the only case in which the mock sleeps. `kill` ends the process as usual.
    ///
    /// # Panics
    ///
    /// If `nth` is zero or `event` is not terminal.
    pub fn die_refusing_nth_resume(&self, nth: usize, event: StopEvent, delay: Duration)
    {
        assert!(nth > 0, "resume index must be one-based");
        assert!(
            event.is_terminal(),
            "die_refusing_nth_resume: {event:?} is not a terminal event"
        );
        self.lock().racing.push_back((nth, Race::Death(event, delay)));
    }

    /// Publish the terminal event of a target that died after a refused resume (see
    /// [`die_refusing_nth_resume`](Self::die_refusing_nth_resume)) now, whatever is left of
    /// its delay, so a test can give it a long delay without waiting for it.
    ///
    /// # Panics
    ///
    /// If no such death is pending: the resume was not refused yet, or `wait` already
    /// returned the event.
    pub fn publish_death(&self)
    {
        let mut inner = self.lock();
        let Some((_, due)) = inner.dying.as_mut() else {
            drop(inner);
            panic!("publish_death: no death is pending")
        };
        *due = Instant::now();
    }

    /// Make the next call of `kind` fail with `error`, after it is recorded and before
    /// anything else happens (the state does not change, except `DetachCleanup` on
    /// `Detach` and `KillCleanup` on `Kill`, which end the process). Several failures can be queued;
    /// each is used once.
    pub fn fail_next(&self, kind: MockCallKind, error: BackendError)
    {
        self.fail_on_nth(kind, 1, error);
    }

    /// Fail the `nth` matching call after earlier same-kind injections have fired
    /// (one-based).
    /// Failures of the same kind are processed in queue order: later countdowns begin
    /// only after earlier failures have fired. Calls of other kinds do not count.
    ///
    /// # Panics
    ///
    /// Panics if `nth` is zero.
    pub fn fail_on_nth(&self, kind: MockCallKind, nth: usize, error: BackendError)
    {
        assert!(nth > 0, "failure index must be one-based");
        self.lock().failures.push_back((kind, nth, error));
    }

    /// Forget every injected failure that has not fired yet.
    pub fn clear_failures(&self)
    {
        self.lock().failures.clear();
    }

    /// Every recorded call so far, oldest first.
    #[must_use]
    pub fn calls(&self) -> Vec<MockCall>
    {
        self.lock().calls.clone()
    }

    /// Return the recorded calls and clear the log.
    #[must_use]
    pub fn take_calls(&self) -> Vec<MockCall>
    {
        std::mem::take(&mut self.lock().calls)
    }

    /// Current state of the state machine.
    #[must_use]
    pub fn state(&self) -> MockState
    {
        self.lock().state
    }

    /// Number of scripted stops not yet delivered (simultaneous stops count one each),
    /// excluding events already pending from the last stop.
    #[must_use]
    pub fn script_len(&self) -> usize
    {
        self.lock().script.iter().map(Vec::len).sum()
    }

    /// Number of events of the last stop that `wait` has not returned yet.
    #[must_use]
    pub fn pending_len(&self) -> usize
    {
        self.lock().pending.len()
    }

    /// Read memory directly, in any state, without recording a call.
    ///
    /// # Errors
    ///
    /// [`BackendError::NotFound`] if any byte of the range is unmapped.
    pub fn peek_memory(&self, address: Address, len: usize) -> BackendResult<Vec<u8>>
    {
        read_bytes(&self.lock().memory, address, len)
    }

    /// A thread's registers, in any state, without recording a call; `None` for an
    /// unknown thread.
    #[must_use]
    pub fn peek_registers(&self, thread: ThreadId) -> Option<Registers>
    {
        self.lock().threads.get(&thread.raw()).cloned()
    }

    /// Thread ids in ascending order, in any state, without recording a call.
    #[must_use]
    pub fn peek_threads(&self) -> Vec<ThreadId>
    {
        self.lock().threads.keys().copied().map(ThreadId::new).collect()
    }
}
