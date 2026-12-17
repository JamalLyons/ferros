//! Tokio tasks with `tokio_unstable` spawn metadata, for the spawn location test (#1079).
//!
//! `build.rs` compiles Tokio from source with `--cfg tokio_unstable` and links this
//! program against it, so every task records where it was spawned. A current-thread
//! runtime spawns `PARKED` tasks at `spawn_parked`, each parked at a oneshot that never
//! fires, then the task spawned at `spawn_running` stops at `task_running`.

use std::hint::black_box;

use tokio::sync::{mpsc, oneshot};

/// How many parked tasks the program spawns.
const PARKED: u32 = 2;

#[inline(never)]
async fn parked(index: u32, ready: mpsc::UnboundedSender<u32>, wake: oneshot::Receiver<u32>) -> u32
{
    let _ = ready.send(index);
    wake.await.unwrap_or(0) + index
}

#[inline(never)]
fn task_running(tag: u32) -> u32
{
    black_box(tag) // BREAK: task_running
}

#[inline(never)]
async fn running(tag: u32) -> u32
{
    task_running(tag)
}

async fn run()
{
    let (ready, mut started) = mpsc::unbounded_channel();
    let mut wakers = Vec::new();
    let mut tasks = Vec::new();
    for index in 0..PARKED {
        let (wake, wait) = oneshot::channel();
        wakers.push(wake);
        tasks.push(tokio::spawn(parked(index, ready.clone(), wait))); // BREAK: spawn_parked
    }
    for _ in 0..PARKED {
        started.recv().await;
    }
    let seen = tokio::spawn(running(7)).await.unwrap_or(0); // BREAK: spawn_running
    for (index, wake) in (0..).zip(wakers) {
        let _ = wake.send(index);
    }
    let mut total = seen;
    for task in tasks {
        total += task.await.unwrap_or(0);
    }
    black_box(total);
}

fn main()
{
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime")
        .block_on(run());
}
