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
        // The flags Cargo passes for `trim-paths`.
        let remap = format!("--remap-path-prefix={}=.", directory.display());
        let (source, commit) = toolchain_source();
        let std = format!("--remap-path-prefix={source}={commit}");
        let library = "member/src/main.rs";
        match member {
            Member::Relative => rustc(&directory, "member", library, "rlib", &[&remap, &std]),
            Member::Absolute => rustc(&directory, "member", library, "rlib", &[]),
            Member::SharedLibrary => {
                let install_name = directory.join("libmember.dylib");
                let install_name = format!("-Clink-arg=-Wl,-install_name,{}", install_name.display());
                rustc(&directory, "member", library, "cdylib", &[&remap, &std, &install_name]);
            }
        }
        let link: &[&str] = match member {
            Member::Relative | Member::Absolute => &["--extern=member=libmember.rlib"],
            Member::SharedLibrary => &["--cfg=shared", "-L."],
        };
        rustc(
            &directory,
            "app",
            "src/main.rs",
            "bin",
            &[&[remap.as_str(), &std], link].concat(),
        );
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

// ---- Cargo's map of the replaced paths ----
impl RelativePaths
{
    /// Write the map Cargo writes for `trim-paths` beside `image` (`app`, `libmember.dylib`),
    /// which leads to `to` and to `rust_source`, the directory of the standard library's
    /// `library`. The format is that of cargo 1.101.0-beta.6:
    /// <https://doc.rust-lang.org/cargo/reference/profiles.html#unremap-files>.
    ///
    /// # Panics
    /// Panics if the file cannot be written.
    pub fn write_map(&self, image: &str, to: &Path, rust_source: &Path)
    {
        let to = to.display();
        let map = format!(
            r#"{{"v":1,"rust_version":"1.101.0-beta.6","workspace_root":"{to}","remaps":[{{"from":".","to":"{to}"}},{{"from":"/cargo/build-dir","to":"{to}/target"}},{{"from":"{}","to":"{}"}}]}}"#,
            toolchain_source().1,
            rust_source.display(),
        );
        self.write_map_text(image, &map);
    }

    /// Write `text` where the map of `image` belongs.
    ///
    /// # Panics
    /// Panics if the file cannot be written.
    pub fn write_map_text(&self, image: &str, text: &str)
    {
        write(&self.map_path(image), text);
    }

    /// Where the map of `image` belongs.
    #[must_use]
    pub fn map_path(&self, image: &str) -> PathBuf
    {
        self.directory.join(format!("{image}.trim-paths.json"))
    }

    /// The program copied to a directory of its own, without its map.
    ///
    /// # Panics
    /// Panics if it cannot be copied.
    #[must_use]
    pub fn copied(&self) -> Fixture
    {
        let copy = self.directory.join("copied/app");
        fs::create_dir_all(copy.parent().expect("a parent")).expect("create a directory for the copy");
        fs::copy(self.fixture.path(), &copy).expect("copy the program");
        let copy = copy.to_str().expect("UTF-8 path").to_owned();
        Fixture::from_built("relative_paths", Box::leak(copy.into_boxed_str()))
    }
}

/// Where the toolchain keeps the standard library's source, installed or not, and what Cargo
/// replaces it with for `trim-paths`: `/rustc/<commit>`.
///
/// # Panics
/// Panics if `rustc` cannot be asked.
#[must_use]
pub fn toolchain_source() -> (String, String)
{
    let rustc = |flag: &str, argument: &str| {
        let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| OsString::from("rustc"));
        let output = Command::new(rustc).args([flag, argument]).output().expect("run rustc");
        String::from_utf8(output.stdout).expect("UTF-8 from rustc")
    };
    let version = rustc("--version", "--verbose");
    let commit = version
        .lines()
        .find_map(|line| line.strip_prefix("commit-hash: "))
        .expect("a commit in rustc's version");
    (
        format!("{}/lib/rustlib/src/rust", rustc("--print", "sysroot").trim()),
        format!("/rustc/{commit}"),
    )
}
