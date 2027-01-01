//! Programs of `question_marks` for optimized code: one that calls an optimized library, and one
//! with a value that the compiler did not store where the debug information says it is.

/// The library of [`SHOP`]: a workspace member or dependency that is built with optimization.
pub(super) const STORE: &str = r"use std::hint::black_box;

#[derive(Debug, Clone)]
pub struct ParseError { pub offset: usize }

#[derive(Debug)]
pub struct Digit(pub usize);

impl From<Digit> for ParseError
{
    #[inline(never)]
    fn from(digit: Digit) -> Self
    {
        Self { offset: black_box(digit.0) }
    }
}

#[inline(never)]
fn digit(text: &[u8], at: usize, radix: u32) -> Result<u32, Digit>
{
    black_box(text[at] as char).to_digit(radix).ok_or(Digit(at))
}

#[inline(never)]
pub fn decimal(text: &[u8]) -> Result<u64, ParseError>
{
    let mut value = 0;
    for at in 0..text.len() {
        value = value * 10 + u64::from(digit(text, at, 10)?); // BREAK: decimal
    }
    Ok(value)
}

#[inline(never)]
pub fn hexadecimal(text: &[u8]) -> Result<u64, ParseError>
{
    let mut value = 0;
    for at in 0..text.len() {
        value = value * 16 + u64::from(digit(text, at, 16)?); // BREAK: hexadecimal
    }
    Ok(value)
}

/// Returns the first error when both fail. Optimized, it has only `x0` of what `hexadecimal`
/// returned in what it returns itself.
#[inline(never)]
pub fn number(text: &[u8]) -> Result<u64, ParseError>
{
    match decimal(text) {
        Ok(value) => Ok(value),
        Err(first) => hexadecimal(text).map_err(|_| first),
    }
}
";

/// Is not optimized.
pub(super) const SHOP: &str = r#"#[derive(Debug)]
pub struct Shop(pub store::ParseError);

impl From<store::ParseError> for Shop
{
    fn from(error: store::ParseError) -> Self
    {
        Self(error)
    }
}

#[inline(never)]
fn price(text: &[u8]) -> Result<u64, Shop>
{
    let value = store::number(text)?; // BREAK: price
    Ok(value + 1)
}

#[inline(never)]
fn plain(text: &[u8]) -> Result<u64, Shop>
{
    let value = store::decimal(text)?; // BREAK: plain
    Ok(value + 1)
}

#[inline(never)]
fn total(text: &[u8]) -> Result<u32, Shop>
{
    let value = plain(text)?; // BREAK: total
    Ok(value as u32)
}

fn main()
{
    println!("{:?} {:?}", price(b"1bz"), total(b"1bz"));
}
"#;

/// Issue #1571: at opt-level `s` the last 8 bytes of the error are in a register when it gets to
/// the `?`, and the debug information says that it is on the stack.
pub(super) const STALE: &str = r"use std::hint::black_box;

#[derive(Debug)]
pub struct Other(u32);

#[derive(Debug)]
pub enum Inner { X { id: u32 }, Y(Box<str>) }

#[derive(Debug)]
pub struct Fail { inner: Inner, at: u32 }

fn fail(n: u32) -> Fail
{
    Fail { inner: Inner::X { id: n }, at: n }
}

#[derive(Debug)]
pub enum Any { Other(Other), Fail(Fail) }

impl From<Fail> for Any
{
    #[inline(always)]
    fn from(fail: Fail) -> Self
    {
        Self::Fail(fail)
    }
}

#[inline(never)]
fn leaf(n: u32, bad: bool) -> Result<[u64; 6], Fail>
{
    if black_box(bad) { Err(fail(n)) } else { Ok([n as u64; 6]) }
}

fn pass(n: u32, k: u32) -> Result<u32, Any>
{
    let value = (|| { let x = leaf(n, k == 0)?; black_box(&x); Ok::<u32, Any>(n) })()?;
    black_box(&value);
    Ok(n)
}

fn main()
{
    let result = pass(200, 0);
    black_box(&result);
}
";
