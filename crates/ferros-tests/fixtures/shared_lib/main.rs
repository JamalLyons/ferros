//! A program that calls into a Rust shared library linked at launch (issue #598).
//!
//! `build.rs` compiles `lib.rs` next to it as a `cdylib` and links this program against it,
//! so the loader maps the library before `main` runs. Both keep their DWARF in a dSYM next
//! to their file (`-Csplit-debuginfo=packed`).
//!
//! Functions:
//! - `main` (calls `shared_lib_entry` in the library)
//!
//! Markers:
//! - `before_call` (the line before the call into the library)
//! - `call_library` (the call of `shared_lib_entry`)

use std::hint::black_box;

unsafe extern "C" {
    safe fn shared_lib_entry(input: u64) -> u64;
}

fn main()
{
    let input = black_box(4_u64); // BREAK: before_call
    let result = shared_lib_entry(input); // BREAK: call_library
    println!("shared_lib: {result}");
}
