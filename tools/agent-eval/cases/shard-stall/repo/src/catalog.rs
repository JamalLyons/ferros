//! The shard catalog: which format each shard is in and which segments it has.

use std::collections::HashMap;

use tokio::sync::{RwLock, RwLockReadGuard};

/// The segment format this build writes.
pub const CURRENT_FORMAT: u32 = 7;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shard {
    pub format: u32,
    pub segments: Vec<u32>,
    /// Rows with a key below this are expired.
    pub horizon: u64,
}

#[derive(Debug)]
pub struct Catalog {
    shards: RwLock<HashMap<u32, Shard>>,
}

impl Catalog {
    pub fn load(count: u32) -> Self {
        let shards = (0..count)
            .map(|id| {
                let written = 1_700 + (id * 37) % 211;
                let shard = Shard {
                    format: if written > 1_909 { CURRENT_FORMAT - 1 } else { CURRENT_FORMAT },
                    segments: (0..2 + id % 5).map(|n| id * 8 + n).collect(),
                    horizon: u64::from(id % 9) * 11,
                };
                (id, shard)
            })
            .collect();
        Self { shards: RwLock::new(shards) }
    }

    /// The catalog as it is now; it cannot change while the guard lives.
    pub async fn snapshot(&self) -> RwLockReadGuard<'_, HashMap<u32, Shard>> {
        self.shards.read().await
    }

    /// Records that a shard's segments are in `format`.
    pub async fn set_format(&self, id: u32, format: u32) {
        let mut shards = self.shards.write().await;
        if let Some(shard) = shards.get_mut(&id) {
            shard.format = format;
        }
    }
}
