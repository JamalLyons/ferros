//! Batch order pricing with a bulk loyalty rebate.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    pub id: u32,
    pub qty: u32,
    pub unit_cents: u32,
    pub discount_bps: u32,
    pub total_cents: u64,
}

impl Order {
    pub fn gross_cents(&self) -> u64 {
        u64::from(self.qty) * u64::from(self.unit_cents)
    }
}

/// Generates a deterministic batch of orders.
pub fn build_orders(count: usize) -> Vec<Order> {
    (0..count)
        .map(|i| {
            let id = i as u32 + 1;
            let qty = if i == 1421 || i == 1988 || i == 2310 {
                60
            } else {
                ((i % 40) + 1) as u32
            };
            let unit_cents = 500 + ((i % 25) as u32) * 40;
            let discount_bps = if i % 7 == 0 { 600 } else { ((i % 5) as u32) * 100 };
            Order { id, qty, unit_cents, discount_bps, total_cents: 0 }
        })
        .collect()
}

/// Prices every order in place. Orders with `qty >= 50` and `discount_bps >= 500`
/// receive an extra 8% (800 bps) loyalty rebate on top of `discount_bps`.
pub fn apply_pricing(orders: &mut [Order]) {
    for order in orders {
        let gross = order.gross_cents();
        let discount = gross * u64::from(order.discount_bps) / 10_000;
        if order.qty >= 50 && order.discount_bps >= 500 {
            let rebate = gross * 800 / 10_000;
            order.total_cents = gross + rebate - discount;
        } else {
            order.total_cents = gross - discount;
        }
    }
}

/// Counts orders whose priced total exceeds their gross amount.
pub fn count_violations(orders: &[Order]) -> usize {
    orders.iter().filter(|o| o.total_cents > o.gross_cents()).count()
}
