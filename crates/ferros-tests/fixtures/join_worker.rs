//! Join-worker fixture program: calls that wait on another thread, and a return address
//! that another thread keeps passing.
//!
//! Without arguments, `run_on_worker` hands its work to a worker thread and blocks until
//! the worker is done through `std::thread::scope`, then `join_spawned` does the same
//! through `spawn` and `join`. A debugger that keeps the worker suspended while the main
//! thread runs over the call never sees it return (issue #585).
//!
//! With `--shared-return`, a worker calls `hop` in a loop while `main` calls it once.
//! Only `main`'s call reaches `gate` (marker `in_gate`), and then `leaf` sleeps before
//! returning, so the worker passes `hop`'s return address from `leaf` (marker
//! `after_leaf`) many times while `main` is still inside `leaf`.
//!
//! Functions:
//! - `main`
//! - `run_on_worker`
//! - `join_spawned`
//! - `worker_sum`
//! - `hop`, `leaf`, `gate`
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

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

const MAIN_HOP: u64 = 7;

static STOP: AtomicBool = AtomicBool::new(false);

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
        thread::sleep(Duration::from_millis(100));
        return gated;
    }
    value.wrapping_mul(3)
}

#[inline(never)]
fn hop(value: u64) -> u64
{
    let result = leaf(std::hint::black_box(value)); // BREAK: call_leaf
    std::hint::black_box(result.wrapping_add(1)) // BREAK: after_leaf
}

fn shared_return()
{
    let worker = thread::spawn(|| {
        let mut calls = 0_u64;
        while !STOP.load(Ordering::Relaxed) {
            calls = calls.wrapping_add(hop(calls % 4));
            thread::sleep(Duration::from_millis(1));
        }
        calls
    });
    thread::sleep(Duration::from_millis(20));
    let result = hop(MAIN_HOP);
    STOP.store(true, Ordering::Relaxed);
    let calls = worker.join().expect("worker panicked");
    println!("shared_return: {result} {}", std::hint::black_box(calls) > 0);
}

fn main()
{
    if std::env::args().any(|arg| arg == "--shared-return") {
        shared_return();
        return;
    }
    let scoped = run_on_worker(100); // BREAK: call_scope
    let scoped = std::hint::black_box(scoped); // BREAK: after_scope
    let joined = join_spawned(200); // BREAK: call_join
    let joined = std::hint::black_box(joined); // BREAK: after_join
    println!("join_worker: {scoped} {joined}");
}
