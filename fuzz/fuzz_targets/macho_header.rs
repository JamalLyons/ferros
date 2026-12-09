//! Mach-O headers and load commands, as mapped in a target and as an image file (single
//! or universal): segment layout, slice identity, `LC_MAIN`, and the symbol table layout.
//!
//! Calls `ferros_macos::macho::fuzz::check_macho_header`, which the corpus replay test in
//! `ferros-macos` also runs on stable. macOS only: `ferros-macos` is empty elsewhere.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| ferros_macos::macho::fuzz::check_macho_header(data));
