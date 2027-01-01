//! A program that never ends by itself, for runs with a deadline (issue #1530).
//!
//! The first argument says how it hangs:
//!
//! - `loop`: spins in `spin`, without a call.
//! - `read`: waits in a system call, reading a pipe nobody writes to.
//! - `deadlock`: two threads, each waiting for the mutex the other one holds.
//! - `calls`: calls `tick` as fast as it can.
//! - `errors`: every round passes an `Err` on with `?`.
//! - `signals`: raises SIGURG and SIGWINCH without a pause (macOS).
//!
//! With a file as the second argument, every one but `deadlock` ends with status 0 once that
//! file exists.
//!
//! Markers:
//! - `in_spin`
//! - `in_tick`
//! - `first_waits`
//! - `second_waits`
//! - `passes_on`

use std::hint::black_box;
use std::io::{PipeWriter, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Barrier, Mutex};
use std::time::Duration;

static RELEASED: AtomicBool = AtomicBool::new(false);
static TICKS: AtomicU64 = AtomicU64::new(0);

fn released() -> bool
{
    RELEASED.load(Ordering::Relaxed)
}

#[inline(never)]
fn spin()
{
    let mut spins: u64 = 0;
    while !released() {
        spins = black_box(spins.wrapping_add(1)); // BREAK: in_spin
    }
}

#[inline(never)]
fn tick(round: u64)
{
    TICKS.fetch_add(black_box(round), Ordering::Relaxed); // BREAK: in_tick
}

fn call()
{
    let mut round = 0;
    while !released() {
        round += 1;
        tick(round);
    }
}

#[inline(never)]
fn fails(round: u64) -> Result<u64, String>
{
    Err(format!("round {round}"))
}

#[inline(never)]
fn passes_on(round: u64) -> Result<u64, String>
{
    let value = fails(round)?; // BREAK: passes_on
    Ok(value + 1)
}

fn fail()
{
    let mut round = 0;
    while !released() {
        round += 1;
        let _ = black_box(passes_on(round));
    }
}

fn deadlock()
{
    let (first, second) = (Mutex::new(1), Mutex::new(2));
    let both_hold_one = Barrier::new(2);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let held = second.lock().expect("second");
            both_hold_one.wait();
            black_box(*held + *first.lock().expect("first")); // BREAK: second_waits
        });
        let held = first.lock().expect("first");
        both_hold_one.wait();
        black_box(*held + *second.lock().expect("second")); // BREAK: first_waits
    });
}

#[cfg(target_os = "macos")]
fn signal()
{
    ferros_fixtures::diagnostics::count_harmless_signals().expect("count signals");
    while !released() {
        ferros_fixtures::diagnostics::raise_sigurg_and_sigwinch().expect("raise signals");
    }
}

#[cfg(not(target_os = "macos"))]
fn signal() {}

/// Once `file` exists, end the loops, and the read through `writer`.
fn release_with(file: std::path::PathBuf, mut writer: PipeWriter)
{
    std::thread::spawn(move || {
        while !file.exists() {
            std::thread::sleep(Duration::from_millis(5));
        }
        RELEASED.store(true, Ordering::Relaxed);
        writer.write_all(b"!").expect("end the read");
    });
}

fn main()
{
    let mut args = std::env::args().skip(1);
    let how = args.next().unwrap_or_default();
    let (mut reader, writer) = std::io::pipe().expect("a pipe");
    // Kept open, so the read does not see the end of the pipe.
    let _open = match args.next().filter(|file| file.contains('/')) {
        Some(file) => {
            release_with(file.into(), writer);
            None
        }
        None => Some(writer),
    };
    match how.as_str() {
        "loop" => spin(),
        "read" => reader.read_exact(&mut [0]).expect("read the pipe"),
        "deadlock" => deadlock(),
        "calls" => call(),
        "errors" => fail(),
        "signals" => signal(),
        other => panic!("unknown way to hang: {other:?}"),
    }
    println!("released");
}
