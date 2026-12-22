//! The live stock: applies movements to bins and posts them to the journal.

use std::collections::HashMap;

use crate::journal::{Journal, Place};
use crate::model::{Bin, Movement};

pub struct Stock {
    pub bins: HashMap<u32, Bin>,
    pub journal: Journal,
}

impl Stock {
    pub fn new(bins: HashMap<u32, Bin>) -> Self {
        Self { bins, journal: Journal::default() }
    }

    pub fn apply(&mut self, movement: Movement) {
        match movement {
            Movement::Receive { bin, qty } => self.receive(bin, qty),
            Movement::Reserve { bin, qty } => self.reserve(bin, qty),
            Movement::Pick { bin, qty } => self.pick(bin, qty),
            Movement::Transfer { from, to, qty } => self.transfer(from, to, qty),
            Movement::WriteOff { bin, qty } => self.write_off(bin, qty),
        }
    }

    fn load(&self, number: u32) -> Bin {
        self.bins[&number].clone()
    }

    fn store(&mut self, number: u32, mut bin: Bin) {
        bin.touched += 1;
        self.bins.insert(number, bin);
    }

    fn receive(&mut self, number: u32, qty: i64) {
        let mut bin = self.load(number);
        let accepted = qty.min(bin.free());
        bin.on_hand += accepted;
        self.store(number, bin);
        self.journal.post(Place::Supplier, Place::Bin(number), accepted);
    }

    fn reserve(&mut self, number: u32, qty: i64) {
        let mut bin = self.load(number);
        bin.reserved += qty.min(bin.available());
        self.store(number, bin);
    }

    fn pick(&mut self, number: u32, qty: i64) {
        let mut bin = self.load(number);
        let picked = qty.min(bin.on_hand);
        bin.on_hand -= picked;
        bin.reserved -= picked.min(bin.reserved);
        self.store(number, bin);
        self.journal.post(Place::Bin(number), Place::Customer, picked);
    }

    fn transfer(&mut self, from: u32, to: u32, qty: i64) {
        let mut source = self.load(from);
        let mut target = self.load(to);
        let moved = qty.min(source.available()).min(target.free());
        source.on_hand -= moved;
        target.on_hand += moved;
        self.store(from, source);
        self.store(to, target);
        self.journal.post(Place::Bin(from), Place::Bin(to), moved);
    }

    fn write_off(&mut self, number: u32, qty: i64) {
        let mut bin = self.load(number);
        let lost = qty.min(bin.available());
        bin.on_hand -= lost;
        self.store(number, bin);
        self.journal.post(Place::Bin(number), Place::Scrap, lost);
    }
}
