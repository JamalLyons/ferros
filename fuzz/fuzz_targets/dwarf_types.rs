//! DWARF type resolution, value formatting, and static indexing over arbitrary section slices.
//!
//! Calls `ferros_core::values::fuzz::check_dwarf_types`, which the corpus replay
//! test in `ferros-core` also runs on stable.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| ferros_core::values::fuzz::check_dwarf_types(data));
