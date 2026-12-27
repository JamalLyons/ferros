//! A program that can be built with line tables only, whose debug info then names functions
//! without their path (issue #1400).

use std::path::PathBuf;

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, scratch};

/// The program's `main.rs`.
const MAIN: &str = r#"mod inner
{
    use std::hint::black_box;

    pub struct Counter(pub i32);

    impl Counter
    {
        #[inline(never)]
        pub fn bump(&mut self) -> i32
        {
            self.0 += 1;
            self.0
        }
    }

    impl std::fmt::Display for Counter
    {
        #[inline(never)]
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result
        {
            write!(f, "{}", self.0)
        }
    }

    #[inline(never)]
    pub fn work(x: i32) -> i32
    {
        let y = x * 3;
        black_box(y + 1)
    }

    #[inline(never)]
    pub fn generic<T: Copy>(x: T) -> T
    {
        black_box(x)
    }

    #[inline(never)]
    pub fn shared(x: i32) -> i32
    {
        black_box(x) + 6
    }

    #[inline(always)]
    pub fn also_inlined(x: i32) -> i32
    {
        black_box(x) - 4
    }

    #[inline(always)]
    pub fn only_inlined(x: i32) -> i32
    {
        black_box(x) + 5
    }
}

#[no_mangle]
#[inline(never)]
pub extern "C" fn plain_c(x: i32) -> i32
{
    std::hint::black_box(x) + 2
}

fn main()
{
    let mut counter = inner::Counter(std::env::args().count() as i32);
    let double = |x: i32| std::hint::black_box(x) * 2;
    let x = inner::work(counter.bump());
    println!("{counter} {x} {}", double(x) + plain_c(x) + inner::only_inlined(x));
    println!("{} {}", inner::generic(1_u8), inner::generic(2_u64));
    let pointer: fn(i32) -> i32 = std::hint::black_box(inner::also_inlined);
    println!("{} {}", pointer(x), inner::also_inlined(x));
    println!("{} {}", inner::shared(x), dep::shared(x));
    println!("{} {}", dep::a::twin(x), dep::b::twin(x));
}
"#;

/// The library's `dep.rs`. An optimized build merges the two `twin` functions.
const DEP: &str = r"#[inline(never)]
pub fn shared(x: i32) -> i32
{
    std::hint::black_box(x) - 9
}

pub mod a
{
    #[inline(never)]
    pub fn twin(x: i32) -> i32
    {
        std::hint::black_box(x) * 7
    }
}

pub mod b
{
    #[inline(never)]
    pub fn twin(x: i32) -> i32
    {
        std::hint::black_box(x) * 7
    }
}
";

/// The flags for symbols in the older mangling scheme, which the compiler still writes on
/// request.
pub const LEGACY_SYMBOLS: &[&str] = &["-Zunstable-options", "-Csymbol-mangling-version=legacy"];

/// A program (crate `app`) and the optimized library it is linked with (crate `dep`).
#[derive(Debug)]
pub struct LineTables
{
    /// Where both were built, removed when the test ends.
    pub directory: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl LineTables
{
    /// Build both crates with the `debuginfo` setting as `rustc` takes it
    /// (`line-tables-only`, `2`) and `flags`.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, debuginfo: &str, flags: &[&str]) -> Self
    {
        let directory = scratch::create_dir("ferros-line-tables");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        write(&directory.join("main.rs"), MAIN);
        write(&directory.join("dep.rs"), DEP);
        let level = format!("-Cdebuginfo={debuginfo}");
        let flags = [&[level.as_str()], flags].concat();
        let optimized = [&flags[..], &["-Copt-level=3", "-Ccodegen-units=1"]].concat();
        rustc(&directory, "dep", "dep.rs", "rlib", &optimized);
        let program = [&["--extern=dep=libdep.rlib"], &flags[..]].concat();
        rustc(&directory, "app", "main.rs", "bin", &program);
        let program = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        let fixture = Fixture::from_built("line_tables", Box::leak(program.into_boxed_str()));
        Self { directory, fixture }
    }
}
