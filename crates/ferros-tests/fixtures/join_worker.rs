//! Join-worker fixture program: calls that wait on another thread, and a return address
//! that another thread keeps passing.
//!
//! Without arguments, `run_on_worker` hands its work to a worker thread and blocks until
//! the worker is done through `std::thread::scope`, then `join_spawned` does the same
//! through `spawn` and `join`. A debugger that keeps the worker suspended while the main
//! thread runs over the call never sees it return (issue #585).
//!
//! With `--shared-return`, a worker calls `hop` in a loop while `main` calls it once.
//! Only `main`'s call reaches `gate` (marker `in_gate`). `leaf` then waits until the
//! worker executes `hop`'s return from `leaf` (marker `after_leaf`) again, so `finish`
//! out of `leaf` cannot return on a pass that happened before the step. The wait gives
//! up after three seconds and parks, so a worker that never arrives cannot let the step
//! succeed.
//!
//! With `--dying-peer`, `recur` (markers `call_recur`, `after_recur`) calls itself.
//! A peer thread and a joiner exist before the outer call. The innermost call waits
//! until the joiner has joined the peer (that thread is gone), then returns. The
//! inner return hits the outer frame's private return trap and the run-over continues;
//! the peer is already dead.
//!
//! With `--exiting-peer`, a peer thread exists before the line with markers
//! `call_release` (`after_release` follows). That line first calls `release_peer`,
//! which lets the peer finish and joins it (that thread is gone), then calls `settle`.
//! `next` runs over both calls, so the second run-over starts after the peer exited
//! (issue #771).
//!
//! Functions:
//! - `main`
//! - `run_on_worker`
//! - `join_spawned`
//! - `worker_sum`
//! - `hop`, `leaf`, `gate`
//! - `recur`
//! - `release_peer`, `settle`
//!
//! Markers:
//! - `call_scope` (the call of `run_on_worker` in `main`)
//! - `after_scope`
//! - `in_scope` (inside `run_on_worker`, before it waits on the worker)
//! - `call_join` (the call of `join_spawned` in `main`)
//! - `after_join`
//! - `in_join` (inside `join_spawned`, before it waits on the worker)
//! - `in_worker` (inside `worker_sum`, run on the worker)
//! - `call_leaf` (the call of `leaf` in `hop`)
//! - `after_leaf`
//! - `in_gate`
//! - `call_recur` (the recursive call in `recur`)
//! - `after_recur`
//! - `call_release` (the line that calls `release_peer`, then `settle`)
//! - `after_release`

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const MAIN_HOP: u64 = 7;

static STOP: AtomicBool = AtomicBool::new(false);

/// Times the worker has executed the instruction `hop` returns to from `leaf`.
static PASSED_RETURN: AtomicU64 = AtomicU64::new(0);

/// `0` until the innermost `recur` is entered, then `1`, which releases the peer and
/// the joiner.
static PEER_PHASE: AtomicU64 = AtomicU64::new(0);

/// Set once the joiner has joined the short-lived peer, so that thread is gone.
static PEER_DONE: AtomicU64 = AtomicU64::new(0);

/// Spin until `flag` changes from the value it has now, then return. After three seconds
/// park instead of returning: a caller that is a stepped frame must not leave it when
/// the handshake never happens, or the step can succeed without the peer having done
/// its part during the wait.
fn wait_for_increase(flag: &AtomicU64)
{
    let seen = flag.load(Ordering::Acquire);
    let deadline = Instant::now() + Duration::from_secs(3);
    while flag.load(Ordering::Acquire) == seen {
        if Instant::now() >= deadline {
            loop {
                thread::park();
            }
        }
        thread::yield_now();
    }
}

#[inline(never)]
fn worker_sum(limit: u64) -> u64
{
    let input = std::hint::black_box(limit); // BREAK: in_worker
    thread::sleep(Duration::from_millis(20));
    (0..input).fold(0, u64::wrapping_add)
}

#[inline(never)]
fn run_on_worker(limit: u64) -> u64
{
    let input = std::hint::black_box(limit); // BREAK: in_scope
    let sum = thread::scope(|scope| scope.spawn(move || worker_sum(input)).join().expect("worker panicked"));
    std::hint::black_box(sum)
}

#[inline(never)]
fn join_spawned(limit: u64) -> u64
{
    let input = std::hint::black_box(limit); // BREAK: in_join
    let handle = thread::spawn(move || worker_sum(input));
    std::hint::black_box(handle.join().expect("worker panicked"))
}

#[inline(never)]
fn gate(value: u64) -> u64
{
    std::hint::black_box(value) // BREAK: in_gate
}

#[inline(never)]
fn leaf(value: u64) -> u64
{
    if std::hint::black_box(value) == MAIN_HOP {
        let gated = gate(value);
        // The worker increments `PASSED_RETURN` only after it has executed this
        // function's return into `hop`. Waiting here keeps `finish` inside `leaf`
        // until that has happened.
        wait_for_increase(&PASSED_RETURN);
        return gated;
    }
    value.wrapping_mul(3)
}

#[inline(never)]
fn hop(value: u64) -> u64
{
    let result = leaf(std::hint::black_box(value)); // BREAK: call_leaf
    let result = std::hint::black_box(result.wrapping_add(1)); // BREAK: after_leaf
    if value != MAIN_HOP {
        // This runs only after the return from `leaf`, the address `finish` out of
        // `leaf` traps for every thread.
        PASSED_RETURN.fetch_add(1, Ordering::Release);
    }
    result
}

fn shared_return()
{
    let worker = thread::spawn(|| {
        let mut calls = 0_u64;
        while !STOP.load(Ordering::Relaxed) {
            calls = calls.wrapping_add(hop(calls % 4));
        }
        calls
    });
    let result = hop(MAIN_HOP);
    STOP.store(true, Ordering::Relaxed);
    let calls = worker.join().expect("worker panicked");
    println!("shared_return: {result} {}", std::hint::black_box(calls) > 0);
}

#[inline(never)]
fn recur(n: u64) -> u64
{
    if n == 0 {
        PEER_PHASE.store(1, Ordering::Release);
        wait_for_increase(&PEER_DONE);
        return std::hint::black_box(1);
    }
    let part = recur(std::hint::black_box(n - 1)); // BREAK: call_recur
    std::hint::black_box(part.wrapping_add(1)) // BREAK: after_recur
}

fn dying_peer()
{
    let peer = thread::spawn(|| {
        while PEER_PHASE.load(Ordering::Acquire) < 1 {
            thread::yield_now();
        }
    });
    let joiner = thread::spawn(move || {
        while PEER_PHASE.load(Ordering::Acquire) < 1 {
            thread::yield_now();
        }
        let _ = peer.join();
        PEER_DONE.store(1, Ordering::Release);
    });
    let result = recur(2);
    let _ = joiner.join();
    println!("dying_peer: {}", std::hint::black_box(result));
}

#[inline(never)]
fn release_peer(peer: thread::JoinHandle<()>) -> u64
{
    PEER_PHASE.store(1, Ordering::Release);
    peer.join().expect("peer panicked");
    std::hint::black_box(1)
}

#[inline(never)]
fn settle(value: u64) -> u64
{
    std::hint::black_box(value.wrapping_add(1))
}

fn exiting_peer()
{
    let peer = thread::spawn(|| {
        while PEER_PHASE.load(Ordering::Acquire) < 1 {
            thread::yield_now();
        }
    });
    let settled = settle(release_peer(peer)); // BREAK: call_release
    println!("exiting_peer: {}", std::hint::black_box(settled)); // BREAK: after_release
}

fn main()
{
    if std::env::args().any(|arg| arg == "--shared-return") {
        shared_return();
        return;
    }
    if std::env::args().any(|arg| arg == "--exiting-peer") {
        exiting_peer();
        return;
    }
    if std::env::args().any(|arg| arg == "--dying-peer") {
        dying_peer();
        return;
    }
    let scoped = run_on_worker(100); // BREAK: call_scope
    let scoped = std::hint::black_box(scoped); // BREAK: after_scope
    let joined = join_spawned(200); // BREAK: call_join
    let joined = std::hint::black_box(joined); // BREAK: after_join
    println!("join_worker: {scoped} {joined}");
}
