//! Live Tokio scenarios for await-aware `next`, `step`, and `finish` (#1080).
//!
//! Modes (first CLI argument):
//! - `next`: `next` across an `.await` that is guaranteed to yield `Poll::Pending`.
//! - `step`: `step` across a Tokio `oneshot::Receiver::await` that yields `Poll::Pending`.
//! - `work_steal`: forces the suspended task to resume on a different Tokio worker thread.
//! - `concurrent`: four decoy tasks poll and complete the same `async fn` before the target
//!   task wakes.
//! - `finish`: `finish` out of an awaited `async fn` that yields `Poll::Pending` before
//!   returning to its awaiting caller `async fn`.
//! - `cancel`: awaits a `oneshot` that never fires so the debugger can interrupt and verify
//!   continuation-trap cleanup.

#[cfg(target_os = "macos")]
use std::future::Future;
#[cfg(target_os = "macos")]
use std::hint::black_box;
#[cfg(target_os = "macos")]
use std::pin::Pin;
#[cfg(target_os = "macos")]
use std::sync::Arc;
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(target_os = "macos")]
use std::task::{Context, Poll};
#[cfg(target_os = "macos")]
use std::thread::ThreadId;
#[cfg(target_os = "macos")]
use std::time::Duration;

#[cfg(target_os = "macos")]
use tokio::sync::oneshot;

/// Wraps a future and sets `yielded` the first time its poll returns `Poll::Pending`, so
/// drivers never send the wakeup before the task has actually suspended.
#[cfg(target_os = "macos")]
struct TrackPending<F>
{
    inner: F,
    yielded: Arc<AtomicBool>,
}

#[cfg(target_os = "macos")]
impl<F> TrackPending<F>
{
    fn new(inner: F, yielded: Arc<AtomicBool>) -> Self
    {
        Self { inner, yielded }
    }
}

#[cfg(target_os = "macos")]
impl<F: Future + Unpin> Future for TrackPending<F>
{
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output>
    {
        match Pin::new(&mut self.inner).poll(cx) {
            Poll::Pending => {
                self.yielded.store(true, Ordering::Release);
                Poll::Pending
            }
            ready @ Poll::Ready(_) => ready,
        }
    }
}

#[cfg(target_os = "macos")]
async fn wait_until(flag: &AtomicBool)
{
    while !flag.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(1));
        tokio::task::yield_now().await;
    }
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn await_oneshot(tag: u32, yielded: Arc<AtomicBool>, rx: oneshot::Receiver<u32>) -> u32
{
    let prefix = tag * 10; // BREAK: next_before
    let received = TrackPending::new(rx, yielded).await.unwrap_or(0); // BREAK: next_await
    let total = prefix + received; // BREAK: next_after
    black_box(total)
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn step_oneshot(tag: u32, started: Arc<AtomicBool>, rx: oneshot::Receiver<u32>) -> u32
{
    let prefix = tag * 10; // BREAK: step_before
    started.store(true, Ordering::Release);
    let received = rx.await.unwrap_or(0); // BREAK: step_await
    let total = prefix + received; // BREAK: step_after
    black_box(total)
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn steal_task(
    tag: u32,
    first_thread_ready: oneshot::Sender<ThreadId>,
    rx: oneshot::Receiver<u32>,
    resumed_on_other: Arc<AtomicBool>,
) -> u32
{
    let prefix = tag * 10;
    let _ = first_thread_ready.send(std::thread::current().id()); // BREAK: steal_before
    let received = rx.await.unwrap_or(0); // BREAK: steal_await
    resumed_on_other.store(true, Ordering::Release); // BREAK: steal_after
    black_box(prefix + received)
}

/// Awaits [`steal_task`], so `finish` out of it has a caller to stop in on the other thread.
#[cfg(target_os = "macos")]
#[inline(never)]
async fn steal_caller(
    first_thread_ready: oneshot::Sender<ThreadId>,
    rx: oneshot::Receiver<u32>,
    resumed_on_other: Arc<AtomicBool>,
) -> u32
{
    let got = steal_task(3, first_thread_ready, rx, resumed_on_other).await; // BREAK: steal_caller_await
    black_box(got)
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn shared_worker(task_id: u32, yielded: Option<Arc<AtomicBool>>, rx: oneshot::Receiver<u32>) -> u32
{
    let base = task_id * 100; // BREAK: conc_before
    let fut = TrackPending::new(rx, yielded.unwrap_or_else(|| Arc::new(AtomicBool::new(false))));
    let val = fut.await.unwrap_or(0); // BREAK: conc_await
    let result = base + val; // BREAK: conc_after
    black_box(result)
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn inner_awaited(tag: u32, yielded: Arc<AtomicBool>, rx: oneshot::Receiver<u32>) -> u32
{
    let scaled = tag * 10; // BREAK: finish_inner_start
    let val = TrackPending::new(rx, yielded).await.unwrap_or(0); // BREAK: finish_inner_await
    scaled + val
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn outer_awaiter(tag: u32, yielded: Arc<AtomicBool>, rx: oneshot::Receiver<u32>) -> u32
{
    let got = inner_awaited(tag, yielded, rx).await; // BREAK: finish_outer_await
    let final_val = got + 1; // BREAK: finish_outer_after
    black_box(final_val)
}

#[cfg(target_os = "macos")]
#[inline(never)]
async fn never_wakes(rx: oneshot::Receiver<u32>) -> u32
{
    let tag = black_box(1u32); // BREAK: cancel_before
    let val = rx.await.unwrap_or(0); // BREAK: cancel_await
    black_box(tag + val)
}

#[cfg(target_os = "macos")]
async fn run_next()
{
    let yielded = Arc::new(AtomicBool::new(false));
    let (tx, rx) = oneshot::channel();
    let target = tokio::spawn(await_oneshot(7, yielded.clone(), rx));
    wait_until(&yielded).await;
    // Give the coroutine a moment to return `Poll::Pending` and arm the continuation trap.
    std::thread::sleep(Duration::from_millis(10));
    let _ = tx.send(42);
    black_box(target.await.unwrap_or(0));
}

#[cfg(target_os = "macos")]
async fn run_step()
{
    let started = Arc::new(AtomicBool::new(false));
    let (tx, rx) = oneshot::channel();
    let target = tokio::spawn(step_oneshot(7, started.clone(), rx));
    wait_until(&started).await;
    // Give `step_oneshot` time to enter `rx.await` and yield `Poll::Pending`.
    std::thread::sleep(Duration::from_millis(50));
    let _ = tx.send(42);
    black_box(target.await.unwrap_or(0));
}

#[cfg(target_os = "macos")]
async fn run_work_steal()
{
    let (first_tx, first_rx) = oneshot::channel::<ThreadId>();
    let yielded = Arc::new(AtomicBool::new(false));
    let (tx, rx) = oneshot::channel();
    let resumed_on_other = Arc::new(AtomicBool::new(false));
    // Tracked from outside, so `step` finds no fixture code to enter on the `.await` line.
    let task = Box::pin(steal_caller(first_tx, rx, resumed_on_other.clone()));
    let target = tokio::spawn(TrackPending::new(task, yielded.clone()));

    let first_tid = first_rx.await.expect("first thread id");
    wait_until(&yielded).await;
    // Give `steal_task` time to return `Poll::Pending` and release its worker thread.
    std::thread::sleep(Duration::from_millis(10));

    // Occupy `first_tid` until `steal_task` is stolen and polled by the other worker.
    let occupied = Arc::new(AtomicBool::new(false));
    let mut blockers = Vec::new();
    while !occupied.load(Ordering::Acquire) {
        let occupied = occupied.clone();
        let resumed = resumed_on_other.clone();
        blockers.push(tokio::spawn(async move {
            if std::thread::current().id() == first_tid && !occupied.swap(true, Ordering::AcqRel) {
                while !resumed.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            } else {
                tokio::task::yield_now().await;
            }
        }));
        std::thread::sleep(Duration::from_millis(1));
    }
    let _ = tx.send(99);
    let value = target.await.unwrap_or(0);
    for blocker in blockers {
        let _ = blocker.await;
    }
    black_box(value);
}

#[cfg(target_os = "macos")]
async fn run_concurrent()
{
    let yielded = Arc::new(AtomicBool::new(false));
    let (target_tx, target_rx) = oneshot::channel();
    let target = tokio::spawn(shared_worker(1, Some(yielded.clone()), target_rx));

    // Wait until the target task has actually yielded `Poll::Pending` on `target_rx`.
    wait_until(&yielded).await;
    std::thread::sleep(Duration::from_millis(10));

    // Spawn and complete four decoy tasks polling the exact same `async fn` before waking
    // the target task.
    let completed = Arc::new(AtomicUsize::new(0));
    let mut decoys = Vec::new();
    for id in 2..=5 {
        let (tx, rx) = oneshot::channel();
        let done = completed.clone();
        decoys.push(tokio::spawn(async move {
            let handle = tokio::spawn(shared_worker(id, None, rx));
            std::thread::sleep(Duration::from_millis(2));
            let _ = tx.send(id);
            let out = handle.await.unwrap_or(0);
            done.fetch_add(1, Ordering::AcqRel);
            out
        }));
    }
    for decoy in decoys {
        black_box(decoy.await.unwrap_or(0));
    }
    assert_eq!(completed.load(Ordering::Acquire), 4);
    let _ = target_tx.send(42);
    black_box(target.await.unwrap_or(0));
}

#[cfg(target_os = "macos")]
async fn run_finish()
{
    let yielded = Arc::new(AtomicBool::new(false));
    let (tx, rx) = oneshot::channel();
    let target = tokio::spawn(outer_awaiter(4, yielded.clone(), rx));
    wait_until(&yielded).await;
    std::thread::sleep(Duration::from_millis(10));
    let _ = tx.send(5);
    black_box(target.await.unwrap_or(0));
}

#[cfg(target_os = "macos")]
async fn run_cancel()
{
    let (_tx, rx) = oneshot::channel::<u32>();
    let value = tokio::spawn(never_wakes(rx)).await.unwrap_or(0);
    black_box(value);
}

#[cfg(target_os = "macos")]
fn main()
{
    let mode = std::env::args().nth(1).unwrap_or_else(|| "next".to_owned());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .expect("runtime");
    match mode.as_str() {
        "next" => runtime.block_on(run_next()),
        "step" => runtime.block_on(run_step()),
        "work_steal" => runtime.block_on(run_work_steal()),
        "concurrent" => runtime.block_on(run_concurrent()),
        "finish" => runtime.block_on(run_finish()),
        "cancel" => runtime.block_on(run_cancel()),
        other => panic!("unknown mode: {other}"),
    }
}

#[cfg(not(target_os = "macos"))]
fn main() {}
