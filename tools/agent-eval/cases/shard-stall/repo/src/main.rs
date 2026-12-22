fn main() {
    let totals = shard_stall::run_sync(64, 40);
    println!("shards={} rows={} dropped={}", totals.shards, totals.rows, totals.dropped);
}
