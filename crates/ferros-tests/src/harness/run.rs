use std::cell::RefCell;
use std::panic::{self, AssertUnwindSafe};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use super::DEFAULT_TIMEOUT;
use super::context::TestContext;
use super::launch::launch_stalled_guidance;
use super::log::EventRing;
use super::tracking::Shared;

thread_local! {
    /// Active harness `Shared` for the current worker thread, so helpers like `DapClient`
    /// that do not take `&TestContext` can still register scratch paths and stderr buffers.
    static ACTIVE_SHARED: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
}

struct ActiveHarnessGuard
{
    previous: Option<Arc<Shared>>,
}

impl ActiveHarnessGuard
{
    fn install(shared: Arc<Shared>) -> Self
    {
        let previous = ACTIVE_SHARED.with(|cell| cell.borrow_mut().replace(shared));
        Self { previous }
    }
}

impl Drop for ActiveHarnessGuard
{
    fn drop(&mut self)
    {
        let previous = self.previous.take();
        ACTIVE_SHARED.with(|cell| {
            *cell.borrow_mut() = previous;
        });
    }
}

/// Registers `path` with the enclosing [`run`] harness for removal on cleanup, if called
/// from inside a harness worker thread. Returns whether it was.
pub(crate) fn register_scratch_if_active(path: PathBuf) -> bool
{
    ACTIVE_SHARED.with(|cell| {
        let active = cell.borrow();
        let Some(shared) = active.as_ref() else {
            return false;
        };
        shared.register_scratch(path);
        true
    })
}

/// Registers a captured stderr buffer with the enclosing [`run`] harness so it is dumped
/// on timeout or failure if not already printed, if called from inside a harness worker
/// thread.
pub(crate) fn register_stderr_if_active(label: &'static str, bytes: Arc<Mutex<Vec<u8>>>, printed: Arc<AtomicBool>)
{
    ACTIVE_SHARED.with(|cell| {
        if let Some(shared) = cell.borrow().as_ref() {
            shared.register_stderr(label, bytes, printed);
        }
    });
}

/// Runs a test body under the [`DEFAULT_TIMEOUT`] deadline.
///
/// See [`run_with_timeout`].
///
/// # Panics
///
/// Panics (failing the test) when the body panics, when the deadline passes, or when a
/// launch hits a permission failure.
pub fn run<F>(body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    run_with_timeout(DEFAULT_TIMEOUT, body);
}

/// Runs a test body on a worker thread with a hard deadline.
///
/// The body receives a [`TestContext`] for launching fixtures. When the body returns, any
/// process it launched that is still alive is killed. When the body panics, its panic is
/// resumed on the calling thread with the original payload, so `#[should_panic]` and the
/// libtest failure message work as usual. When `timeout` passes first, every process launched
/// through this context is killed and the test fails with a message that says it timed out;
/// the worker thread is abandoned. The controller joins output readers and gives process
/// cleanup one shared settle window.
///
/// # Panics
///
/// Panics (failing the test) when the body panics, when the deadline passes, when a launch
/// hits a permission failure, or when the worker thread cannot be spawned.
pub fn run_with_timeout<F>(timeout: Duration, body: F)
where
    F: FnOnce(&TestContext) + Send + 'static,
{
    let (events_tx, events_rx) = mpsc::channel();
    let shared = Arc::new(Shared::default());
    let context = TestContext {
        shared: Arc::clone(&shared),
        events: events_tx.clone(),
    };

    // Name the worker after the test so panic messages point at the right test.
    let name = thread::current().name().unwrap_or("ferros-test").to_owned();
    let log_ring = EventRing::default();
    let worker_ring = log_ring.clone();
    let worker_shared = Arc::clone(&shared);
    let spawned = thread::Builder::new().name(name).spawn(move || {
        let active = ActiveHarnessGuard::install(worker_shared);
        let log_guard = worker_ring.install_default();
        let result = panic::catch_unwind(AssertUnwindSafe(|| body(&context)));
        drop(context);
        drop(log_guard);
        drop(active);
        let _ = events_tx.send(Event::Finished(result));
    });
    if let Err(err) = spawned {
        panic!("ferros-tests: failed to spawn the test worker thread: {err}");
    }

    let started = Instant::now();
    let mut timeout = timeout;
    let outcome = loop {
        match events_rx.recv_timeout(timeout.saturating_sub(started.elapsed())) {
            Ok(Event::Finished(result)) => break Outcome::Finished(result),
            Ok(Event::LaunchStalled) => break Outcome::LaunchStalled,
            Ok(Event::ExpireIn(rest)) => timeout = timeout.min(started.elapsed() + rest),
            Err(RecvTimeoutError::Timeout) => break Outcome::TimedOut,
            Err(RecvTimeoutError::Disconnected) => {
                break Outcome::Finished(Err(Box::new("ferros-tests: the test worker thread vanished")));
            }
        }
    };

    if !matches!(outcome, Outcome::Finished(_)) {
        shared.cancelled.store(true, Ordering::SeqCst);
    }
    let killed = shared.kill_all();
    shared.remove_scratch();
    // Pass the test's name explicitly: `name` was moved into the worker's builder.
    let test_name = thread::current().name().unwrap_or("ferros-test").to_owned();
    for path in shared.traces.save(&test_name, !matches!(outcome, Outcome::Finished(Ok(())))) {
        eprintln!("ferros-tests: saved backend trace {}", path.display());
    }

    match outcome {
        Outcome::Finished(Ok(())) => {}
        Outcome::Finished(Err(payload)) => {
            shared.dump_extra_stderr();
            log_ring.dump_to_stderr();
            panic::resume_unwind(payload);
        }
        Outcome::LaunchStalled => {
            shared.dump_extra_stderr();
            log_ring.dump_to_stderr();
            panic!("{}", launch_stalled_guidance());
        }
        Outcome::TimedOut => {
            shared.dump_extra_stderr();
            log_ring.dump_to_stderr();
            panic!("ferros-tests: test timed out after {timeout:?}; killed its debuggee processes {killed:?}")
        }
    }
}

pub(super) enum Event
{
    Finished(thread::Result<()>),
    LaunchStalled,
    /// The deadline moves to this long from now, unless it is nearer already.
    ExpireIn(Duration),
}

enum Outcome
{
    Finished(thread::Result<()>),
    LaunchStalled,
    TimedOut,
}
