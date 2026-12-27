//! A program that calls or jumps to an address that holds no code (issue #1401).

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

/// The program, built in a scratch directory.
#[derive(Debug)]
pub struct BadCall
{
    path: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl BadCall
{
    /// Build the program at `opt_level` in a scratch directory removed when the test ends.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, opt_level: &str) -> Self
    {
        let directory = scratch::create_dir("ferros-bad-call");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let path = directory.join("main.rs");
        write(&path, MAIN);
        let source = path.to_str().expect("UTF-8 path");
        rustc(&directory, "app", source, "bin", &[&format!("-Copt-level={opt_level}")]);
        let app = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        Self {
            path,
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
        find_marker(MAIN, marker).unwrap_or_else(|error| panic!("{}: {error:?}", self.path.display()))
    }
}
