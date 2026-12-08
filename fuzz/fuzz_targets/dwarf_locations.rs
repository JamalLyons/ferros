//! DWARF variable scopes, location lists, and expression evaluation over arbitrary inputs.
//!
//! Calls `ferros_core::values::fuzz::check_dwarf_locations`, which the corpus replay
//! test in `ferros-core` also runs on stable.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| ferros_core::values::fuzz::check_dwarf_locations(data));
