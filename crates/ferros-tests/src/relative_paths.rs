//! A program whose debug info records relative source paths, as Cargo's `trim-paths` does
//! (issue #1451).

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::harness::TestContext;
use crate::{Fixture, find_marker, scratch};

/// The program's `src/main.rs`.
const MAIN: &str = r#"#[cfg(not(shared))]
use member::member_add;

#[cfg(shared)]
#[link(name = "member")]
unsafe extern "C" {
    safe fn member_add(value: u32) -> u32;
}

fn main()
{
    let sum = member_add(2);
    println!("sum {sum}"); // BREAK: in_main
}
"#;

/// The `src/main.rs` of the crate `member`.
const MEMBER: &str = r#"#[no_mangle]
#[inline(never)]
pub extern "C" fn member_add(value: u32) -> u32
{
    std::hint::black_box(value) + 1 // BREAK: in_member
}
"#;

/// How the crate `member` is built.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Member
{
    /// Linked into the program; its file is recorded as `member/src/main.rs`.
    Relative,
    /// Linked into the program; its file is recorded under its absolute path.
    Absolute,
    /// A shared library the program loads; its file is recorded as `member/src/main.rs`.
    SharedLibrary,
}

/// A workspace of two crates built with `rustc`, each with its own `src/main.rs`: the
/// program at the root, and the library `member` that it calls once.
#[derive(Debug)]
pub struct RelativePaths
{
    /// The workspace directory, without symbolic links.
    pub directory: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl RelativePaths
{
    /// Build the workspace in a scratch directory removed when the test ends. The debug
    /// info names the program's file `src/main.rs`; `member` says how it names the
    /// library's.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext, member: Member) -> Self
    {
        let directory = scratch::create_dir("ferros-relative-paths");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        write(&directory.join("src/main.rs"), MAIN);
        write(&directory.join("member/src/main.rs"), MEMBER);
        // The flag Cargo passes for `trim-paths`.
        let remap = format!("--remap-path-prefix={}=.", directory.display());
        let library = "member/src/main.rs";
        match member {
            Member::Relative => rustc(&directory, "member", library, "rlib", &[&remap]),
            Member::Absolute => rustc(&directory, "member", library, "rlib", &[]),
            Member::SharedLibrary => {
                let install_name = directory.join("libmember.dylib");
                let install_name = format!("-Clink-arg=-Wl,-install_name,{}", install_name.display());
                rustc(&directory, "member", library, "cdylib", &[&remap, &install_name]);
            }
        }
        let link: &[&str] = match member {
            Member::Relative | Member::Absolute => &["--extern=member=libmember.rlib"],
            Member::SharedLibrary => &["--cfg=shared", "-L."],
        };
        rustc(&directory, "app", "src/main.rs", "bin", &[&[remap.as_str()], link].concat());
        let program = directory.join("app");
        let fixture = Fixture::from_built(
            "relative_paths",
            Box::leak(program.to_str().expect("UTF-8 path").to_owned().into_boxed_str()),
        );
        Self { directory, fixture }
    }

    /// The absolute path of `file`, and the line of `marker` in it.
    ///
    /// # Panics
    /// Panics if the file or the marker does not exist.
    #[must_use]
    pub fn location(&self, file: &str, marker: &str) -> (String, u32)
    {
        let path = self.directory.join(file);
        let text = fs::read_to_string(&path).expect("read a source file");
        let line = find_marker(&text, marker).unwrap_or_else(|error| panic!("{file}: {error:?}"));
        (path.to_str().expect("UTF-8 path").to_owned(), line)
    }
}

pub(crate) fn write(path: &Path, text: &str)
{
    fs::create_dir_all(path.parent().expect("a parent")).expect("create a source directory");
    fs::write(path, text).expect("write a source file");
}

/// Build `source` of the workspace `directory` there, with the `rustc` Cargo would use. A
/// stable compiler takes `-Zunstable-options` among `flags` too.
///
/// # Panics
/// Panics if `rustc` fails.
pub fn rustc(directory: &Path, name: &str, source: &str, kind: &str, flags: &[&str])
{
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
    let unstable = flags.contains(&"-Zunstable-options");
    let output = Command::new(rustc)
        .envs(unstable.then_some(("RUSTC_BOOTSTRAP", "1")))
        .current_dir(directory)
        .args(["--edition=2021", "-Cdebuginfo=2", "-Csplit-debuginfo=unpacked"])
        .args(["--crate-name", name])
        .args(["--crate-type", kind])
        .arg(source)
        .args(flags)
        .output()
        .expect("run rustc");
    assert!(
        output.status.success(),
        "rustc {name}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
