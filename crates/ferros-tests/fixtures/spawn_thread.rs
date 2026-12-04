//! Starts one worker before a test breakpoint and another afterward.
//!
//! The second worker is a normal `std::thread`, so it enters `libsystem_pthread` at
//! `_thread_start`. `pause=<milliseconds>` sleeps after the first worker is running and
//! before `spawn_later`.
//!
//! Ungated, every worker sleeps two seconds and `spawn_later` waits 1.5 seconds before
//! `spawn_second`, so other tests can stop between those two creates.
//!
//! `gate=<directory>` replaces every fixed delay with files in `<directory>`, so a test
//! never waits on the clock:
//! - `ready` is written once the first worker runs; `main` then waits for `spawn` before
//!   `spawn_later`, so a test can attach first.
//! - `second-ready` is written by `spawn_later` once its worker exists; it then waits for
//!   `spawn-second` before `spawn_second`.
//! - `second-spawned` is written by `spawn_second` once its worker exists; it then waits
//!   for `exit` before letting the workers finish.
//!
//! Gated workers block on a condition variable (not a timed sleep) until `exit` exists,
//! so they stay alive, and blocked in the kernel, for as long as the test needs.
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Duration;

/// Opened by `spawn_second` once the gated test writes `exit`.
static EXIT: Mutex<bool> = Mutex::new(false);
static EXIT_OPENED: Condvar = Condvar::new();

/// Keep a worker alive: two seconds ungated, until `exit` gated.
fn linger(gated: bool)
{
    if gated {
        let mut open = EXIT.lock().unwrap_or_else(PoisonError::into_inner);
        while !*open {
            open = EXIT_OPENED.wait(open).unwrap_or_else(PoisonError::into_inner);
        }
    } else {
        thread::sleep(Duration::from_secs(2));
    }
}

#[inline(never)]
fn spawn_second(gate: Option<&Path>)
{
    let gated = gate.is_some();
    let child = thread::spawn(move || {
        println!("second worker ran");
        linger(gated);
    });
    if let Some(directory) = gate {
        std::fs::write(directory.join("second-spawned"), b"ready").expect("write the second-spawned file");
        wait_for_gate(directory, "exit");
        *EXIT.lock().unwrap_or_else(PoisonError::into_inner) = true;
        EXIT_OPENED.notify_all();
    }
    child.join().expect("second worker");
}

#[inline(never)]
fn spawn_later(gate: Option<&Path>)
{
    let gated = gate.is_some();
    let child = thread::spawn(move || {
        println!("new worker ran");
        linger(gated);
    });
    if let Some(directory) = gate {
        std::fs::write(directory.join("second-ready"), b"ready").expect("write the second ready file");
        wait_for_gate(directory, "spawn-second");
    } else {
        // Longer than the birth-hold quiet period, so that wait observes only the first thread.
        thread::sleep(Duration::from_millis(1500));
    }
    spawn_second(gate);
    child.join().expect("new worker");
}

/// Wait until the test opens the named gate in `directory`.
fn wait_for_gate(directory: &Path, name: &str)
{
    while !directory.join(name).exists() {
        thread::sleep(Duration::from_millis(1));
    }
}

fn main()
{
    let gate = std::env::args()
        .skip(1)
        .find_map(|arg| arg.strip_prefix("gate=").map(PathBuf::from));
    let gated = gate.is_some();
    let barrier = Arc::new(Barrier::new(2));
    let other = Arc::clone(&barrier);
    let worker = thread::spawn(move || {
        other.wait();
        linger(gated);
    });
    barrier.wait();
    for arg in std::env::args().skip(1) {
        if let Some(milliseconds) = arg.strip_prefix("pause=")
            && let Ok(milliseconds) = milliseconds.parse::<u64>()
            && milliseconds > 0
        {
            thread::sleep(Duration::from_millis(milliseconds));
        }
    }
    if let Some(directory) = &gate {
        std::fs::write(directory.join("ready"), b"ready").expect("write the ready file");
        wait_for_gate(directory, "spawn");
    }
    spawn_later(gate.as_deref());
    worker.join().expect("worker");
    println!("workers finished");
}
