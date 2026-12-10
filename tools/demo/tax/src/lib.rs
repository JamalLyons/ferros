//! Dynamically loaded tax-rules plugin (`libshipyard_tax.dylib`).
//!
//! `shipyard` loads this library with `dlopen` after pricing the standard batch,
//! so a breakpoint on `shipyard_tax::rate_for` starts pending and resolves on load.

/// Compute tax in cents for `subtotal_cents` in the given region code.
#[inline(never)]
pub fn rate_for(region: u8, subtotal_cents: i64) -> i64
{
    let bps: i64 = match region {
        1 => 825, // 8.25% coastal
        2 => 600, // 6.00% inland
        _ => 500, // 5.00% default
    };
    (subtotal_cents * bps) / 10_000
}

/// C-ABI entry point looked up via `dlsym`.
#[unsafe(no_mangle)]
pub extern "C" fn shipyard_tax_rate(region: u8, subtotal_cents: i64) -> i64
{
    rate_for(region, subtotal_cents)
}
