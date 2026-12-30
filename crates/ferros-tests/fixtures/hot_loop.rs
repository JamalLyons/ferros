//! Threads that call one function in a tight loop, with no sleep.
//!
//! The first argument is the number of spinning threads, main included (default 8).
//! Every thread keeps `spin_site` hot in the instruction cache of the core it runs on,
//! so a test can check that the code the debugger writes is the code those threads
//! execute next. Before spinning, the fixture prints `calls=<address>`: the address of
//! the counter that `spin_site` increments once per call. With `--code-writes` as the
//! second argument, workers call `counted_site` through `counted_site_alternate`
//! instead, and `calls` points to one counter per worker (main included).
//!
//! With `--nap` as the second argument, every thread sleeps 10 ms between calls, for a test
//! that needs live threads at the same function but not busy ones.
//!
//! With the first argument `one-line`, only the main thread runs, in a loop written on a
//! single source line (`spin_line`), so a source `next` there never reaches another line.
//!
//! With the first argument `empty-loop`, only the main thread runs, in an empty loop
//! (`spin_in_place`): one instruction that branches to itself.
//!
//! With the first argument `void-calls`, only the main thread runs, in a loop that calls a
//! function without a result (`void_call`), so the call returns to the first instruction of
//! the next line (`after_void_call`). `round` counts from 1.
//!
//! Functions:
//! - `spin_site`
//! - `spin_in_place`
//! - `spin_on_one_line`
//!
//! Markers:
//! - `spin_line`
//! - `void_call`
//! - `after_void_call`

use std::io::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

static CALLS: AtomicU64 = AtomicU64::new(0);

#[inline(never)]
fn spin_site()
{
    CALLS.fetch_add(1, Ordering::Relaxed);
}

fn spin() -> !
{
    loop {
        spin_site();
    }
}

fn nap() -> !
{
    loop {
        spin_site();
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

#[rustfmt::skip]
#[inline(never)]
fn spin_on_one_line() -> !
{
    loop { std::hint::black_box(CALLS.load(Ordering::Relaxed)); spin_site(); } // BREAK: spin_line
}

#[inline(never)]
#[allow(
    clippy::empty_loop,
    reason = "the instruction that branches to itself is what the tests need"
)]
fn spin_in_place() -> !
{
    loop {}
}

#[rustfmt::skip]
#[inline(never)]
fn call_without_result() -> !
{
    let mut round = 0_u64;
    loop {
        round += 1;
        spin_site(); // BREAK: void_call
        std::hint::black_box(round); // BREAK: after_void_call
    }
}

#[inline(never)]
fn counted_site(calls: &AtomicU64)
{
    calls.fetch_add(1, Ordering::Relaxed);
}

#[inline(never)]
fn counted_site_alternate(calls: &AtomicU64)
{
    counted_site(std::hint::black_box(calls));
}

fn spin_counted(calls: &AtomicU64) -> !
{
    loop {
        counted_site_alternate(calls);
    }
}

fn run_code_writes(threads: usize) -> !
{
    let calls: Arc<[AtomicU64]> = (0..threads).map(|_| AtomicU64::new(0)).collect();
    println!("calls={:p}", calls.as_ptr());
    std::io::stdout().flush().expect("flush stdout");
    for worker in 1..threads {
        let calls = Arc::clone(&calls);
        std::thread::spawn(move || spin_counted(&calls[worker]));
    }
    spin_counted(&calls[0]);
}

fn main()
{
    if std::env::args().nth(1).as_deref() == Some("one-line") {
        spin_on_one_line();
    }
    if std::env::args().nth(1).as_deref() == Some("void-calls") {
        call_without_result();
    }
    if std::env::args().nth(1).as_deref() == Some("empty-loop") {
        spin_in_place();
    }
    let threads = std::env::args()
        .nth(1)
        .and_then(|arg| arg.parse::<usize>().ok())
        .unwrap_or(8)
        .max(1);
    if std::env::args().nth(2).as_deref() == Some("--code-writes") {
        run_code_writes(threads);
    }
    let body = if std::env::args().nth(2).as_deref() == Some("--nap") {
        nap
    } else {
        spin
    };
    println!("calls={:p}", &raw const CALLS);
    std::io::stdout().flush().expect("flush stdout");
    for _ in 1..threads {
        std::thread::spawn(move || body());
    }
    body();
}
