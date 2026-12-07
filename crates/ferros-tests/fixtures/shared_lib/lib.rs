//! The shared library of the `shared_lib` fixture (issue #598).
//!
//! `build.rs` compiles it as a `cdylib` named `shared_lib` (so its functions are
//! `shared_lib::...`) with `-Csplit-debuginfo=packed`, which leaves its DWARF in a dSYM
//! next to it. The fixture program `main.rs` links it and calls `shared_lib_entry`, its one
//! exported C symbol, which calls `exported_fn`.
//!
//! Functions:
//! - `exported_fn` (`#[inline(never)]`; argument `input`, local `tripled`)
//! - `shared_lib_entry` (`extern "C"`, unmangled)
//!
//! Markers:
//! - `in_exported` (first statement of `exported_fn`)
//! - `call_exported` (the call of `exported_fn` in `shared_lib_entry`)

use std::hint::black_box;

#[inline(never)]
pub fn exported_fn(input: u64) -> u64
{
    let tripled = black_box(input).wrapping_mul(3); // BREAK: in_exported
    black_box(tripled).wrapping_add(1)
}

#[unsafe(no_mangle)]
pub extern "C" fn shared_lib_entry(input: u64) -> u64
{
    exported_fn(input) // BREAK: call_exported
}
