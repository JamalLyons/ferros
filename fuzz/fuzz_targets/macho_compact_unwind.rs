//! Apple compact unwind (`__TEXT,__unwind_info`): two-level lookup, boundaries, and arm64
//! encoding decoding over an arbitrary section.
//!
//! Calls `ferros_macos::macho::fuzz::check_macho_compact_unwind`, which the corpus replay
//! test in `ferros-macos` also runs on stable. macOS only: `ferros-macos` is empty
//! elsewhere.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| ferros_macos::macho::fuzz::check_macho_compact_unwind(data));
