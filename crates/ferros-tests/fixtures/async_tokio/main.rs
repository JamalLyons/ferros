//! Live Tokio tasks for the async task discovery test (#1077).
//!
//! Runs a multi-thread runtime (two workers), a current-thread runtime when the first
//! argument is `current`, or a `LocalSet` on a current-thread runtime that spawns every
//! task with `spawn_local` when it is `local`; `twins` spawns two more tasks on a
//! current-thread runtime, whose futures share a name (issue #1505). Before the marker, `PARKED` tasks are each suspended in a
//! two-deep chain (`parked_outer` awaits `parked_leaf`, which awaits a oneshot that never
//! fires), `pending_forever` has been spawned from the running task but not polled yet on
//! the current-thread runtime, and `running_task` stops at `task_running` on the thread
//! that polls it.

#[cfg(target_os = "macos")]
use std::future::Future;
#[cfg(target_os = "macos")]
use std::hint::black_box;
#[cfg(target_os = "macos")]
use std::pin::Pin;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
#[cfg(target_os = "macos")]
use std::task::{Context, Poll};

#[cfg(target_os = "macos")]
use tokio::sync::{mpsc, oneshot};
#[cfg(target_os = "macos")]
use tokio::task::JoinHandle;

/// How many parked tasks the program spawns.
#[cfg(target_os = "macos")]
const PARKED: u32 = 3;

/// Whether tasks are spawned on the `LocalSet` instead of the runtime.
#[cfg(target_os = "macos")]
static LOCAL: AtomicBool = AtomicBool::new(false);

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

/// Pending forever, and never wakes its task.
#[cfg(target_os = "macos")]
struct Never;

#[cfg(target_os = "macos")]
impl Future for Never
{
    type Output = ();

    fn poll(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<()>
    {
        Poll::Pending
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
    Never.await;
}

/// Spawn the futures of two functions with one name, laid out differently in their tasks.
#[cfg(target_os = "macos")]
fn spawn_twins()
{
    {
        async fn same(narrow: u8)
        {
            Never.await;
            black_box(&narrow);
        }
        spawn(same(5));
    }
    {
        #[repr(align(64))]
        struct Wide(u8);
        async fn same(wide: Wide)
        {
            Never.await;
            black_box(&wide.0);
        }
        spawn(same(Wide(6)));
    }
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

/// Wait until every worker is idle, so each parked task is suspended at its oneshot: it
/// sends `ready` before it gets there, and its worker can be preempted in between. A
/// current-thread runtime has polled them all once `run` itself runs.
#[cfg(target_os = "macos")]
fn wait_for_parked_workers()
{
    let metrics = tokio::runtime::Handle::current().metrics();
    let workers = metrics.num_workers();
    if workers == 1 {
        return;
    }
    // An odd count means the worker is parked.
    while (0..workers).any(|worker| metrics.worker_park_unpark_count(worker).is_multiple_of(2)) {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[cfg(target_os = "macos")]
async fn run()
{
    let (ready, mut started) = mpsc::unbounded_channel();
    let mut wakers = Vec::new();
    let mut parked = Vec::new();
    for index in 0..PARKED {
        let (wake, wait) = oneshot::channel();
        wakers.push(wake);
        parked.push(spawn(parked_outer(index, ready.clone(), wait)));
    }
    // Every parked task has run up to its `.await` before the running task starts.
    for _ in 0..PARKED {
        started.recv().await;
    }
    wait_for_parked_workers();
    if std::env::args().nth(1).as_deref() == Some("twins") {
        spawn_twins();
    }
    let seen = spawn(running_task(7)).await.unwrap_or(0);
    if std::env::args().nth(1).as_deref() == Some("park") {
        Never.await;
    }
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
    let runtime = match mode.as_deref() {
        Some("current" | "local" | "twins") => tokio::runtime::Builder::new_current_thread().build(),
        _ => tokio::runtime::Builder::new_multi_thread().worker_threads(2).build(),
    }
    .expect("runtime");
    if mode.as_deref() == Some("local") {
        LOCAL.store(true, Ordering::Relaxed);
        tokio::task::LocalSet::new().block_on(&runtime, run());
    } else {
        runtime.block_on(run());
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
