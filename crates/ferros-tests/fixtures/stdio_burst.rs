//! Writes a large burst to stdout and a line to stderr, then stops at a marker.
//!
//! Writes `BURST_BYTES` bytes of `y` and a newline on stdout (more than a pipe holds, so
//! the program blocks until the reader catches up) and `err: before the stop` on
//! stderr, flushing both, then reaches the `after_burst` marker. After it, writes
//! `out: after the stop` on stdout and exits with status 0. Arguments are ignored.
//!
//! Functions:
//! - `main`
//!
//! Markers:
//! - `after_burst`

use std::io::Write;

/// Bytes of `y` written to stdout before the marker; larger than a pipe's buffer.
const BURST_BYTES: usize = 200_000;

fn main()
{
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    let burst = vec![b'y'; BURST_BYTES];
    out.write_all(&burst).expect("stdout burst");
    out.write_all(b"\n").expect("stdout");
    out.flush().expect("flush stdout");
    err.write_all(b"err: before the stop\n").expect("stderr");
    out.write_all(b"out: after the stop\n").expect("stdout"); // BREAK: after_burst
    out.flush().expect("flush stdout");
}
