//! Live tasks of a Tokio older than the workspace's (#1408): `Cargo.toml` here builds this
//! with 1.32, which has the single task list Tokio had before 1.35, and `v1_22/` with a task
//! layout older than the oldest Ferros reads. Both are workspaces of their own, since one
//! lockfile cannot hold two 1.x versions of a crate; `crates/ferros-tests/build.rs` builds them.
//!
//! The shape is `async_tokio`'s, with only the Tokio API both versions have: a multi-thread
//! runtime (two workers), a current-thread runtime when the first argument is `current`, or
//! a `LocalSet` when it is `local`. `PARKED` tasks are each suspended in `parked_leaf`,
//! `pending_forever` has been spawned but not polled yet on the current-thread runtime, and
//! `running_task` stops at `task_running`.

#[cfg(target_os = "macos")]
use std::future::Future;
#[cfg(target_os = "macos")]
use std::hint::black_box;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[cfg(target_os = "macos")]
use tokio::sync::{mpsc, oneshot};
#[cfg(target_os = "macos")]
use tokio::task::JoinHandle;

/// How many parked tasks the program spawns.
#[cfg(target_os = "macos")]
const PARKED: u32 = 3;

/// The multi-thread runtime's workers.
#[cfg(target_os = "macos")]
const WORKERS: usize = 2;

/// Whether tasks are spawned on the `LocalSet` instead of the runtime.
#[cfg(target_os = "macos")]
static LOCAL: AtomicBool = AtomicBool::new(false);

/// How many of the multi-thread runtime's workers are parked.
#[cfg(target_os = "macos")]
static PARKED_WORKERS: AtomicUsize = AtomicUsize::new(0);

/// Spawn `future` on the `LocalSet` or the runtime.
#[cfg(target_os = "macos")]
fn spawn<F>(future: F) -> JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    if LOCAL.load(Ordering::Relaxed) {
        tokio::task::spawn_local(future)
    } else {
        tokio::spawn(future)
    }
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn parked_leaf(index: u32, wake: oneshot::Receiver<u32>) -> u32
{
    let scaled = index * 10;
    let woken = wake.await.unwrap_or(0); // BREAK: leaf_await
    scaled + woken
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn parked_outer(index: u32, ready: mpsc::UnboundedSender<u32>, wake: oneshot::Receiver<u32>) -> u32
{
    let _ = ready.send(index);
    let value = parked_leaf(index, wake).await; // BREAK: outer_await
    value + 1
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn pending_forever()
{
    std::future::pending::<()>().await;
}

#[cfg(target_os = "macos")]
#[inline(never)]
fn task_running(tag: u32) -> u32
{
    black_box(tag) // BREAK: task_running
}

#[cfg(target_os = "macos")]
#[inline(never)]
#[expect(clippy::unused_async, reason = "a task's root future: the test reads its coroutine")]
async fn running_task(tag: u32) -> u32
{
    // Spawned, not polled: on a current-thread runtime nothing else polls it until this
    // task yields, so it is still scheduled at the marker.
    let pending = spawn(pending_forever());
    let seen = task_running(tag);
    pending.abort();
    seen
}

#[cfg(target_os = "macos")]
async fn run(multi_thread: bool)
{
    let (ready, mut started) = mpsc::unbounded_channel();
    let mut wakers = Vec::new();
    let mut parked = Vec::new();
    for index in 0..PARKED {
        let (wake, wait) = oneshot::channel();
        wakers.push(wake);
        parked.push(spawn(parked_outer(index, ready.clone(), wait)));
    }
    // A current-thread runtime has polled them all up to their `.await` once this runs.
    for _ in 0..PARKED {
        started.recv().await;
    }
    // A worker can be preempted between a task's `send` and its `.await`: wait until both
    // are parked (these versions have no stable runtime metrics).
    while multi_thread && PARKED_WORKERS.load(Ordering::SeqCst) < WORKERS {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let seen = spawn(running_task(7)).await.unwrap_or(0);
    for (index, wake) in (0..).zip(wakers) {
        let _ = wake.send(index);
    }
    let mut total = seen;
    for task in parked {
        total += task.await.unwrap_or(0);
    }
    black_box(total);
}

#[cfg(target_os = "macos")]
fn main()
{
    let mode = std::env::args().nth(1);
    let multi_thread = !matches!(mode.as_deref(), Some("current" | "local"));
    let runtime = if multi_thread {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKERS)
            .on_thread_park(|| {
                PARKED_WORKERS.fetch_add(1, Ordering::SeqCst);
            })
            .on_thread_unpark(|| {
                PARKED_WORKERS.fetch_sub(1, Ordering::SeqCst);
            })
            .build()
    } else {
        tokio::runtime::Builder::new_current_thread().build()
    }
    .expect("runtime");
    if mode.as_deref() == Some("local") {
        LOCAL.store(true, Ordering::Relaxed);
        tokio::task::LocalSet::new().block_on(&runtime, run(multi_thread));
    } else {
        runtime.block_on(run(multi_thread));
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
