//! The shared slot pool.

#[derive(Debug)]
pub struct Pool {
    capacity: u32,
    in_use: u32,
    pub peak: u32,
}

impl Pool {
    pub fn new(capacity: u32) -> Self {
        Self { capacity, in_use: 0, peak: 0 }
    }

    /// Takes `slots` slots if that many are free.
    pub fn try_acquire(&mut self, slots: u32) -> bool {
        if self.in_use + slots > self.capacity {
            return false;
        }
        self.in_use += slots;
        self.peak = self.peak.max(self.in_use);
        true
    }

    pub fn release(&mut self, slots: u32) {
        let left = self.in_use.checked_sub(slots).expect("released more slots than were taken");
        self.in_use = left;
    }

    pub fn in_use(&self) -> u32 {
        self.in_use
    }
}
