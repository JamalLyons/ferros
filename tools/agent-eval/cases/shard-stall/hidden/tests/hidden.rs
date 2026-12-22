use std::sync::mpsc;
use std::time::Duration;

use shard_stall::catalog::{CURRENT_FORMAT, Catalog};
use shard_stall::{Totals, run_sync};

fn run_with_timeout(shards: u32, listeners: usize) -> Totals {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(run_sync(shards, listeners));
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("compaction hung (timed out after 10s)")
}

#[test]
fn every_shard_is_compacted() {
    assert_eq!(run_with_timeout(64, 40), Totals { shards: 64, rows: 5441, dropped: 1154 });
}

#[test]
fn several_old_shards_are_compacted() {
    assert_eq!(run_with_timeout(400, 3).shards, 400);
}

#[test]
fn old_shards_are_migrated() {
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).build().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        runtime.block_on(async {
            let catalog = std::sync::Arc::new(Catalog::load(64));
            shard_stall::compact::compact(std::sync::Arc::clone(&catalog), 57).await;
            let format = catalog.snapshot().await[&57].format;
            let _ = tx.send(format);
        });
    });
    assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(CURRENT_FORMAT));
}
