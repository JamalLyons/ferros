//! Optimized inlining fixture program (issue #586).
//!
//! `build.rs` compiles it with `-Copt-level=1`, as a dev profile with `opt-level = 1` would,
//! so `std::hint::black_box` and `scaled` are inlined into `caller`: every pc of `caller`
//! has an inlined frame before `caller`'s own.
//!
//! Functions:
//! - `main`
//! - `caller` (`#[inline(never)]`; locals `base` and `scaled_value`)
//! - `scaled` (`#[inline(always)]`; inlined into `caller`)
//!
//! Markers:
//! - `before_call` (the line before the call of `scaled` in `caller`)
//! - `call_scaled` (the call of `scaled`)
//! - `in_scaled` (inside `scaled`)
//! - `after_call`

use std::hint::black_box;

#[inline(always)]
fn scaled(value: u64, factor: u64) -> u64
{
    let product = black_box(value).wrapping_mul(factor); // BREAK: in_scaled
    black_box(product)
}

#[inline(never)]
fn caller(start: u64) -> u64
{
    let base = black_box(start).wrapping_add(1); // BREAK: before_call
    let scaled_value = scaled(base, 3); // BREAK: call_scaled
    black_box(scaled_value).wrapping_add(base) // BREAK: after_call
}

fn main()
{
    let total = caller(black_box(4));
    println!("inlined_calls: {total}");
}
