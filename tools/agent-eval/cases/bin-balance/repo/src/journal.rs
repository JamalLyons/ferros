//! The double-entry journal: every posted unit leaves one place and enters another.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Place {
    Supplier,
    Customer,
    Scrap,
    Bin(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entry {
    pub from: Place,
    pub to: Place,
    pub qty: i64,
}

#[derive(Debug, Default)]
pub struct Journal {
    entries: Vec<Entry>,
}

impl Journal {
    /// Records a movement of `qty` units. Nothing is recorded for zero units.
    pub fn post(&mut self, from: Place, to: Place, qty: i64) {
        debug_assert!(qty >= 0, "negative posting");
        if qty > 0 {
            self.entries.push(Entry { from, to, qty });
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }
}
