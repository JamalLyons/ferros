//! The recorded shift: opening stock and a stream of movements.

use std::collections::HashMap;

use crate::model::{Bin, Movement, Zone};

pub struct Feed {
    state: u64,
    bins: u32,
}

impl Feed {
    pub fn new(seed: u64, bins: u32) -> Self {
        Self { state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1, bins }
    }

    fn next(&mut self, bound: u64) -> u64 {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        (self.state >> 11) % bound
    }

    fn bin(&mut self) -> u32 {
        10_000 + self.next(u64::from(self.bins)) as u32
    }

    fn qty(&mut self, max: u64) -> i64 {
        1 + self.next(max) as i64
    }

    pub fn opening_stock(&mut self) -> HashMap<u32, Bin> {
        let mut bins = HashMap::with_capacity(self.bins as usize);
        for number in 10_000..10_000 + self.bins {
            let zone = match self.next(10) {
                0..=5 => Zone::Ambient,
                6..=8 => Zone::Chilled,
                _ => Zone::Bulk,
            };
            let on_hand = self.next(zone.capacity() as u64) as i64;
            bins.insert(number, Bin { zone, on_hand, reserved: 0, touched: 0 });
        }
        bins
    }

    pub fn next_movement(&mut self) -> Movement {
        let bin = self.bin();
        match self.next(10) {
            0..=2 => Movement::Receive { bin, qty: self.qty(120) },
            3..=4 => Movement::Reserve { bin, qty: self.qty(30) },
            5..=6 => Movement::Pick { bin, qty: self.qty(80) },
            7..=8 => Movement::Transfer { from: bin, to: self.bin(), qty: self.qty(60) },
            _ => Movement::WriteOff { bin, qty: self.qty(5) },
        }
    }
}
