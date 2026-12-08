//! JSON lines and JSON-RPC request decoding: `Framing::parse` over arbitrary lines.
//!
//! The `ferros` crate is a binary, so the module is compiled in from its source. The
//! check is `wire::check_line`, which the corpus replay test also runs.

#![no_main]

#[allow(dead_code)]
#[path = "../../crates/ferros/src/rpc/wire.rs"]
mod wire;

libfuzzer_sys::fuzz_target!(|data: &[u8]| wire::check_line(data));
