//! Compacts one shard: merges its segments and drops duplicate and expired rows.

use std::collections::BTreeSet;
use std::sync::Arc;

use crate::catalog::Catalog;
use crate::{migrate, segments};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    pub rows: u64,
    pub dropped: u64,
}

pub async fn compact(catalog: Arc<Catalog>, id: u32) -> Outcome {
    let shards = catalog.snapshot().await;
    let shard = &shards[&id];
    if migrate::needed(shard) {
        migrate::migrate(&catalog, id, shard).await;
    }

    let mut kept = BTreeSet::new();
    let mut read = 0u64;
    for segment in &shard.segments {
        for key in segments::read(*segment).await {
            read += 1;
            if key >= shard.horizon {
                kept.insert(key);
            }
        }
    }
    let rows = kept.len() as u64;
    Outcome { rows, dropped: read - rows }
}
