//! Dispatches jobs across Tokio tasks and collects their doubled results.

use std::sync::Arc;
use tokio::sync::{Notify, mpsc};

/// Runs `jobs` concurrently on a Tokio runtime while `idle_workers` background
/// tasks wait on a shared shutdown signal, then returns the sum of doubled results.
pub async fn run_pipeline(jobs: Vec<u64>, idle_workers: usize) -> u64 {
    let shutdown = Arc::new(Notify::new());
    let mut background = Vec::with_capacity(idle_workers);
    for _ in 0..idle_workers {
        let signal = Arc::clone(&shutdown);
        background.push(tokio::spawn(async move {
            signal.notified().await;
        }));
    }

    let (result_tx, mut result_rx) = mpsc::channel::<u64>(32);

    let collector = tokio::spawn(async move {
        let mut total = 0u64;
        while let Some(value) = result_rx.recv().await {
            total += value;
        }
        total
    });

    let mut handles = Vec::with_capacity(jobs.len());
    for job in jobs {
        let tx = result_tx.clone();
        handles.push(tokio::spawn(async move {
            let _ = tx.send(job * 2).await;
        }));
    }

    for handle in handles {
        let _ = handle.await;
    }

    let total = collector.await.expect("collector task panicked");
    shutdown.notify_waiters();
    for handle in background {
        let _ = handle.await;
    }
    total
}

pub fn run_sync(jobs: Vec<u64>, idle_workers: usize) -> u64 {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .expect("build tokio runtime");
    rt.block_on(run_pipeline(jobs, idle_workers))
}
