//! Stack unwinding over arbitrary `.eh_frame`, `.eh_frame_hdr`, `.debug_frame`,
//! unwind hints, registers, and stack/code memory.
//!
//! Calls `ferros_core::symbols::fuzz::check_unwind_eh_frame`, which the corpus replay
//! test in `ferros-core` also runs on stable.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| ferros_core::symbols::fuzz::check_unwind_eh_frame(data));
