//! A program whose debug info names sources through `..` (issue #1545).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{fs, os};

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The sources, by their path in the workspace. The compiler runs in `app/`, as it does for a
/// package there with `[[bin]] path = "../main.rs"`.
static SOURCES: [(&str, &str); 10] = [
    // Recorded as `app/../main.rs`.
    (
        "main.rs",
        r#"#[path = "beside.rs"]
mod beside;
#[path = "app/src/part.rs"]
mod part;
#[path = "linked/../real.rs"]
mod real;
#[path = "real.rs"]
mod decoy;
#[path = "app/../top.rs"]
mod top_again;
#[path = "alias/shared.rs"]
mod shared;
#[path = "alias/twice.rs"]
mod once;
#[path = "common/twice.rs"]
mod twice;

#[link(name = "member")]
unsafe extern "C" {
    safe fn member_add(value: u32) -> u32;
    safe fn c_helper(value: u32) -> u32;
}

fn main()
{
    let mut sum = 1;
    sum += beside::beside(sum);
    sum += part::top::top(sum);
    sum += part::included(sum);
    sum += real::real(sum);
    sum += decoy::decoy(sum);
    sum += top_again::top(sum);
    sum += c_helper(sum);
    sum += member_add(sum);
    sum += shared::shared(sum) + once::twice(sum) + twice::twice(sum);
    println!("sum {sum}"); // BREAK: in_main
}
"#,
    ),
    // `app/../beside.rs`: a module of a file found through `..`.
    (
        "beside.rs",
        "#[inline(never)]
pub fn beside(value: u32) -> u32
{
    std::hint::black_box(value) + 1 // BREAK: in_beside
}
",
    ),
    (
        "app/src/part.rs",
        "#[path = \"../../top.rs\"]
pub mod top;
include!(\"../included.rs\");
",
    ),
    // `app/../app/src/../../top.rs`, and `app/../app/../top.rs` from `main.rs`.
    (
        "top.rs",
        "#[inline(never)]
pub fn top(value: u32) -> u32
{
    std::hint::black_box(value) + 2 // BREAK: in_top
}
",
    ),
    // `app/../app/src/../included.rs`.
    (
        "app/included.rs",
        "#[inline(never)]
pub fn included(value: u32) -> u32
{
    std::hint::black_box(value) + 3 // BREAK: in_included
}
",
    ),
    // `app/../linked/../real.rs`, where `linked` leads to `deep/directory`. As text, that is
    // the path of the next file, which has code on the same line.
    (
        "deep/real.rs",
        "#[inline(never)]
pub fn real(value: u32) -> u32
{
    std::hint::black_box(value) + 4 // BREAK: in_real
}
",
    ),
    (
        "real.rs",
        "#[inline(never)]
pub fn decoy(value: u32) -> u32
{
    std::hint::black_box(value) + 5 // BREAK: in_decoy
}
",
    ),
    // `alias/shared.rs` in the program and `common/shared.rs` in the library, where `alias`
    // leads to `common`.
    (
        "common/shared.rs",
        "#[inline(never)]
pub fn shared(value: u32) -> u32
{
    std::hint::black_box(value) + 8 // BREAK: in_shared
}
",
    ),
    // `alias/twice.rs` and `common/twice.rs`, both in the program.
    (
        "common/twice.rs",
        "#[inline(never)]
pub fn twice(value: u32) -> u32
{
    std::hint::black_box(value) + 9 // BREAK: in_twice
}
",
    ),
    // `app/../helper.c`, as `cc` in a build script records it.
    (
        "helper.c",
        "unsigned c_helper(unsigned value)
{
    return value + 6; // BREAK: in_c
}
",
    ),
];

/// The shared library's file, `app/../member.rs`.
const MEMBER: &str = r#"#[path = "common/shared.rs"]
mod shared;

#[no_mangle]
#[inline(never)]
pub extern "C" fn member_add(value: u32) -> u32
{
    std::hint::black_box(value) + 7 // BREAK: in_member
        + shared::shared(value)
}
"#;

/// Each file with one name that `main` calls into, its marker, and the function the marker is
/// in, in the order they run.
pub static PLACES: [(&str, &str, &str); 7] = [
    ("beside.rs", "in_beside", "app::beside::beside"),
    ("top.rs", "in_top", "app::part::top::top"),
    ("app/included.rs", "in_included", "app::part::included"),
    ("deep/real.rs", "in_real", "app::real::real"),
    ("real.rs", "in_decoy", "app::decoy::decoy"),
    ("helper.c", "in_c", "c_helper"),
    ("member.rs", "in_member", "member_add"),
];

/// A workspace built in its directory `app`, so that nearly every path in the debug info has
/// a `..` in the middle: `<directory>/app/../main.rs`.
#[derive(Debug)]
pub struct ParentPaths
{
    /// The workspace directory, without symbolic links.
    pub directory: PathBuf,
    /// The built program, which loads the shared library of `member.rs`.
    pub fixture: Fixture,
}

impl ParentPaths
{
    /// Build the workspace in a scratch directory removed when the test ends. `trimmed`
    /// replaces its directory by `.` in the debug info, as Cargo's `trim-paths` does.
    ///
    /// # Panics
    /// Panics if a file cannot be written or a compiler fails.
    #[must_use]
    pub fn build(t: &TestContext, trimmed: bool) -> Self
    {
        let directory = scratch::create_dir("ferros-parent-paths");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        for (file, text) in SOURCES.into_iter().chain([("member.rs", MEMBER)]) {
            write(&directory.join(file), text);
        }
        fs::create_dir_all(directory.join("deep/directory")).expect("create a directory");
        let link = |target: &str, name: &str| {
            os::unix::fs::symlink(target, directory.join(name)).expect("link to a directory");
        };
        link("deep/directory", "linked");
        link("common", "alias");

        let app = directory.join("app");
        let remap = format!("--remap-path-prefix={}=.", directory.display());
        let remap: &[&str] = if trimmed { &[&remap] } else { &[] };
        let status = Command::new("cc")
            .current_dir(&app)
            .args("-arch arm64 -g -O0 -c ../helper.c -o helper.o".split(' '))
            .status()
            .expect("run cc");
        assert!(status.success(), "cc: {status}");
        let install_name = format!("-Clink-arg=-Wl,-install_name,{}/libmember.dylib", app.display());
        let library = [remap, &[&install_name]].concat();
        rustc(&app, "member", "../member.rs", "cdylib", &library);
        let program = [remap, &["-L.", "-Clink-arg=helper.o"]].concat();
        rustc(&app, "app", "../main.rs", "bin", &program);
        let program = app.join("app").to_str().expect("UTF-8 path").to_owned();
        let fixture = Fixture::from_built("parent_paths", Box::leak(program.into_boxed_str()));
        Self { directory, fixture }
    }

    /// The absolute path of `file`, without `..`, and the line of `marker` in it.
    ///
    /// # Panics
    /// Panics if the file or the marker does not exist.
    #[must_use]
    pub fn location(&self, file: &str, marker: &str) -> (String, u32)
    {
        let path = self.directory.join(file);
        (self.path(file), marker_line(&path, marker))
    }

    /// The absolute path of `file`, as `file` spells it.
    ///
    /// # Panics
    /// Panics if the path is not UTF-8.
    #[must_use]
    pub fn path(&self, file: &str) -> String
    {
        format!("{}/{file}", self.directory.to_str().expect("UTF-8 path"))
    }
}

fn marker_line(path: &Path, marker: &str) -> u32
{
    let text = fs::read_to_string(path).expect("read a source file");
    find_marker(&text, marker).unwrap_or_else(|error| panic!("{}: {error:?}", path.display()))
}
