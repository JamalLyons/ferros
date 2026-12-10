//! Source-lookup fixture program: line tables and function names, read without a process.
//!
//! Functions:
//! - `main`
//! - `generic_identity` (generic; instantiated for `u64` and `u32`)
//! - `one_line_identity` (generic, written on one line; instantiated for `u64` and `u32`)
//! - `Counter::bump` (inherent method)
//! - `shapes::area` (inside a module)
//! - `always_inlined` (`#[inline(always)]`; inlined into `main` at two call sites)
//! - `with_gap` (a comment-only line between two code lines, just before `after_gap`)
//! - `after_doc_comment` (the doc comment four lines above `in_after_doc_comment` lies
//!   between functions: a lookup there must not slide into the function, issue #785)
//! - `left::twin`, `right::twin` (same function name, each in its own `twin.rs`, so both
//!   the name `twin` and the file `twin.rs` are ambiguous)
//!
//! Markers:
//! - `in_generic`
//! - `one_line_generic`
//! - `in_method`
//! - `in_module`
//! - `in_inlined`
//! - `call_inlined_first`, `call_inlined_second` (the two calls of `always_inlined`)
//! - `before_gap`
//! - `after_gap`
//! - `in_after_doc_comment`

#[inline(never)]
fn generic_identity<T: Copy>(value: T) -> T
{
    std::hint::black_box(value) // BREAK: in_generic
}

// Kept on one line: both instantiations then have rows only for this line, laid out back
// to back in one line-table sequence.
#[rustfmt::skip]
#[inline(never)]
fn one_line_identity<T: Copy>(value: T) -> T { std::hint::black_box(value) } // BREAK: one_line_generic

struct Counter
{
    count: u64,
}

impl Counter
{
    #[inline(never)]
    fn bump(&mut self) -> u64
    {
        self.count = std::hint::black_box(self.count.wrapping_add(1)); // BREAK: in_method
        self.count
    }
}

mod shapes
{
    #[inline(never)]
    pub fn area(width: u64, height: u64) -> u64
    {
        std::hint::black_box(width.wrapping_mul(height)) // BREAK: in_module
    }
}

#[expect(clippy::inline_always, reason = "the fixture needs inlined copies of a function")]
#[inline(always)]
fn always_inlined(value: u64) -> u64
{
    std::hint::black_box(value.wrapping_add(7)) // BREAK: in_inlined
}

#[inline(never)]
fn inline_child(value: u64) -> u64
{
    std::hint::black_box(value) // BREAK: in_inline_child
}

#[expect(clippy::inline_always, reason = "the fixture needs an inlined caller frame")]
#[inline(always)]
fn always_inlined_call(value: u64) -> u64
{
    let value = inline_child(value); // BREAK: call_inline_child
    std::hint::black_box(value)
}

#[path = "symbols/left/twin.rs"]
mod left;
#[path = "symbols/right/twin.rs"]
mod right;

#[inline(never)]
fn with_gap(value: u64) -> u64
{
    let first = std::hint::black_box(value); // BREAK: before_gap
    // This line has no code: a lookup here resolves to `after_gap`.
    std::hint::black_box(first.wrapping_add(1)) // BREAK: after_gap
}

/// A doc comment between functions: no function contains this line.
#[inline(never)]
fn after_doc_comment(value: u64) -> u64
{
    std::hint::black_box(value.wrapping_mul(3)) // BREAK: in_after_doc_comment
}

fn main()
{
    let wide = generic_identity(std::hint::black_box(1_u64));
    let narrow = generic_identity(std::hint::black_box(2_u32));
    let one_wide = one_line_identity(std::hint::black_box(3_u64));
    let one_narrow = one_line_identity(std::hint::black_box(4_u32));
    let mut counter = Counter { count: 0 };
    let bumped = counter.bump();
    let area = shapes::area(3, 4);
    let first = always_inlined(std::hint::black_box(10)); // BREAK: call_inlined_first
    let second = always_inlined(std::hint::black_box(first)); // BREAK: call_inlined_second
    let gap = with_gap(5);
    let through_inline = always_inlined_call(after_doc_comment(gap));
    let twins = left::twin(6).wrapping_add(right::twin(7));
    let total = wide
        .wrapping_add(u64::from(narrow))
        .wrapping_add(one_wide)
        .wrapping_add(u64::from(one_narrow))
        .wrapping_add(bumped)
        .wrapping_add(area)
        .wrapping_add(second)
        .wrapping_add(through_inline)
        .wrapping_add(twins);
    println!("symbols: {total}");
}
