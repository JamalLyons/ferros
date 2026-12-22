//! Compacts the shards of a store concurrently, one Tokio task per shard.

pub mod catalog;
pub mod compact;
pub mod listener;
pub mod migrate;
pub mod segments;

use std::sync::Arc;

use catalog::Catalog;
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Totals {
    pub shards: usize,
    pub rows: u64,
    pub dropped: u64,
}

/// Compacts every shard while `listeners` idle tasks wait for shutdown.
pub async fn compact_store(shards: u32, listeners: usize) -> Totals {
    let catalog = Arc::new(Catalog::load(shards));
    let (stop, stopped) = watch::channel(false);
    let idle: Vec<_> =
        (0..listeners).map(|_| tokio::spawn(listener::listen(stopped.clone()))).collect();

    let running: Vec<_> =
        (0..shards).map(|id| tokio::spawn(compact::compact(Arc::clone(&catalog), id))).collect();

    let mut totals = Totals { shards: 0, rows: 0, dropped: 0 };
    for task in running {
        let outcome = task.await.expect("compaction panicked");
        totals.shards += 1;
        totals.rows += outcome.rows;
        totals.dropped += outcome.dropped;
    }

    let _ = stop.send(true);
    for task in idle {
        let _ = task.await;
    }
    totals
}

pub fn run_sync(shards: u32, listeners: usize) -> Totals {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .build()
        .expect("build tokio runtime")
        .block_on(compact_store(shards, listeners))
}
