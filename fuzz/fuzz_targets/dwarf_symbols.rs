//! DWARF line tables, functions, and symbolication over arbitrary section slices.
//!
//! Calls `ferros_core::symbols::fuzz::check_dwarf_symbols`, which the corpus replay
//! test in `ferros-core` also runs on stable.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| ferros_core::symbols::fuzz::check_dwarf_symbols(data));
