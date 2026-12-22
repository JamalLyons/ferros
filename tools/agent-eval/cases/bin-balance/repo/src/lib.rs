//! Warehouse stock: applies a shift's movements to the bins and audits the result.

pub mod audit;
pub mod feed;
pub mod journal;
pub mod model;
pub mod stock;

use audit::Audit;

/// Applies the recorded shift to a freshly stocked warehouse and audits it.
pub fn run_shift(bins: u32, movements: usize, seed: u64) -> Audit {
    let mut feed = feed::Feed::new(seed, bins);
    let opening = feed.opening_stock();
    let mut stock = stock::Stock::new(opening.clone());
    for _ in 0..movements {
        let movement = feed.next_movement();
        stock.apply(movement);
    }
    audit::audit(&opening, &stock)
}
