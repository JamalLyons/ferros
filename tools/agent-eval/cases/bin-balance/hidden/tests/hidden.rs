use std::collections::HashMap;

use bin_balance::audit::audit;
use bin_balance::model::{Bin, Movement, Zone};
use bin_balance::run_shift;
use bin_balance::stock::Stock;

fn bin(on_hand: i64) -> Bin {
    Bin { zone: Zone::Ambient, on_hand, reserved: 0, touched: 0 }
}

#[test]
fn recorded_shift_balances() {
    let audit = run_shift(5_000, 12_000, 30);
    assert_eq!(audit.out_of_balance(), 0);
    assert_eq!(audit.on_hand, audit.by_journal);
}

#[test]
fn other_shifts_balance() {
    for seed in 1..40 {
        assert_eq!(run_shift(60, 3_000, seed).out_of_balance(), 0, "seed {seed}");
    }
}

#[test]
fn transfer_within_a_bin_changes_nothing() {
    let opening = HashMap::from([(1, bin(100)), (2, bin(390))]);
    let mut stock = Stock::new(opening.clone());
    stock.apply(Movement::Transfer { from: 1, to: 1, qty: 40 });
    assert_eq!(stock.bins[&1].on_hand, 100);
    assert_eq!(audit(&opening, &stock).out_of_balance(), 0);
}

#[test]
fn transfer_between_bins_still_moves_what_fits() {
    let opening = HashMap::from([(1, bin(100)), (2, bin(390))]);
    let mut stock = Stock::new(opening.clone());
    stock.apply(Movement::Transfer { from: 1, to: 2, qty: 40 });
    assert_eq!((stock.bins[&1].on_hand, stock.bins[&2].on_hand), (90, 400));
    assert_eq!(audit(&opening, &stock).out_of_balance(), 0);
}
