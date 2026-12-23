//! Debuggee of the Linux spike. The first argument picks a scenario.
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

#[derive(Debug, Clone)]
enum Shape
{
    Circle
    {
        radius: f64,
    },
    Named(String, u32),
}

#[inline(never)]
fn leaf(value: u64) -> u64
{
    let doubled = std::hint::black_box(value) * 2; // LINE leaf_body
    doubled + 1
}

#[inline(never)]
fn middle(value: u64) -> u64
{
    let first = leaf(value); // LINE middle_call
    let second = leaf(first);
    first + second
}

#[inline(never)]
fn values(shapes: &[Shape]) -> usize
{
    let numbers: Vec<u32> = vec![1, 2, 3];
    let text = String::from("hello linux");
    let mut map = HashMap::new();
    map.insert("one", 1u8);
    let guarded = Arc::new(Mutex::new(7i32));
    let boxed: Box<dyn std::fmt::Debug> = Box::new(5u16);
    let maybe = Some(numbers.len());
    std::hint::black_box((&numbers, &text, &map, &guarded, &boxed, &maybe)); // LINE values_body
    shapes.len()
}

#[inline(never)]
fn worker(id: u64) -> u64
{
    let input = std::hint::black_box(id); // LINE worker_body
    thread::sleep(Duration::from_millis(20));
    input * 10
}

fn threads()
{
    let handles: Vec<_> = (1..=4)
        .map(|id| {
            thread::Builder::new()
                .name(format!("spike-worker-number-{id}"))
                .spawn(move || worker(id))
                .unwrap()
        })
        .collect();
    let sum: u64 = handles.into_iter().map(|h| h.join().unwrap()).sum();
    println!("sum {sum}"); // LINE after_join
}

#[inline(never)]
fn thrower(value: u64) -> u64
{
    if std::hint::black_box(value) > 0 {
        panic!("thrown {value}"); // LINE throw
    }
    value
}

#[inline(never)]
fn catcher() -> bool
{
    let caught = std::panic::catch_unwind(|| thrower(std::hint::black_box(5)));
    let failed = std::hint::black_box(caught.is_err()); // LINE after_catch
    failed
}

unsafe extern "C" {
    fn signal(number: i32, handler: usize) -> usize;
    fn raise(number: i32) -> i32;
    fn fork() -> i32;
    fn waitpid(pid: i32, status: *mut i32, options: i32) -> i32;
    fn _exit(code: i32) -> !;
    fn prctl(option: i32, a: usize, b: usize, c: usize, d: usize) -> i32;
}

extern "C" fn on_signal(number: i32)
{
    std::hint::black_box(number); // LINE in_handler
}

#[inline(never)]
fn raiser()
{
    let marker = std::hint::black_box(42u32);
    unsafe { raise(10) };
    std::hint::black_box(marker);
}

fn main()
{
    let scenario = std::env::args().nth(1).unwrap_or_default();
    let shapes = vec![Shape::Circle { radius: 1.5 }, Shape::Named("box".into(), 4)];
    match scenario.as_str() {
        "threads" => threads(),
        "values" => println!("{}", values(&shapes)),
        "panic" => println!("caught {}", catcher()),
        "signal" => {
            unsafe { signal(10, on_signal as *const () as usize) };
            raiser();
            println!("signal done");
        }
        "segv" => unsafe {
            println!("{}", std::ptr::read_volatile(8 as *const u32));
        },
        // The parent holds a breakpoint in `leaf`; the forked child calls it too.
        "fork" => unsafe {
            let pid = fork();
            if pid == 0 {
                leaf(1);
                _exit(7);
            }
            let mut status = 0;
            waitpid(pid, &mut status, 0);
            println!(
                "child status {status:#x} (signal {}, code {})",
                status & 0x7f,
                status >> 8 & 0xff
            );
        },
        "command" => {
            let status = std::process::Command::new("/bin/true").status();
            println!("command: {status:?}");
        }
        "exec" => {
            use std::os::unix::process::CommandExt;
            let me = std::env::current_exe().unwrap();
            println!("exec: {}", std::process::Command::new(me).exec());
        }
        "loop" => {
            unsafe { prctl(0x59616d61, usize::MAX, 0, 0, 0) };
            println!("pid {}", std::process::id());
            let mut total = 0;
            for n in 0..2000 {
                total += middle(n);
                thread::sleep(Duration::from_millis(10));
            }
            println!("{total}");
        }
        _ => println!("{} {:?}", middle(10), shapes),
    }
}
