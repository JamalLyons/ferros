//! Compares the bins with what the journal says they should hold.

use std::collections::HashMap;

use crate::journal::Place;
use crate::model::Bin;
use crate::stock::Stock;

#[derive(Debug)]
pub struct Audit {
    pub posted: usize,
    pub on_hand: i64,
    pub by_journal: i64,
    /// Units on hand minus units by journal, for every bin.
    pub variance: HashMap<u32, i64>,
}

impl Audit {
    pub fn out_of_balance(&self) -> usize {
        self.variance.values().filter(|units| **units != 0).count()
    }
}

pub fn audit(opening: &HashMap<u32, Bin>, stock: &Stock) -> Audit {
    let mut expected: HashMap<u32, i64> =
        opening.iter().map(|(number, bin)| (*number, bin.on_hand)).collect();
    for entry in stock.journal.entries() {
        if let Place::Bin(number) = entry.from {
            *expected.entry(number).or_default() -= entry.qty;
        }
        if let Place::Bin(number) = entry.to {
            *expected.entry(number).or_default() += entry.qty;
        }
    }
    let variance: HashMap<u32, i64> = stock
        .bins
        .iter()
        .map(|(number, bin)| (*number, bin.on_hand - expected[number]))
        .collect();
    Audit {
        posted: stock.journal.entries().len(),
        on_hand: stock.bins.values().map(|bin| bin.on_hand).sum(),
        by_journal: expected.values().sum(),
        variance,
    }
}
