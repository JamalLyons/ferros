//! Reads segments. Rows are derived from the segment number.

/// Yields to the scheduler as a real read would, then returns the row keys.
pub async fn read(segment: u32) -> Vec<u64> {
    tokio::task::yield_now().await;
    let len = 20 + segment % 13;
    (0..len).map(|row| u64::from((segment * 31 + row * 17) % 251)).collect()
}
