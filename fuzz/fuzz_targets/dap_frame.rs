//! DAP `Content-Length` framing: `read_frame` over arbitrary bytes.
//!
//! The `ferros` crate is a binary, so the module is compiled in from its source. The
//! check is `transport::check_frames`, which the corpus replay test also runs.

#![no_main]

#[allow(dead_code)]
#[path = "../../crates/ferros/src/dap/transport.rs"]
mod transport;

libfuzzer_sys::fuzz_target!(|data: &[u8]| transport::check_frames(data));
