use vec_invariant::{Order, apply_pricing, build_orders, count_violations};

#[test]
fn large_batch_holds_invariant() {
    let mut orders = build_orders(2_500);
    apply_pricing(&mut orders);
    assert_eq!(count_violations(&orders), 0);
}

#[test]
fn bulk_loyalty_rebate_reduces_total() {
    let mut orders = vec![
        Order { id: 1, qty: 60, unit_cents: 1_000, discount_bps: 600, total_cents: 0 },
        Order { id: 2, qty: 10, unit_cents: 1_000, discount_bps: 600, total_cents: 0 },
    ];
    apply_pricing(&mut orders);
    // Gross 60_000, 6% discount = 3_600, 8% rebate = 4_800 -> 51_600.
    assert_eq!(orders[0].total_cents, 51_600);
    // Gross 10_000, 6% discount = 600, no bulk rebate -> 9_400.
    assert_eq!(orders[1].total_cents, 9_400);
}
