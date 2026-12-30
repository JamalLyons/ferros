//! A program linked with two versions of one crate, each built with its own debug
//! information (issue #1505).

use std::path::PathBuf;

use ferros_core::BreakpointLocation;

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The program's `main.rs`. Of the types of `old`, it makes values of `Made`, the future of
/// `wait` and the second `Local` with functions of its own. `decoy` has functions whose names
/// mention `Q` of `old`, next to a parameter that is `Q` of `new`.
const MAIN: &str = r#"use std::future::Future;
use std::hint::black_box;
use std::pin::pin;
use std::task::{Context, Waker};

mod decoy
{
    #[inline(never)]
    pub fn touch<T>(value: &T)
    {
        std::hint::black_box(value);
    }

    /// Follows `touch` in the debug information.
    pub struct Hold<T>
    {
        pub inner: T,
    }

    /// A name leaves out an argument that is the default: `Pair<old::Q>`.
    pub struct Pair<A, B = new::Q>
    {
        pub first: A,
        pub second: B,
    }

    impl<B> Pair<old::Q, B>
    {
        #[inline(never)]
        pub fn touch(&self)
        {
            std::hint::black_box(&self.second);
        }
    }
}

fn main()
{
    let old_box = old::by_box(41);
    decoy::touch(&old_box);
    black_box(&decoy::Hold { inner: new::Q { float: 0.5 } });
    decoy::Pair { first: old::Q { int: 40 }, second: new::Q { float: 0.5 } }.touch();
    let old_debug = old::by_debug(49);
    let new_debug = new::by_debug(7.5);
    let text: Box<dyn std::fmt::Debug> = Box::new(String::from("text"));
    black_box((&old_debug, &new_debug, &text));
    let old_ref: &dyn old::Shape = &*old_box;
    let old_rc = old::by_rc(42);
    let old_arc = old::by_arc(43);
    let old_weak = std::sync::Arc::downgrade(&old_arc);
    let old_default = old::by_default(44);
    let old_future = old::by_future(45);
    let new_box = new::by_box(1.5);
    let new_ref: &dyn new::Shape = &*new_box;
    let new_rc = new::by_rc(2.5);
    let new_arc = new::by_arc(3.5);
    let new_weak = std::sync::Arc::downgrade(&new_arc);
    let new_default = new::by_default(4.5);
    let new_future = new::by_future(5.5);
    let made_old: Box<dyn old::Shape> = Box::new(old::Made { int: 46 });
    let made_new: Box<dyn new::Shape> = Box::new(new::Made { float: 6.5 });
    let (old_local, other) = old::locals(48);
    let old_other: Box<dyn old::Shape> = Box::new(other);
    black_box((&old_local, &old_other));
    black_box((&old_ref, &old_rc, &old_weak, &old_default, &old_future)); // BREAK: made
    black_box((&new_ref, &new_rc, &new_weak, &new_default, &new_future));
    black_box((made_old.area(), made_new.area(), old_default.id(), new_default.id()));

    let context = &mut Context::from_waker(Waker::noop());
    let _ = pin!(old::wait(47)).poll(context);
    let _ = pin!(new::wait(7.5)).poll(context);
}
"#;

/// The `lib.rs` of a version. `FIELD` and `TYPE` are what its types hold.
const LIBRARY: &str = r"use std::future::Future;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;

pub trait Shape
{
    fn area(&self) -> u32;
}

#[derive(Debug)]
pub struct Q
{
    pub FIELD: TYPE,
}

pub fn by_debug(FIELD: TYPE) -> Box<dyn std::fmt::Debug>
{
    Box::new(Some(Q { FIELD }))
}

impl Shape for Q
{
    fn area(&self) -> u32
    {
        self.FIELD as u32
    }
}

pub struct Made
{
    pub FIELD: TYPE,
}

impl Shape for Made
{
    fn area(&self) -> u32
    {
        self.FIELD as u32
    }
}

pub trait Defaulted
{
    fn id(&self) -> u32
    {
        7
    }
}

pub struct D
{
    pub FIELD: TYPE,
}

impl Defaulted for D {}

pub fn by_box(FIELD: TYPE) -> Box<dyn Shape>
{
    Box::new(Q { FIELD })
}

pub fn by_rc(FIELD: TYPE) -> Rc<dyn Shape>
{
    Rc::new(Q { FIELD })
}

pub fn by_arc(FIELD: TYPE) -> Arc<dyn Shape>
{
    Arc::new(Q { FIELD })
}

pub fn by_default(FIELD: TYPE) -> Box<dyn Defaulted>
{
    Box::new(D { FIELD })
}

/// Two types of one name. The caller gets to know only the second.
pub fn locals(FIELD: TYPE) -> (Box<dyn Shape>, impl Shape)
{
    let first = {
        struct Local(TYPE);
        impl Shape for Local
        {
            fn area(&self) -> u32
            {
                self.0 as u32
            }
        }
        Box::new(Local(FIELD))
    };
    let second = {
        struct Local(i32);
        impl Shape for Local
        {
            fn area(&self) -> u32
            {
                self.0 as u32
            }
        }
        Local(-1)
    };
    (first, second)
}

pub fn by_future(FIELD: TYPE) -> Pin<Box<dyn Future<Output = u32>>>
{
    Box::pin(later(FIELD))
}

async fn later(FIELD: TYPE) -> u32
{
    std::future::ready(()).await;
    FIELD as u32
}

pub async fn wait(FIELD: TYPE) -> u32
{
    std::future::ready(()).await;
    let sum = FIELD as u32 + 1;
    std::hint::black_box(sum) // BREAK: in_wait
}
";

/// A program (crate `app`) and the two versions of crate `quiet` it uses, `old` and `new`,
/// whose types have the same names and sizes: `old` holds a `u32` named `int`, `new` an `f32`
/// named `float`.
#[derive(Debug)]
pub struct TwoVersions
{
    directory: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl TwoVersions
{
    /// Build the program, `new`, and `old` with `old` as its `debuginfo` setting (`1`, `2`,
    /// `line-tables-only`), in a scratch directory removed when the test ends.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, old: &str) -> Self
    {
        Self::build_named(t, "quiet", old)
    }

    /// As [`build`](Self::build), with `krate` as the name of the crate.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build_named(t: &TestContext, krate: &str, old: &str) -> Self
    {
        let directory = scratch::create_dir("ferros-two-versions");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        write(&directory.join("main.rs"), MAIN);
        for version in ["old", "new"] {
            let (level, field, ty) = match version {
                "old" => (old, "int", "u32"),
                _ => ("2", "float", "f32"),
            };
            let source = format!("{version}/lib.rs");
            let text = LIBRARY.replace("FIELD", field).replace("TYPE", ty);
            write(&directory.join(&source), &text);
            // What Cargo passes to keep two versions of a crate apart.
            let level = format!("-Cdebuginfo={level}");
            let metadata = format!("-Cmetadata={version}");
            let suffix = format!("-Cextra-filename=-{version}");
            rustc(&directory, krate, &source, "rlib", &[&level, &metadata, &suffix]);
        }
        let versions = ["old", "new"].map(|version| format!("--extern={version}=lib{krate}-{version}.rlib"));
        rustc(&directory, "app", "main.rs", "bin", &versions.each_ref().map(String::as_str));
        let program = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        let fixture = Fixture::from_built("two_versions", Box::leak(program.into_boxed_str()));
        Self { directory, fixture }
    }

    /// The location of `marker` in `file` (`main.rs`, `old/lib.rs`, `new/lib.rs`).
    ///
    /// # Panics
    /// Panics if the marker does not exist.
    #[must_use]
    pub fn location(&self, file: &str, marker: &str) -> BreakpointLocation
    {
        let path = self.directory.join(file);
        let text = std::fs::read_to_string(&path).expect("read a source file");
        let line = find_marker(&text, marker).unwrap_or_else(|error| panic!("{file}: {error:?}"));
        BreakpointLocation::Line {
            file: path.to_str().expect("UTF-8 path").to_owned(),
            line,
        }
    }
}
