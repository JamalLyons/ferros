//! The dynamically loaded shared library of the `dlopen_lib` fixture (issue #599).
//!
//! `build.rs` compiles it as a `cdylib` named `dlopen_lib` (so its functions are
//! `dlopen_lib::...`) with `-Csplit-debuginfo=packed`, leaving its DWARF in a dSYM
//! next to it. The fixture program `main.rs` loads it at runtime via `dlopen` and calls
//! `dlopen_lib_entry`, which calls `loaded_fn`.
//!
//! Functions:
//! - `loaded_fn` (`#[inline(never)]`; argument `input`, local `quad`)
//! - `dlopen_lib_entry` (`extern "C"`, unmangled)
//!
//! Markers:
//! - `in_loaded` (first statement of `loaded_fn`)
//! - `call_loaded` (the call of `loaded_fn` in `dlopen_lib_entry`)

use std::hint::black_box;

#[inline(never)]
pub fn loaded_fn(input: u64) -> u64
{
    let quad = black_box(input).wrapping_mul(4); // BREAK: in_loaded
    black_box(quad).wrapping_add(2)
}

#[unsafe(no_mangle)]
pub extern "C" fn dlopen_lib_entry(input: u64) -> u64
{
    loaded_fn(input) // BREAK: call_loaded
}
