use std::collections::HashMap;
use std::hint::black_box;

use rayon::prelude::*;

/// Amount in cents.
pub type Money = i64;

#[derive(Debug, Clone)]
pub enum Customer
{
    Retail,
    Wholesale
    {
        tier: u8,
    },
}

#[derive(Debug, Clone)]
pub struct Item
{
    pub sku: String,
    pub qty: i32,
    pub unit: Money,
}

#[derive(Debug, Clone)]
pub struct Order
{
    pub id: u32,
    pub customer: Customer,
    pub items: Vec<Item>,
    pub notes: Option<String>,
}

/// Price every order in parallel with rayon.
#[inline(never)]
pub fn price_all(orders: &[Order], prices: &HashMap<String, Money>) -> Money
{
    orders.par_iter().map(|order| price_order(order, prices)).sum()
}

/// Price a single order, validating item quantities and applying any tier discount.
#[inline(never)]
pub fn price_order(order: &Order, prices: &HashMap<String, Money>) -> Money
{
    let mut subtotal: Money = 0;
    for item in &order.items {
        assert!(
            item.qty > 0,
            "order {}: quantity must be positive, got {}",
            order.id,
            item.qty
        );
        let unit = prices.get(&item.sku).copied().unwrap_or(item.unit);
        subtotal += i64::from(item.qty) * unit;
    }

    let note = order.notes.as_deref().unwrap_or("-");
    let label = format!("order #{} ({} items, {note})", order.id, order.items.len());
    let total = apply_discount(subtotal, &order.customer); // apply discount
    black_box(&label);
    black_box(total); // order total
    total
}

/// Apply a wholesale tier discount (5% per tier, capped at 20%).
#[inline(always)]
pub fn apply_discount(subtotal: Money, customer: &Customer) -> Money
{
    let pct = match customer {
        Customer::Retail => 0,
        Customer::Wholesale { tier } => {
            let capped = if *tier > 4 { 4 } else { *tier };
            i64::from(capped) * 5
        }
    };
    subtotal - (subtotal * pct) / 100
}
