//! Programs built with and without variable information, crate by crate (issue #1398).

use std::path::{Path, PathBuf};

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The program's `main.rs`.
const MAIN: &str = r#"#[inline(never)]
fn work(x: i32) -> i32
{
    let y = x * 3;
    y + 1 // BREAK: in_work
}

#[inline(never)]
fn nothing()
{
    std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst); // BREAK: in_nothing
}

#[inline(never)]
fn caller(x: i32) -> i32
{
    let gone = std::hint::black_box(x + 7);
    nothing();
    let kept = work(gone);
    nothing();
    dep::double(kept)
}

fn main()
{
    println!("{}", caller(1));
}
"#;

/// The library's `dep.rs`.
const DEP: &str = r"#[no_mangle]
static mut SINK: i32 = 0;

pub fn double(x: i32) -> i32
{
    let twice = x * 2;
    unsafe { core::ptr::write_volatile(&raw mut SINK, twice) }; // BREAK: in_dep
    twice + 1
}
";

/// A program (crate `app`) and the library it is linked with (crate `dep`).
#[derive(Debug)]
pub struct VariableInfo
{
    directory: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl VariableInfo
{
    /// Build `app` and `dep`, each with its own `debuginfo` setting as `rustc` takes it
    /// (`1`, `2`, `line-tables-only`), in a scratch directory removed when the test ends.
    /// `flags` are for the program: link-time optimization inlines `dep` into it.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, app: &str, dep: &str, flags: &[&str]) -> Self
    {
        let directory = scratch::create_dir("ferros-variable-info");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        write(&directory.join("main.rs"), MAIN);
        write(&directory.join("dep.rs"), DEP);
        let level = |setting: &str| format!("-Cdebuginfo={setting}");
        rustc(&directory, "dep", "dep.rs", "rlib", &[&level(dep)]);
        let app = level(app);
        let flags = [&[app.as_str(), "--extern=dep=libdep.rlib"], flags].concat();
        rustc(&directory, "app", "main.rs", "bin", &flags);
        let program = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        let fixture = Fixture::from_built("variable_info", Box::leak(program.into_boxed_str()));
        Self { directory, fixture }
    }

    /// The text of the notice for a function of the program, built without variable
    /// information.
    #[must_use]
    pub fn notice(&self) -> String
    {
        notice(&format!("crate app ({})", self.path("main.rs")))
    }

    /// The absolute path of `file`.
    ///
    /// # Panics
    /// Panics if the path is not UTF-8.
    #[must_use]
    pub fn path(&self, file: &str) -> String
    {
        self.directory.join(file).to_str().expect("UTF-8 path").to_owned()
    }

    /// `<file>:<line>` of `marker` in `file` (`main.rs` or `dep.rs`).
    ///
    /// # Panics
    /// Panics if the marker does not exist.
    #[must_use]
    pub fn location(&self, file: &str, marker: &str) -> String
    {
        let text = std::fs::read_to_string(self.directory.join(file)).expect("read a source file");
        let line = find_marker(&text, marker).unwrap_or_else(|error| panic!("{file}: {error:?}"));
        format!("{file}:{line}")
    }
}

/// The text of the notice for a function of the crate `who` describes: `crate <name>
/// (<root file>)`, or `the crate at <root file>` after an incremental build.
#[must_use]
pub fn notice(who: &str) -> String
{
    format!(
        "{who} has no variable information: if its Cargo profile (such as [profile.dev]) sets less than `debug = 2`, set \
         that and rebuild to see its variables"
    )
}

/// The text of the notice for code that the image at `path` has no debug information for.
#[must_use]
pub fn image_notice(path: &Path) -> String
{
    format!(
        "{} has no debug information for this code, so its variables are unknown: if Cargo built this code with less than \
         `debug = 2`, set that in its profile (such as [profile.release]) and rebuild to see them",
        path.display()
    )
}
