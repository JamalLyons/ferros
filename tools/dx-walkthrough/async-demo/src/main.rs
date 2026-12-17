//! Standalone Tokio 1.x program for the Phase 4 async debugging DX walkthrough
//! (`tools/dx-walkthrough/CHECKLIST.md`, section 11).
//!
//! Markers (`// BP-ASYNC-*`) mark lines to break on; never hard-code line numbers.

use std::hint::black_box;
use std::sync::Arc;

use tokio::sync::{Notify, mpsc, oneshot};

const PARKED_COUNT: u32 = 2;

#[inline(never)]
async fn parked_leaf(index: u32, wake: oneshot::Receiver<u32>) -> u32
{
    let scaled = index * 10;
    let woken = wake.await.unwrap_or(0); // BP-ASYNC-LEAF
    scaled + woken
}

#[inline(never)]
async fn parked_outer(index: u32, ready: mpsc::UnboundedSender<u32>, wake: oneshot::Receiver<u32>) -> u32
{
    let _ = ready.send(index);
    let value = parked_leaf(index, wake).await; // BP-ASYNC-OUTER
    value + 1
}

#[inline(never)]
fn inspect_point(tag: u32) -> u32
{
    black_box(tag) // BP-ASYNC-RUNNING
}

#[inline(never)]
async fn running_task(tag: u32) -> u32
{
    inspect_point(tag)
}

#[inline(never)]
async fn step_across_await(gate: Arc<Notify>, rx: oneshot::Receiver<u32>) -> u32
{
    let seed = black_box(10_u32); // BP-ASYNC-STEP-BEFORE
    gate.notify_one();
    let received = rx.await.unwrap_or(0); // BP-ASYNC-STEP-AWAIT
    let total = black_box(seed + received); // BP-ASYNC-STEP-AFTER
    total
}

#[inline(never)]
async fn inner_work(input: u32) -> u32
{
    let doubled = black_box(input * 2); // BP-ASYNC-FINISH-IN
    tokio::task::yield_now().await;
    doubled + 1
}

#[inline(never)]
async fn outer_caller(input: u32) -> u32
{
    let result = inner_work(input).await; // BP-ASYNC-FINISH-CALL
    black_box(result) // BP-ASYNC-FINISH-AFTER
}

async fn run()
{
    // 1. Parked tasks + one running task for `tasks`, `task <id>`, `bt --async`, DAP, and TUI.
    let (ready_tx, mut ready_rx) = mpsc::unbounded_channel();
    let mut wakers = Vec::new();
    let mut parked = Vec::new();
    for index in 0..PARKED_COUNT {
        let (wake_tx, wake_rx) = oneshot::channel();
        wakers.push(wake_tx);
        parked.push(tokio::spawn(parked_outer(index, ready_tx.clone(), wake_rx)));
    }
    for _ in 0..PARKED_COUNT {
        let _ = ready_rx.recv().await;
    }
    tokio::task::yield_now().await;

    let seen = tokio::spawn(running_task(7)).await.unwrap_or(0);

    // 2. Await-aware `next` across a pending `.await` (woken by another task).
    let gate = Arc::new(Notify::new());
    let (tx, rx) = oneshot::channel();
    let gate_sender = Arc::clone(&gate);
    let sender = tokio::spawn(async move {
        gate_sender.notified().await;
        tokio::task::yield_now().await;
        let _ = tx.send(42);
    });
    let stepped = tokio::spawn(step_across_await(gate, rx)).await.unwrap_or(0);
    let _ = sender.await;

    // 3. Await-aware `finish` out of an awaited `async fn`.
    let finished = tokio::spawn(outer_caller(5)).await.unwrap_or(0);

    // Wake parked tasks and finish cleanly.
    let mut total = seen + stepped + finished;
    for (index, wake_tx) in (0_u32..).zip(wakers) {
        let _ = wake_tx.send(index);
    }
    for task in parked {
        total += task.await.unwrap_or(0);
    }
    println!("[dx-async-demo] done total={total}");
}

fn main()
{
    let current = std::env::args().nth(1).as_deref() == Some("--current");
    let runtime = if current {
        tokio::runtime::Builder::new_current_thread().build()
    } else {
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).build()
    }
    .expect("build Tokio runtime");
    runtime.block_on(run());
}
