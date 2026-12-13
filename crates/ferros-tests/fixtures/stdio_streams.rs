//! Writes to both stdout and stderr, then a large burst right before it exits.
//!
//! Prints `out: first line` on stdout and `err: first line` on stderr, stops at the
//! `after_first_lines` marker, then writes `TAIL_BYTES` bytes of `x` (more than a pipe
//! holds) and `out: last line` on stdout, `err: last line` on stderr, and exits with
//! status 3 through `std::process::exit`, so the last bytes are written just before the
//! process ends. Every write is flushed first. Arguments are ignored.
//!
//! Functions:
//! - `main`
//!
//! Markers:
//! - `before_first_lines`
//! - `after_first_lines`

use std::io::Write;

/// Bytes of `x` written to stdout just before the exit; larger than a pipe's buffer.
const TAIL_BYTES: usize = 200_000;

fn main()
{
    let mut out = std::io::stdout().lock();
    let mut err = std::io::stderr().lock();
    out.write_all(b"out: first line\n").expect("stdout"); // BREAK: before_first_lines
    out.flush().expect("flush stdout");
    err.write_all(b"err: first line\n").expect("stderr");
    let tail = vec![b'x'; TAIL_BYTES]; // BREAK: after_first_lines
    out.write_all(&tail).expect("stdout tail");
    out.write_all(b"\nout: last line\n").expect("stdout");
    out.flush().expect("flush stdout");
    err.write_all(b"err: last line\n").expect("stderr");
    std::process::exit(3);
}
