//! A Mach-O image mapped in a target: `LC_SYMTAB` names, `LC_FUNCTION_STARTS`,
//! `__eh_frame` FDE ranges and `__unwind_info` boundaries for function pointers.
//!
//! Calls `ferros_macos::macho::fuzz::check_macho_symtab`, which the corpus replay test in
//! `ferros-macos` also runs on stable. macOS only: `ferros-macos` is empty elsewhere.

#![no_main]

libfuzzer_sys::fuzz_target!(|data: &[u8]| ferros_macos::macho::fuzz::check_macho_symtab(data));
