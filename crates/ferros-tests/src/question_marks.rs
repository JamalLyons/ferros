//! A program that passes errors up with `?`, built at a chosen `opt-level`, and a library it
//! loads that does too (issue #1529).

mod cleanups;
mod mixed;
mod plugin;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::LazyLock;

use self::plugin::{C_HOST, LIBRARY};
use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The program.
static PROGRAM: LazyLock<String> = LazyLock::new(|| [MAIN, cleanups::CLEANUPS].concat());

const MAIN: &str = r#"use std::ffi::{CString, c_char, c_int, c_void};
use std::future::Future;
use std::hint::black_box;
use std::pin::Pin;
use std::task::{Context, Poll, Waker};

#[derive(Debug, Clone)]
pub struct Low(pub u32);

#[derive(Debug)]
pub struct High(pub Low);

impl From<Low> for High
{
    #[inline(never)]
    fn from(low: Low) -> Self
    {
        Self(low)
    }
}

/// Fails without `?` for anything but 0.
#[inline(never)]
fn fail(n: u32) -> Result<u32, Low>
{
    if black_box(n) > 0 { Err(Low(n)) } else { Ok(0) }
}

#[inline(never)]
fn read(n: u32) -> Result<u32, Low>
{
    let twice = n * 2;
    let value = fail(n)?; // BREAK: read
    Ok(value + black_box(twice))
}

#[inline(never)]
fn load(n: u32) -> Result<u32, High>
{
    let value = read(n)?; // BREAK: load
    Ok(value + black_box(1))
}

#[inline(never)]
fn open(n: u32) -> Result<u32, String>
{
    let value = load(n) // BREAK: open
        .map_err(|high| format!("{high:?}"))?;
    Ok(value + black_box(1))
}

fn steps()
{
    let before = black_box(1); // BREAK: before
    let result = open(black_box(5)); // BREAK: call_open
    let after = black_box(before + 1); // BREAK: after
    println!("{} {after}", result.is_err()); // BREAK: print
}

/// Passes an error up and becomes this program anew, with `steps`.
fn replace_program()
{
    use std::os::unix::process::CommandExt;

    let _ = black_box(read(1));
    let program = std::env::current_exe().expect("the program's path");
    let error = std::process::Command::new(program).arg("steps").args(std::env::args().skip(2)).exec();
    panic!("{error}");
}

/// Passes an error up and becomes the program named first, with `steps`.
fn become_another()
{
    use std::os::unix::process::CommandExt;

    let _ = black_box(read(1));
    let mut next = std::process::Command::new(std::env::args().nth(2).unwrap()); // BREAK: next
    let error = next.arg("steps").args(std::env::args().skip(3)).exec();
    panic!("{error}");
}

// ---- What must not be taken for an error ----

macro_rules! fine {
    ($name:ident, $value:ty, $error:ty, $ok:expr, $err:expr) => {
        #[inline(never)]
        fn $name(n: u32) -> Result<u64, $error>
        {
            #[inline(never)]
            fn make(n: u32) -> Result<$value, $error>
            {
                if black_box(n) > 1000 { Err($err) } else { Ok($ok) }
            }
            let first = make(n)?;
            black_box(&first);
            let inline: Result<u32, $error> = if n > 1000 { Err($err) } else { Ok(n) };
            let mut sum = u64::from(inline?);
            for index in 0..3 {
                let step: Result<u32, $error> = if black_box(n) > 1000 { Err($err) } else { Ok(index) };
                sum += u64::from(step?);
            }
            Ok(sum)
        }
    };
}
fine!(fine_numbers, u32, u32, 1, 2);
fine!(fine_bools, bool, bool, true, false);
fine!(fine_units, (), (), (), ());
fine!(fine_bytes, u8, u64, 1, 2);
fine!(fine_floats, f64, u32, 1.0, 2);
fine!(fine_strings, String, String, "a".to_owned(), "b".to_owned());
fine!(fine_arrays, [u64; 5], [u64; 4], [1; 5], [2; 4]);
fine!(fine_boxes, Box<u32>, Box<dyn std::error::Error>, Box::new(1), "b".into());
fine!(fine_errors, (), std::io::Error, (), std::io::Error::other("b"));
fine!(fine_lows, &'static str, Low, "a", Low(1));

#[inline(never)]
fn nothing(value: Option<u32>) -> Option<u32>
{
    let value = value?;
    Some(value + black_box(1))
}

/// `?` in a function that returns a `Poll` is `Poll`'s.
struct Polled;

impl Future for Polled
{
    type Output = Result<u32, Low>;

    #[inline(never)]
    fn poll(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Self::Output>
    {
        let value = fail(3)?;
        Poll::Ready(Ok(value))
    }
}

#[inline(never)]
fn returned(n: u32) -> Result<u32, Low>
{
    if black_box(n) > 0 {
        return Err(Low(n));
    }
    match fail(n) {
        Ok(value) => Ok(value + 1),
        Err(error) => Err(error),
    }
}

fn fine()
{
    for n in 0..4 {
        let sum = [
            fine_numbers(n).unwrap(),
            fine_bools(n).unwrap(),
            fine_units(n).unwrap(),
            fine_bytes(n).unwrap(),
            fine_floats(n).unwrap(),
            fine_strings(n).unwrap(),
            fine_arrays(n).unwrap(),
            fine_boxes(n).unwrap(),
            fine_errors(n).unwrap(),
            fine_lows(n).unwrap(),
        ];
        black_box(sum);
    }
    let results = (nothing(black_box(None)), run(Polled), returned(4));
    println!("{results:?}");
}

// ---- Async ----

async fn leaf(n: u32) -> Result<u32, Low>
{
    fail(n)
}

async fn fetch(n: u32) -> Result<u32, Low>
{
    let value = leaf(n).await?; // BREAK: fetch
    Ok(value + black_box(1))
}

async fn serve(n: u32) -> Result<u32, High>
{
    let first = fetch(0).await?;
    let value = fetch(n + first - 1).await?; // BREAK: serve
    Ok(value + black_box(1))
}

fn run<F: Future>(future: F) -> F::Output
{
    let mut future = std::pin::pin!(future);
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return value;
        }
    }
}

// ---- Errors that have nothing to do with each other ----

/// An error that was dropped, then one that reads the same and was not made by `?`.
#[inline(never)]
fn dropped() -> Result<u32, Low>
{
    let _ = black_box(read(1));
    let value = fail(1)?; // BREAK: dropped
    Ok(value + black_box(1))
}

#[inline(never)]
fn step(n: u32) -> Result<u32, Low>
{
    if n == 1 { read(1) } else { fail(n) }
}

/// The first error is handled in the expression that the second one fails.
#[inline(never)]
fn again(n: u32) -> Result<u32, Low>
{
    let value = step(n).or_else(|low| if n == 1 { Ok(0) } else { Err(low) })?; // BREAK: again
    Ok(value + black_box(1))
}

#[inline(never)]
fn either(first: bool) -> Result<u32, Low>
{
    if first { read(70) } else { fail(70) }
}

/// Called twice, it has the same stack address and fails in the same expression with an error
/// that reads the same. Only where it was called from tells the two apart.
#[inline(never)]
fn same_address(first: bool) -> Result<u32, Low>
{
    let value = either(first).or_else(|low| if first { Ok(0) } else { Err(low) })?; // BREAK: same_address
    Ok(value + black_box(1))
}

/// Handles an error and fails on its own, so its caller's `?` passes on another one.
#[inline(never)]
fn instead(n: u32) -> Result<u32, Low>
{
    let _ = black_box(read(n));
    Err(Low(n + 1))
}

#[inline(never)]
fn replaced(n: u32) -> Result<u32, Low>
{
    let value = instead(n)?; // BREAK: replaced
    Ok(value + black_box(1))
}

/// Passes an error on without `?`.
#[inline(never)]
fn hand_on(n: u32) -> Result<u32, Low>
{
    read(n)
}

#[inline(never)]
fn through(n: u32) -> Result<u32, Low>
{
    let value = hand_on(n)?; // BREAK: through
    Ok(value + black_box(1))
}

/// The error that fails the expression is not the one that was handled in it.
#[inline(never)]
fn instead_of(n: u32) -> Result<u32, Low>
{
    let value = read(n).or_else(|_| fail(n + 1))?; // BREAK: instead_of
    Ok(value + black_box(1))
}

#[inline(never)]
fn instead_of_mapped(n: u32) -> Result<u32, Low>
{
    let value = read(n) // BREAK: instead_of_mapped
        .or_else(|_| fail(n + 1))
        .map_err(|low| Low(low.0 + 100))?;
    Ok(value + black_box(1))
}

/// Handles the error of its argument and fails on its own.
#[inline(never)]
fn recover(result: Result<u32, Low>) -> Result<u32, Low>
{
    result.or(Err(Low(50)))
}

#[inline(never)]
fn recovered(n: u32) -> Result<u32, Low>
{
    let value = recover(read(n)).map_err(|low| Low(low.0 + 100))?; // BREAK: recovered
    Ok(value + black_box(1))
}

/// Every second call passes the error on without `?`.
#[inline(never)]
fn by_turns(depth: u32, n: u32) -> Result<u32, Low>
{
    if depth == 0 {
        let value = fail(n)?; // BREAK: by_turns_first
        return Ok(value + black_box(1));
    }
    if depth % 2 == 1 {
        return by_turns(depth - 1, n);
    }
    let value = by_turns(depth - 1, n)?; // BREAK: by_turns
    Ok(value + black_box(1))
}

fn apart()
{
    for n in 20..22 {
        let _ = black_box(read(n));
    }
    let _ = black_box(dropped());
    for n in 1..3 {
        let _ = black_box(again(n));
    }
    let _ = black_box(replaced(8));
    let _ = black_box(through(9));
    let _ = black_box(instead_of(30));
    let _ = black_box(instead_of_mapped(40));
    let _ = black_box(recovered(45));
    let _ = black_box(by_turns(4, 60));
    let _ = black_box(same_address(true));
    let _ = black_box(same_address(false));
}

// ---- Errors that were converted ----

#[derive(Debug, Clone, Copy)]
pub enum App
{
    Cached(u32),
    Disabled,
}

impl From<Low> for App
{
    fn from(low: Low) -> Self
    {
        Self::Cached(low.0)
    }
}

pub struct Store;

impl Store
{
    /// Converts its error, so what comes out of it does not read as what went in.
    #[inline(never)]
    fn cached(&self, n: u32) -> Result<u32, App>
    {
        let value = fail(n)?; // BREAK: cached
        Ok(value + black_box(1))
    }

    async fn cached_later(&self, n: u32) -> Result<u32, App>
    {
        let value = fail(n)?; // BREAK: cached_later
        Ok(value + black_box(1))
    }
}

/// Gives up on the cache and fails for a reason of its own.
#[inline(never)]
fn look_up(n: u32) -> Result<u32, App>
{
    if let Ok(value) = Store.cached(n) {
        return Ok(value);
    }
    Err(App::Disabled)
}

#[inline(never)]
fn handle(n: u32) -> Result<u32, App>
{
    let value = look_up(n)?; // BREAK: handle
    Ok(value + black_box(1))
}

#[inline(never)]
fn handle_or_else(n: u32) -> Result<u32, App>
{
    let value = Store.cached(n).or_else(|_| Err(App::Disabled))?; // BREAK: handle_or_else
    Ok(value + black_box(1))
}

#[inline(never)]
fn handle_ok_or(n: u32) -> Result<u32, App>
{
    let value = Store.cached(n).ok().ok_or(App::Disabled)?; // BREAK: handle_ok_or
    Ok(value + black_box(1))
}

#[inline(never)]
fn handle_match(n: u32) -> Result<u32, App>
{
    let value = match Store.cached(n) { Ok(value) => Ok(value), Err(_) => Err(App::Disabled) }?; // BREAK: handle_match
    Ok(value + black_box(1))
}

/// The error that is put in the place of the first reads the same.
#[inline(never)]
fn handle_alike(n: u32) -> Result<u32, App>
{
    let value = match handle(n) { Ok(value) => Ok(value), Err(_) => Err(App::Disabled) }?; // BREAK: handle_alike
    Ok(value + black_box(1))
}

async fn handle_later(n: u32) -> Result<u32, App>
{
    let value = match Store.cached_later(n).await { Ok(value) => Ok(value), Err(_) => Err(App::Disabled) }?; // BREAK: handle_later
    Ok(value + black_box(1))
}

#[inline(never)]
fn replace(result: Result<u32, App>) -> Result<u32, App>
{
    if result.is_err() { Err(App::Disabled) } else { result }
}

async fn handle_replaced(n: u32) -> Result<u32, App>
{
    let value = replace(Store.cached_later(n).await)?; // BREAK: handle_replaced
    Ok(value + black_box(1))
}

fn converted_apart()
{
    let _ = black_box(handle(1));
    let _ = black_box(handle_or_else(2));
    let _ = black_box(handle_ok_or(3));
    let _ = black_box(handle_match(4));
    let _ = black_box(handle_alike(5));
    let _ = black_box(run(handle_later(6)));
    let _ = black_box(run(handle_replaced(7)));
}

#[inline(never)]
fn pass_on(n: u32) -> Result<u32, App>
{
    let value = Store.cached(n)?; // BREAK: pass_on
    Ok(value + black_box(1))
}

#[inline(never)]
fn pass_on_mapped(n: u32) -> Result<u32, String>
{
    let value = Store.cached(n).map(|value| value + 1).map_err(|app| format!("{app:?}"))?; // BREAK: pass_on_mapped
    Ok(value + black_box(1))
}

async fn pass_on_later(n: u32) -> Result<u32, String>
{
    let value = Store.cached_later(n).await.map_err(|app| format!("{app:?}"))?; // BREAK: pass_on_later
    Ok(value + black_box(1))
}

fn converted_together()
{
    let _ = black_box(pass_on(1));
    let _ = black_box(pass_on_mapped(2));
    let _ = black_box(run(pass_on_later(3)));
}

#[derive(Debug, Clone)]
pub struct Big(pub [u64; 4]);

#[derive(Debug)]
pub enum Kind
{
    Big(Big),
    Number(u32),
}

impl From<Big> for Kind
{
    fn from(big: Big) -> Self
    {
        Self::Big(big)
    }
}

impl From<u32> for Kind
{
    fn from(number: u32) -> Self
    {
        Self::Number(number ^ 3)
    }
}

#[inline(never)]
fn fail_number(n: u32) -> Result<u32, u32>
{
    if black_box(n) > 9 { Err(n) } else { Ok(n) }
}

fn fail_big(n: u32) -> Result<u32, Big>
{
    if black_box(n) > 9 { Err(Big([u64::from(n); 4])) } else { Ok(n) }
}

/// Optimized, the conversion is at the very place of the `?`.
#[inline(never)]
fn number(n: u32) -> Result<u32, Kind>
{
    let value = fail_number(n)?; // BREAK: number
    Ok(value + black_box(1))
}

/// Optimized, the two `?` have one end, which a thread comes to after its own one's start.
#[inline(never)]
fn two_ends(n: u32) -> Result<u32, Kind>
{
    let first = fail_big(black_box(0))?;
    let value = fail_big(n)?; // BREAK: two_ends
    Ok(value + first)
}

/// Called twice from one place, it fails at one `?` and then at the other.
#[inline(never)]
fn by_choice(n: u32, big: bool) -> Result<u32, Kind>
{
    let first = fail_big(if big { n } else { 0 })?; // BREAK: by_choice_big
    let value = fail_number(n)?; // BREAK: by_choice_number
    Ok(value + first)
}

fn inlined()
{
    for big in [true, false] {
        let _ = black_box(by_choice(10, big));
    }
    for n in 10..12 {
        let _ = black_box(number(n));
        let _ = black_box(two_ends(n));
    }
}

// Each changes the type of the value, so that an optimized build keeps its `?`.

#[inline(never)]
fn wide(n: u32) -> Result<u64, Low>
{
    let value = fail(n)?; // BREAK: wide
    Ok(u64::from(value) + 1)
}

#[inline(never)]
fn wider(n: u32) -> Result<(u64, u64), Low>
{
    let value = wide(n)?; // BREAK: wider
    Ok((value, value))
}

#[inline(never)]
fn fail_big_apart(n: u32) -> Result<u32, Big>
{
    fail_big(n)
}

#[inline(never)]
fn wide_big(n: u32) -> Result<u64, Big>
{
    let value = fail_big_apart(n)?; // BREAK: wide_big
    Ok(u64::from(value) + 1)
}

#[inline(never)]
fn wider_big(n: u32) -> Result<(u64, u64), Big>
{
    let value = wide_big(n)?; // BREAK: wider_big
    Ok((value, value))
}

#[inline(never)]
fn wide_either(first: bool) -> Result<u64, Low>
{
    if first { wide(70) } else if black_box(first) { Ok(0) } else { Err(Low(70)) }
}

/// As `same_address`.
#[inline(never)]
fn wider_same_address(first: bool) -> Result<(u64, u64), Low>
{
    let value = match wide_either(first) { Err(_) if first => Ok(0), other => other }?; // BREAK: wider_same_address
    Ok((value, value))
}

fn widened()
{
    let _ = black_box(wider(5));
    let _ = black_box(wider_big(60));
    let _ = black_box(wider_same_address(true));
    let _ = black_box(wider_same_address(false));
}

/// Fails more often than is recorded, and then loads a library.
#[inline(never)]
fn convert(n: u32) -> Low
{
    for round in 1..=300 {
        let _ = black_box(number(round + 9));
    }
    let _ = load_plugin(); // BREAK: convert
    Low(black_box(n) + 1)
}

/// Optimized, the call of `convert` returns to the very place of the `?`.
#[inline(never)]
fn finished(n: u32) -> Result<u64, Low>
{
    let value = fail_number(n).map_err(convert)?;
    Ok(u64::from(value) + black_box(1))
}

// ---- Library code ----

#[inline(never)]
fn parse(words: &[&str]) -> Result<Vec<u32>, std::num::ParseIntError>
{
    let numbers = words // BREAK: parse
        .iter()
        .map(|word| {
            let number: u32 = word.parse()?; // BREAK: parse_one
            Ok(number)
        })
        .collect::<Result<Vec<u32>, std::num::ParseIntError>>()?;
    Ok(numbers)
}

#[inline(never)]
fn missing() -> Result<usize, std::io::Error>
{
    let text = std::fs::read_to_string("/no/such/file")?; // BREAK: missing
    Ok(text.len() + black_box(1))
}

// ---- Many ----

#[inline(never)]
fn deep(depth: u32, n: u32) -> Result<u32, Low>
{
    if depth == 0 {
        return read(n);
    }
    let value = deep(depth - 1, n)?; // BREAK: deep
    Ok(value + black_box(1))
}

fn many(count: u32)
{
    let mut failed = 0;
    for n in 1..=count {
        failed += u32::from(read(n).is_err());
    }
    println!("{failed} failed"); // BREAK: many_done
}

fn threads()
{
    let threads: Vec<_> = (1..=4)
        .map(|id| {
            std::thread::spawn(move || {
                for round in 0..8 {
                    assert!(open(id * 100 + round).is_err());
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    println!("joined"); // BREAK: joined
}

static mut WATCHED: u32 = 0;

#[inline(never)]
fn note(n: u32)
{
    // SAFETY: only the main thread is there.
    unsafe { std::ptr::addr_of_mut!(WATCHED).write_volatile(n) }
}

fn watched()
{
    for n in 1..=3 {
        let _ = black_box(open(n)); // BREAK: watched
        note(n);
    }
}

// ---- A library loaded later ----

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// Load the library in the directory named first, and give its function.
fn load_plugin() -> extern "C" fn(u32) -> u32
{
    let path = CString::new(format!("{}/libplugin.dylib", std::env::args().nth(2).unwrap())).unwrap();
    // SAFETY: both strings end with a NUL, and the function has this type.
    unsafe {
        let handle = dlopen(path.as_ptr(), 2);
        assert!(!handle.is_null());
        std::mem::transmute(dlsym(handle, c"plugin_entry".as_ptr()))
    }
}

fn plugin()
{
    println!("{}", load_plugin()(6)); // BREAK: plugin_called
}

unsafe extern "C" {
    fn fork() -> c_int;
    fn waitpid(pid: c_int, status: *mut c_int, options: c_int) -> c_int;
    fn _exit(status: c_int) -> !;
}

/// The child fails eleven times and ends with that number.
fn forked()
{
    // SAFETY: there is one thread, and the child only ends.
    let status = unsafe {
        let pid = fork();
        if pid == 0 {
            _exit((1..=11).filter(|n| read(*n).is_err()).count() as c_int);
        }
        let mut status = 0;
        // A signal can end the wait early.
        while waitpid(pid, &mut status, 0) != pid {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        status
    };
    println!("child {status:#x}, parent {}", read(12).is_err());
}

/// Has more variables than are recorded.
#[inline(never)]
fn crowded(n: u32) -> Result<(), Low>
{
    let (v0, v1, v2, v3, v4, v5, v6, v7) = (n + 0, n + 1, n + 2, n + 3, n + 4, n + 5, n + 6, n + 7);
    let (v8, v9, v10, v11, v12, v13, v14, v15) = (n + 8, n + 9, n + 10, n + 11, n + 12, n + 13, n + 14, n + 15);
    let (v16, v17, v18, v19, v20, v21, v22, v23) = (n + 16, n + 17, n + 18, n + 19, n + 20, n + 21, n + 22, n + 23);
    let (v24, v25, v26, v27, v28, v29, v30, v31) = (n + 24, n + 25, n + 26, n + 27, n + 28, n + 29, n + 30, n + 31);
    let (v32, v33, v34, v35, v36, v37, v38, v39) = (n + 32, n + 33, n + 34, n + 35, n + 36, n + 37, n + 38, n + 39);
    fail(n)?; // BREAK: crowded
    black_box((v0, v1, v2, v3, v4, v5, v6, v7));
    black_box((v8, v9, v10, v11, v12, v13, v14, v15));
    black_box((v16, v17, v18, v19, v20, v21, v22, v23));
    black_box((v24, v25, v26, v27, v28, v29, v30, v31));
    black_box((v32, v33, v34, v35, v36, v37, v38, v39));
    Ok(())
}

/// Fails for as long as the file named first is there.
fn busy()
{
    let gate = std::env::args().nth(2).unwrap();
    println!("busy");
    while std::path::Path::new(&gate).exists() {
        let _ = black_box(open(1));
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    println!("done");
}

fn main()
{
    let mode = std::env::args().nth(1).unwrap_or_default();
    match mode.as_str() {
        "steps" => steps(),
        "replaced" => replace_program(),
        "become" => become_another(),
        "fine" => fine(),
        "async" => println!("{:?}", run(serve(4)).is_err()),
        "apart" => apart(),
        "converted_apart" => converted_apart(),
        "converted_together" => converted_together(),
        "inlined" => inlined(),
        "widened" => widened(),
        "cleanups" => cleanups(),
        "small" => small(),
        "large" => large(),
        "unrolled" => unrolled(black_box(7)),
        "inline_ends" => println!("{}", inline_ends(1, 0) + inline_ends(1, 1)),
        "finished" => println!("{}", finished(20).is_err()),
        "library" => println!("{:?} {:?}", parse(&["1", "x"]).is_err(), missing().is_err()),
        "many" => many(300),
        "deep" => println!("{:?}", deep(12, 3).is_err()),
        "threads" => threads(),
        "watched" => watched(),
        "plugin" => plugin(),
        "forked" => forked(),
        "busy" => busy(),
        "crowded" => println!("{}", crowded(3).is_err()),
        _ => unreachable!("{mode}"),
    }
}
"#;

/// The program and its library, built in a scratch directory.
#[derive(Debug)]
pub struct QuestionMarks
{
    directory: PathBuf,
    /// The built program. Its first argument says what it does.
    pub fixture: Fixture,
}

impl QuestionMarks
{
    /// Build both with `flags` in a scratch directory removed when the test ends.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, flags: &[&str]) -> Self
    {
        Self::build_crates(t, vec![("app", &PROGRAM, "bin", flags)])
    }

    /// Build a program without optimization, and the library it calls at `opt_level`. Its
    /// functions are in the crate `store`.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build_with_optimized_library(t: &TestContext, opt_level: &str) -> Self
    {
        let level = format!("-Copt-level={opt_level}");
        let store = ("store", mixed::STORE, "rlib", &[level.as_str()][..]);
        let shop = ("app", mixed::SHOP, "bin", &["--extern=store=libstore.rlib"][..]);
        Self::build_crates(t, vec![store, shop])
    }

    /// Build a program with an error that is not where the debug information says.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build_with_stale_slot(t: &TestContext) -> Self
    {
        Self::build_crates(t, vec![("app", mixed::STALE, "bin", &["-Copt-level=s"])])
    }

    /// Each crate as its name, source, kind and flags. `app` is the program.
    fn build_crates(t: &TestContext, crates: Vec<(&str, &str, &str, &[&str])>) -> Self
    {
        let directory = scratch::create_dir("ferros-question-marks");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        for (name, text, kind, flags) in crates {
            let path = directory.join(format!("{name}.rs"));
            write(&path, text);
            rustc(&directory, name, path.to_str().expect("UTF-8 path"), kind, flags);
        }
        let app = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        Self {
            directory,
            fixture: Fixture::from_built("question_marks", Box::leak(app.into_boxed_str())),
        }
    }

    /// Build the library that the program loads when it is run with `plugin` and the directory
    /// this returns.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build_library(&self) -> String
    {
        let path = self.directory.join("plugin.rs");
        write(&path, LIBRARY);
        rustc(&self.directory, "plugin", path.to_str().expect("UTF-8 path"), "cdylib", &[]);
        self.directory.to_str().expect("UTF-8 path").to_owned()
    }

    /// Build a program in C with `flags`. It calls the library whose path is its first argument,
    /// if that is one.
    ///
    /// # Panics
    /// Panics if the file cannot be written or `cc` fails.
    #[must_use]
    pub fn build_c_host(&self, flags: &[&str]) -> Fixture
    {
        write(&self.directory.join("host.c"), C_HOST);
        let name = format!("host{}", flags.concat());
        let status = Command::new("cc")
            .current_dir(&self.directory)
            .args(flags)
            .args(["host.c", "-o", &name])
            .status()
            .expect("run cc");
        assert!(status.success(), "cc: {status}");
        let path = self.directory.join(name).to_str().expect("UTF-8 path").to_owned();
        Fixture::from_built("question_marks_host", Box::leak(path.into_boxed_str()))
    }

    /// A file for `busy` to watch, and its path.
    ///
    /// # Panics
    /// Panics if it cannot be written.
    #[must_use]
    pub fn gate(&self) -> String
    {
        let path = self.directory.join("gate");
        fs::write(&path, "").expect("write the gate");
        path.to_str().expect("UTF-8 path").to_owned()
    }

    /// The path of the program's source and the line of `marker` in it.
    ///
    /// # Panics
    /// Panics if the marker does not exist.
    #[must_use]
    pub fn location(&self, marker: &str) -> (String, u32)
    {
        let path = self.directory.join("app.rs");
        (path.to_str().expect("UTF-8 path").to_owned(), Self::line(marker))
    }

    /// The line of `marker` in the program, or in the first of the others that has it.
    ///
    /// # Panics
    /// Panics if the marker does not exist.
    #[must_use]
    pub fn line(marker: &str) -> u32
    {
        find_marker(&PROGRAM, marker)
            .or_else(|_| find_marker(LIBRARY, marker))
            .or_else(|_| find_marker(mixed::STORE, marker))
            .or_else(|_| find_marker(mixed::SHOP, marker))
            .unwrap_or_else(|error| panic!("{marker}: {error:?}"))
    }
}
