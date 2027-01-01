//! A program whose `?` hands errors on, built at a chosen `opt-level` (issue #1528).

use std::path::PathBuf;

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

const MAIN: &str = r#"use std::convert::Infallible;
use std::hint::black_box;

#[derive(Debug)]
pub enum Fail
{
    Code(u32),
    Text(String),
    Gone,
}

#[derive(Debug)]
pub struct Nothing;

/// Its one-byte tags start again after 256 variants, so `Low` has the tag of an impossible one.
pub enum Wrapped { IMPOSSIBLE, Flag(bool), Low }

#[derive(Debug)]
pub struct Report(pub Fail, pub u32);

impl From<Fail> for Report
{
    #[inline(never)]
    fn from(fail: Fail) -> Self
    {
        Self(fail, 1)
    }
}

impl From<u32> for Report
{
    #[inline(never)]
    fn from(code: u32) -> Self
    {
        Self(Fail::Code(code), 2)
    }
}

#[inline(never)]
fn fail<E>(error: E) -> Result<u8, E>
{
    black_box(Err(error))
}

/// `?` passes the error on through `Result::from_residual`, which converts it. An optimized
/// build has that function inline here, with its argument in a register.
#[inline(never)]
fn open(number: u32) -> Result<u32, Report>
{
    let value = fail(number)?;
    Ok(u32::from(value) + number)
}

/// As `open`, with an error too large for a register. The debug information describes only a
/// part of it at `opt-level` 2.
#[inline(never)]
fn load(number: u32) -> Result<u32, Report>
{
    let value = fail(Fail::Code(number))?;
    Ok(u32::from(value) + number)
}

#[inline(never)]
fn look(
    code: &Result<Infallible, Fail>,
    text: &Result<Infallible, Fail>,
    gone: &Result<Infallible, Fail>,
    number: &Result<Infallible, u32>,
    boxed: &Result<Infallible, Box<u32>>,
    nothing: &Result<Infallible, Nothing>,
    low: &Wrapped,
    flag: &Wrapped,
)
{
    black_box((code, text, gone, number, boxed, nothing, low, flag)); // BREAK: look
}

fn main()
{
    println!("{:?} {:?}", open(black_box(5)), load(black_box(7)));
    look(
        &black_box(Err(Fail::Code(7))),
        &black_box(Err(Fail::Text("no such file".to_owned()))),
        &black_box(Err(Fail::Gone)),
        &black_box(Err(9)),
        &black_box(Err(Box::new(11))),
        &black_box(Err(Nothing)),
        &black_box(Wrapped::Low),
        &black_box(Wrapped::Flag(false)),
    );
}
"#;

/// The program, built in a scratch directory.
#[derive(Debug)]
pub struct Residual
{
    path: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl Residual
{
    /// Build the program at `opt_level` in a scratch directory removed when the test ends.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, opt_level: &str) -> Self
    {
        let directory = scratch::create_dir("ferros-residual");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let path = directory.join("main.rs");
        let impossible: Vec<_> = (0..300).map(|index| format!("Gone{index}(Infallible)")).collect();
        write(&path, &MAIN.replace("IMPOSSIBLE", &impossible.join(", ")));
        let source = path.to_str().expect("UTF-8 path");
        rustc(&directory, "app", source, "bin", &[&format!("-Copt-level={opt_level}")]);
        let app = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        Self {
            path,
            fixture: Fixture::from_built("residual", Box::leak(app.into_boxed_str())),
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
