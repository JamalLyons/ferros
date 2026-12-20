//! Maps a request rate to a pricing tier.

/// Upper-inclusive rate thresholds, ascending: a rate at or above
/// `THRESHOLDS[i]` is at least tier `i + 1`.
pub const THRESHOLDS: [u32; 5] = [100, 1_000, 10_000, 50_000, 250_000];

/// The tier for `rate`: how many of `thresholds` (ascending) are at or below it.
pub fn tier_for(thresholds: &[u32], rate: u32) -> usize {
    let (mut lo, mut hi) = (0, thresholds.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if thresholds[mid] <= rate {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}
