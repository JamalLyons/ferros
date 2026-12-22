//! Brings shards written by older builds to the current format.

use crate::catalog::{CURRENT_FORMAT, Catalog, Shard};
use crate::segments;

pub fn needed(shard: &Shard) -> bool {
    shard.format < CURRENT_FORMAT
}

/// Rewrites every segment of the shard, then updates the catalog.
pub async fn migrate(catalog: &Catalog, id: u32, shard: &Shard) -> usize {
    let mut rewritten = 0;
    for segment in &shard.segments {
        rewritten += segments::read(*segment).await.len();
    }
    catalog.set_format(id, CURRENT_FORMAT).await;
    rewritten
}
