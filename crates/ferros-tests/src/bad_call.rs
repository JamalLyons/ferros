//! Programs that call or jump to an address that holds no code, or pass a bad pointer to a
//! library function (issue #1401).

use std::path::PathBuf;

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The program's `main.rs`: `app <how> <address>`. An address of `data` is that of a static.
const MAIN: &str = r#"use std::hint::black_box;

static DATA: [u64; 4] = [1, 2, 3, 4];
static mut WRITABLE: [u64; 4] = [1, 2, 3, 4];

struct Plugin
{
    start: *const (),
}

fn pointer(plugin: &Plugin) -> fn()
{
    unsafe { std::mem::transmute_copy(&plugin.start) }
}

#[inline(never)]
fn call_start(plugin: &Plugin)
{
    pointer(plugin)(); // BREAK: call
    println!("started");
}

#[inline(never)]
fn tail_start(plugin: &Plugin)
{
    pointer(plugin)() // BREAK: tail
}

#[inline(never)]
fn helper() -> u64
{
    black_box(1)
}

/// Not a call: the link register still holds the return address of the call to `helper`.
#[inline(never)]
fn jump_start(plugin: &Plugin)
{
    helper();
    unsafe { std::arch::asm!("br x8", in("x8") plugin.start) };
    println!("jumped");
}

#[inline(never)]
fn load(how: &str, plugin: &Plugin)
{
    match how {
        "call" => call_start(plugin), // BREAK: load_call
        "tail" => tail_start(plugin), // BREAK: load_tail
        _ => jump_start(plugin),
    }
    println!("loaded");
}

fn main()
{
    let args: Vec<String> = std::env::args().collect();
    let start = match args[2].as_str() {
        "data" => DATA.as_ptr() as usize,
        "writable" => (&raw const WRITABLE) as usize,
        "heap" => Box::leak(Box::new([1u64; 4])).as_ptr() as usize,
        address => address.parse().unwrap(),
    };
    load(&args[1], &Plugin { start: start as *const () });
}
"#;

/// The `main.rs` of the second program: `app <what> <size>`, which passes address 0x1000 on.
const MEMORY: &str = r#"use std::ffi::{c_char, c_int, c_void};
use std::hint::black_box;

extern "C" {
    fn memcmp(first: *const u8, second: *const u8, size: usize) -> c_int;
    fn strcmp(first: *const u8, second: *const u8) -> c_int;
    fn strlen(text: *const u8) -> usize;
    fn snprintf(text: *mut u8, size: usize, format: *const c_char, ...) -> c_int;
    fn mmap(at: *mut c_void, size: usize, access: c_int, flags: c_int, file: c_int, offset: i64) -> *mut c_void;
    fn mprotect(at: *mut c_void, size: usize, access: c_int) -> c_int;
    fn sys_icache_invalidate(at: *mut c_void, size: usize);
}

/// A leaf: optimized, it has no frame and loads in a loop.
#[inline(never)]
fn sum(numbers: *const u64, count: usize) -> u64
{
    let mut sum = 0;
    for index in 0..count {
        sum += unsafe { *numbers.wrapping_add(index) }; // BREAK: sum
    }
    sum
}

/// `ldr x0, [x0]` and `ret` in memory that belongs to no image.
unsafe fn generated() -> extern "C" fn(*const u8) -> u64
{
    let page = mmap(std::ptr::null_mut(), 16384, 3, 0x1002, -1, 0);
    page.cast::<[u32; 2]>().write([0xf940_0000, 0xd65f_03c0]);
    assert_eq!(mprotect(page, 16384, 5), 0);
    sys_icache_invalidate(page, 8);
    std::mem::transmute(page)
}

#[inline(never)]
unsafe fn work(what: &str, size: usize, good: *mut u8, bad: *mut u8)
{
    match what {
        "copy_to" => std::ptr::copy_nonoverlapping(good, bad, size), // BREAK: copy_to
        "copy_from" => std::ptr::copy_nonoverlapping(bad, good, size), // BREAK: copy_from
        "fill" => std::ptr::write_bytes(bad, 1, size), // BREAK: fill
        "zero" => std::ptr::write_bytes(bad, 0, size), // BREAK: zero
        "memcmp_first" => drop(black_box(memcmp(bad, good, size))), // BREAK: memcmp_first
        "memcmp_second" => drop(black_box(memcmp(good, bad, size))), // BREAK: memcmp_second
        "strcmp_first" => drop(black_box(strcmp(bad, good))), // BREAK: strcmp_first
        "strcmp_second" => drop(black_box(strcmp(good, bad))), // BREAK: strcmp_second
        "strlen" => drop(black_box(strlen(bad))), // BREAK: strlen
        "snprintf" => drop(black_box(snprintf(good, size, c"%s".as_ptr(), bad))), // BREAK: snprintf
        "sum" => drop(black_box(sum(bad.cast(), size))), // BREAK: call_sum
        "generated" => drop(black_box(generated()(bad))),
        _ => unreachable!(),
    }
    println!("done");
}

fn main()
{
    let args: Vec<String> = std::env::args().collect();
    let size: usize = args[2].parse().unwrap();
    let mut good = vec![1u8; 1024];
    let bad = black_box(0x1000usize) as *mut u8;
    if args[1] == "in_main" {
        unsafe { std::ptr::copy_nonoverlapping(good.as_ptr(), bad, size) }; // BREAK: in_main
    }
    unsafe { work(&args[1], size, good.as_mut_ptr(), bad) }; // BREAK: call_work
}
"#;

/// One of the programs, built in a scratch directory.
#[derive(Debug)]
pub struct BadCall
{
    path: PathBuf,
    source: &'static str,
    /// The built program.
    pub fixture: Fixture,
}

impl BadCall
{
    /// Build the program that calls a bad pointer, at `opt_level`, in a scratch directory
    /// removed when the test ends.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, opt_level: &str) -> Self
    {
        Self::build_source(t, opt_level, MAIN)
    }

    /// As [`build`](Self::build), the program that passes a bad pointer to a function.
    ///
    /// # Panics
    /// As [`build`](Self::build).
    #[must_use]
    pub fn build_memory(t: &TestContext, opt_level: &str) -> Self
    {
        Self::build_source(t, opt_level, MEMORY)
    }

    fn build_source(t: &TestContext, opt_level: &str, program: &'static str) -> Self
    {
        let directory = scratch::create_dir("ferros-bad-call");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let path = directory.join("main.rs");
        write(&path, program);
        let source = path.to_str().expect("UTF-8 path");
        rustc(&directory, "app", source, "bin", &[&format!("-Copt-level={opt_level}")]);
        let app = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        Self {
            path,
            source: program,
            fixture: Fixture::from_built("bad_call", Box::leak(app.into_boxed_str())),
        }
    }

    /// The line of `marker`.
    ///
    /// # Panics
    /// Panics if the marker does not exist.
    #[must_use]
    pub fn line(&self, marker: &str) -> u32
    {
        find_marker(self.source, marker).unwrap_or_else(|error| panic!("{}: {error:?}", self.path.display()))
    }
}
