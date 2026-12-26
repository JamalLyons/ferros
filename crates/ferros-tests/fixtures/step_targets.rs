//! Calls that `step` must enter although looking their callee up by name fails.
//!
//! `Gate<'<'>` and `Gate<'>'>` carry a bracket character as a const generic argument, so
//! their demangled method names (`<Gate<'<'> as Bump>::bump`) do not parse as paths.
//!
//! - `<Gate<'<'> as Bump>::bump`, a trait-impl method called through a `dyn Bump` (marker
//!   `call_trait`, first line in the callee `in_trait`).
//! - A closure defined in `<Gate<'>'>>::run` and called through `&dyn Fn` (marker
//!   `call_closure`, first line in the callee `in_closure`).
//!
//! It also holds a call line with two line-table statements (issue #580): in `with_owner`,
//! the call of `add` (marker `call_add`, first line in the callee `in_add`, next line
//! `after_add`) passes two struct-field loads while a `String` that needs dropping is live.
//! A debug build gives that line one `is_stmt` row run before the call and another after
//! the unwind-cleanup block, in the same function; a `file:line` breakpoint there resolves
//! to the first only (issue #766).
//!
//! `describe` builds a `String` with `format!` (marker `call_format`, next line
//! `after_format`): the call enters standard-library code with line information
//! (`core::fmt::rt::Argument::new_display`, `alloc::fmt::format`), which `step` runs over
//! by default (issue #782).
//!
//! `demangle` calls `rustc_demangle::demangle`, a dependency's function with line
//! information under Cargo's registry checkout (marker `call_dependency`, next line
//! `after_dependency`): `step` enters it unless the step filter is `deps` (issue #807).
//!
//! `total` sums `values.iter().map(|value| value + 1)` (marker `call_map`, next line
//! `after_map`): `sum` is a standard-library call that the step filter runs over, and it
//! calls the user closure, which `step` stops in (issue #875). `count` calls
//! `values.len()`, a standard-library call that calls no closure (marker `call_len`):
//! `step` runs over it to `after_len`.
//!
//! `collect_bumped` collects `values.iter().map(..)` through a closure of two lines (first
//! line `in_map_closure`, last line `map_closure_last`, closing brace `map_closure_end`; the
//! call is on `call_collect`, its line after `after_collect`). `next` off the closing brace
//! returns into the
//! standard library's iterator frames, which the step filter skips: the step goes on to the
//! closure's next call or, after the last, to `after_collect` (issue #1021).
//!
//! `boost` calls the `#[inline(always)]` `scale` (marker `call_scale`, line in the inlined
//! callee `in_scale`, next line `after_scale`). Its overflow-checked arithmetic leaves, in
//! a debug build, code without a source line in `boost` right after the inlined body:
//! `finish` from `scale` steps on to a line of `boost` (issue #935).
//!
//! `route` calls the `#[inline(always)]` `relay` (marker `call_relay`, next line
//! `after_relay`), which calls `leaf` twice (markers `call_leaf` and `call_leaf_again`, line in
//! the callee `in_leaf`): in a stop in `leaf`, `relay` is an inlined frame of an outer
//! function (issue #1440).

trait Bump
{
    fn bump(&mut self, by: u64) -> u64;
}

struct Gate<const MARK: char>(u64);

impl Bump for Gate<'<'>
{
    #[inline(never)]
    fn bump(&mut self, by: u64) -> u64
    {
        self.0 = self.0.wrapping_add(std::hint::black_box(by)); // BREAK: in_trait
        self.0
    }
}

impl Gate<'>'>
{
    #[inline(never)]
    fn run(&self, value: u64) -> u64
    {
        let offset = self.0;
        let closure = move |value: u64| {
            let doubled = std::hint::black_box(value).wrapping_mul(2); // BREAK: in_closure
            doubled.wrapping_add(offset)
        };
        call(&closure, value)
    }
}

#[inline(never)]
fn call(f: &dyn Fn(u64) -> u64, value: u64) -> u64
{
    f(value) // BREAK: call_closure
}

#[inline(never)]
fn run_trait(target: &mut dyn Bump, by: u64) -> u64
{
    target.bump(by) // BREAK: call_trait
}

struct Point
{
    x: i32,
    y: i32,
}

#[inline(never)]
fn add(a: i32, b: i32) -> i32
{
    let sum = a + b; // BREAK: in_add
    sum
}

#[inline(never)]
fn with_owner()
{
    let name = String::from("ferros");
    let point = Point { x: 3, y: 4 };
    let r = add(point.x, point.y); // BREAK: call_add
    println!("add = {r} {name}"); // BREAK: after_add
}

#[inline(never)]
fn describe(name: &str) -> usize
{
    let label = format!("name = {name}"); // BREAK: call_format
    std::hint::black_box(label.len()) // BREAK: after_format
}

#[cfg(target_os = "macos")]
#[inline(never)]
fn demangle(symbol: &str) -> usize
{
    let name = rustc_demangle::demangle(symbol); // BREAK: call_dependency
    std::hint::black_box(name.to_string().len()) // BREAK: after_dependency
}

#[inline(never)]
fn total(values: &[u64]) -> u64
{
    let sum: u64 = values.iter().map(|value| value + 1).sum(); // BREAK: call_map
    std::hint::black_box(sum) // BREAK: after_map
}

#[inline(never)]
fn collect_bumped(values: &[u64]) -> Vec<u64>
{
    let bumped: Vec<u64> = values
        .iter()
        .map(|value| {
            let bumped = std::hint::black_box(*value) + 1; // BREAK: in_map_closure
            bumped * 2 // BREAK: map_closure_last
        }) // BREAK: map_closure_end
        .collect(); // BREAK: call_collect
    std::hint::black_box(bumped) // BREAK: after_collect
}

#[inline(never)]
fn count(values: &[u64]) -> usize
{
    let doubled = |value: u64| value * 2;
    let len = values.len(); // BREAK: call_len
    std::hint::black_box(len + usize::try_from(doubled(1)).unwrap_or(0)) // BREAK: after_len
}

#[expect(clippy::inline_always, reason = "the fixture needs an inlined frame in a debug build")]
#[inline(always)]
fn scale(value: u64, factor: u64) -> u64
{
    let scaled = value * factor; // BREAK: in_scale
    scaled + 1
}

#[inline(never)]
fn boost(value: u64) -> u64
{
    let boosted = scale(std::hint::black_box(value), 3); // BREAK: call_scale
    std::hint::black_box(boosted) // BREAK: after_scale
}

#[inline(never)]
fn leaf(value: u64) -> u64
{
    std::hint::black_box(value).wrapping_add(5) // BREAK: in_leaf
}

#[expect(clippy::inline_always, reason = "the fixture needs an inlined frame in a debug build")]
#[inline(always)]
fn relay(value: u64) -> u64
{
    let first = leaf(value); // BREAK: call_leaf
    leaf(first) // BREAK: call_leaf_again
}

#[inline(never)]
fn route(value: u64) -> u64
{
    let relayed = relay(std::hint::black_box(value)); // BREAK: call_relay
    std::hint::black_box(relayed) // BREAK: after_relay
}

fn main()
{
    let mut open = Gate::<'<'>(1);
    let a = run_trait(&mut open, 2);
    let b = Gate::<'>'>(7).run(a);
    println!("step targets: {a} {b}");
    with_owner();
    describe("ferros");
    boost(4);
    route(6);
    total(&[1, 2, 3]);
    collect_bumped(&[1, 2, 3]);
    count(&[1, 2, 3]);
    #[cfg(target_os = "macos")]
    demangle("_ZN6ferros4stepE");
}
