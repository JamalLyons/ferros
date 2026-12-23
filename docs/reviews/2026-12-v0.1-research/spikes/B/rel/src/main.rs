use std::collections::HashMap;
use std::hint::black_box;
use std::io::Read;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use applib::LibPoint;

#[derive(Debug, Clone)]
struct Point { x: i32, y: i32 }
#[derive(Debug, Clone)]
#[allow(dead_code)]
enum Shape { Circle { c: Point, r: f64 }, Named(String, Vec<Point>), Empty }
#[derive(Debug, Clone)]
#[allow(dead_code)]
struct NeverPrinted { a: u8 }

static LOCK: Mutex<u64> = Mutex::new(5);
static SPIN: AtomicBool = AtomicBool::new(true);
static SPINS: AtomicU64 = AtomicU64::new(0);

#[inline(never)] fn add(a: u64, b: u64) -> u64 { a + b }
#[inline(never)] fn addf(a: f64, b: f64) -> f64 { a * 1.5 + b / 3.0 }
#[inline(never)] fn big(n: u64) -> [u64; 8] { [n; 8] }
#[inline(never)] fn boom(x: u64) -> u64 { let s = String::from("guard"); if x > 10 { panic!("boom {x}") } black_box(s.len() as u64) + x }
#[inline(never)] fn takes_lock() -> u64 { *LOCK.lock().unwrap() }
#[inline(never)] fn helper(x: u64) -> u64 { x * 2 }
#[inline(never)] fn calls_helper(x: u64) -> u64 { helper(x) + 1 }
#[inline(never)] fn am_panicking() -> bool { std::thread::panicking() }
#[inline(never)] fn lock_then_boom(x: u64) -> u64 { let g = applib::COUNTER.lock().unwrap(); if x > 10 { panic!("held {x}") } *g }
#[inline(never)] fn allocs(n: u64) -> u64 { let v: Vec<u64> = (0..n).collect(); v.iter().sum() }

#[inline(never)]
fn stop_here(p: &Point, s: &Shape, n: &Shape, lp: &LibPoint, v: &[u64], fa: f64) -> f64 {
    let local = v.len() as u64 * 3;
    let r = fa * 2.0 + local as f64; // BREAK
    black_box((p, s, n, lp));
    r
}

fn main() {
    // panics injected by the debugger must not end the test program silently
    let (ready_tx, ready) = mpsc::channel();
    let (release, wait) = mpsc::channel::<()>();
    let t1 = ready_tx.clone();
    let holder = std::thread::Builder::new().name("holder".into()).spawn(move || {
        let g = LOCK.lock().unwrap(); t1.send(()).unwrap(); wait.recv().unwrap(); *g }).unwrap();
    ready.recv().unwrap();
    let t2 = ready_tx.clone();
    let mallocer = std::thread::Builder::new().name("mallocer".into()).spawn(move || {
        t2.send(()).unwrap();
        while SPIN.load(Ordering::Relaxed) { black_box(vec![1u8; 64]); SPINS.fetch_add(1, Ordering::Relaxed); } }).unwrap();
    ready.recv().unwrap();
    let (mut rd, wr) = std::io::pipe().unwrap();
    let reader = std::thread::Builder::new().name("reader".into()).spawn(move || {
        ready_tx.send(()).unwrap();
        let mut b = Vec::new(); let r = rd.read_to_end(&mut b); format!("{r:?}") }).unwrap();
    ready.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(50));

    let p = Point { x: 4, y: -2 };
    let s = Shape::Circle { c: p.clone(), r: 1.5 };
    let n = Shape::Named("héllo".into(), vec![Point { x: 1, y: 2 }, Point { x: 3, y: 4 }]);
    let lp = LibPoint::new(3, -9);
    let v = vec![10u64, 20, 30];
    let mut m = HashMap::new(); m.insert("k", 1u8);
    let mut acc = 0.1f64;
    for i in 0..3 { acc = acc * 1.0000001 + stop_here(&p, &s, &n, &lp, &v, acc) * i as f64; }
    SPIN.store(false, Ordering::Relaxed);
    let spun = mallocer.join().is_ok() && SPINS.load(Ordering::Relaxed) > 0;
    release.send(()).unwrap();
    let held = holder.join().unwrap();
    drop(wr);
    let read = reader.join().unwrap();
    println!("{acc:?} {p:?} {s:?} {n:?} {lp:?} {} {m:?}", lp.touch());
    println!("{} {} {:?} {} {} {} {} {}", add(1, 2), addf(1.0, 2.0), big(1), boom(1), takes_lock(), calls_helper(3), allocs(4), lp.norm1());
    println!("panicking={} ltb={}", am_panicking(), lock_then_boom(1));
    println!("held={held} spun={spun} read={read} bump={}", applib::bump());
}
