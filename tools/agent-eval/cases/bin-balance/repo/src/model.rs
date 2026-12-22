//! Bins and the movements that change them.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Zone {
    Ambient,
    Chilled,
    Bulk,
}

impl Zone {
    pub fn capacity(self) -> i64 {
        match self {
            Zone::Ambient => 400,
            Zone::Chilled => 250,
            Zone::Bulk => 1_200,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bin {
    pub zone: Zone,
    pub on_hand: i64,
    /// Units promised to orders; they stay in the bin until picked.
    pub reserved: i64,
    pub touched: u32,
}

impl Bin {
    pub fn new(zone: Zone, on_hand: i64) -> Self {
        Self { zone, on_hand, reserved: 0, touched: 0 }
    }

    pub fn free(&self) -> i64 {
        self.zone.capacity() - self.on_hand
    }

    pub fn available(&self) -> i64 {
        self.on_hand - self.reserved
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Movement {
    /// Goods in from a supplier. What does not fit is refused.
    Receive { bin: u32, qty: i64 },
    /// Promise units to an order.
    Reserve { bin: u32, qty: i64 },
    /// Goods out. Reserved units go first.
    Pick { bin: u32, qty: i64 },
    /// Move units between bins, as many as are available and fit.
    Transfer { from: u32, to: u32, qty: i64 },
    /// Units written off after a stock check.
    WriteOff { bin: u32, qty: i64 },
}
