//! An optimized program whose `f32` and `f64` variables live in registers (issue #1407).

use std::path::PathBuf;

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The program's `main.rs`. `mix` and its call are those of the issue. Without arguments it
/// runs to its end; `spin` waits in a loop for SIGUSR1.
const MAIN: &str = r#"use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};

extern "C" {
    fn signal(number: i32, handler: extern "C" fn(i32)) -> usize;
}

struct Point
{
    x: f32,
    y: f32,
}

#[inline(never)]
fn mix(a: f64, b: f32) -> f64
{
    let c = a * 2.5;
    let d = b * 0.5;
    println!("hello"); // BREAK: mix
    c + d as f64
}

/// The values are computed before the call to `println!` and used after it.
#[inline(never)]
fn special(infinity: f64, zero: f64, minus: f64, single: f32) -> f64
{
    let not_a_number = infinity - infinity;
    let negative_zero = zero * minus;
    let positive_infinity = single * f32::INFINITY;
    println!("special"); // BREAK: special
    not_a_number + 1.0 / negative_zero + positive_infinity as f64
}

#[inline(never)]
fn point(p: Point, scale: f32) -> f32
{
    let q = Point { x: p.x * scale, y: p.y + scale };
    println!("point"); // BREAK: point
    q.x + q.y
}

/// Keeps so many values across a call that it must save its caller's registers.
#[inline(never)]
fn busy(seed: f64) -> f64
{
    let a = seed * 2.0;
    let b = seed * 3.0;
    let c = seed * 4.0;
    let d = seed * 5.0;
    println!("busy"); // BREAK: busy
    (a + b) * (c - d) / (seed + a * b)
}

/// `kept` is needed after the call, `lost` only as its argument.
#[inline(never)]
fn outer(x: f64) -> f64
{
    let kept = x * 3.0;
    let lost = x + 0.5;
    let result = busy(lost); // BREAK: outer_call
    result + kept
}

static HANDLED: AtomicBool = AtomicBool::new(false);

#[inline(never)]
extern "C" fn on_signal(number: i32)
{
    HANDLED.store(number != 0, Ordering::SeqCst); // BREAK: handler
}

/// Makes no call, so its variables stay in registers that a call may change.
#[inline(never)]
fn spin(start: f64, step: f64) -> f64
{
    let mut sum = start;
    let third = step * 3.0;
    while !HANDLED.load(Ordering::Relaxed) {
        sum = sum * 0.5 + third; // BREAK: spin
    }
    sum
}

fn main()
{
    if std::env::args().nth(1).as_deref() == Some("spin") {
        unsafe { signal(30, on_signal) };
        println!("{}", spin(black_box(1.0), black_box(1.0)));
        return;
    }
    let n = black_box(1.0_f64);
    println!("{}", mix(n + 0.25, n as f32 + 1.0));
    println!("{}", special(f64::INFINITY * n, n - 1.0, -n, n as f32));
    println!("{}", point(Point { x: n as f32, y: 2.0 * n as f32 }, 1.5 * n as f32));
    println!("{}", outer(n));
}
"#;

/// The program, built in a scratch directory.
#[derive(Debug)]
pub struct FloatRegisters
{
    path: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl FloatRegisters
{
    /// Build the program at `opt-level` 3 in a scratch directory removed when the test ends.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext) -> Self
    {
        let directory = scratch::create_dir("ferros-float-registers");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let path = directory.join("main.rs");
        write(&path, MAIN);
        rustc(
            &directory,
            "app",
            path.to_str().expect("UTF-8 path"),
            "bin",
            &["-Copt-level=3"],
        );
        let app = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        Self {
            path,
            fixture: Fixture::from_built("float_registers", Box::leak(app.into_boxed_str())),
        }
    }

    /// The path of `main.rs` and the line of `marker` in it.
    ///
    /// # Panics
    /// Panics if the marker does not exist.
    #[must_use]
    pub fn location(&self, marker: &str) -> (String, u32)
    {
        let line = find_marker(MAIN, marker).unwrap_or_else(|error| panic!("{marker}: {error:?}"));
        (self.path.to_str().expect("UTF-8 path").to_owned(), line)
    }
}
