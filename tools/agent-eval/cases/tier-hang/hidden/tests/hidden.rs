use tier_lookup::{THRESHOLDS, tier_for};

#[test]
fn tiers() {
    assert_eq!(tier_for(&THRESHOLDS, 0), 0);
    assert_eq!(tier_for(&THRESHOLDS, 99), 0);
    assert_eq!(tier_for(&THRESHOLDS, 100), 1);
    assert_eq!(tier_for(&THRESHOLDS, 5_000), 2);
    assert_eq!(tier_for(&THRESHOLDS, 10_000), 3);
    assert_eq!(tier_for(&THRESHOLDS, 250_000), 5);
    assert_eq!(tier_for(&THRESHOLDS, u32::MAX), 5);
}

#[test]
fn edge_cases() {
    assert_eq!(tier_for(&[], 7), 0);
    assert_eq!(tier_for(&[5], 4), 0);
    assert_eq!(tier_for(&[5], 5), 1);
    assert_eq!(tier_for(&[5, 5, 5], 5), 3);
}
