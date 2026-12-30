//! A program and a library that claim to come from a Rust release that does not exist yet
//! (issue #1403), so the tests need no toolchain newer than the one that builds them.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::harness::{Spawned, TestContext};
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The program's `main.rs`: loads the library named by the build after the first stop.
const MAIN: &str = r#"use std::ffi::{CString, c_char, c_int, c_void};

unsafe extern "C" {
    fn dlopen(path: *const c_char, mode: c_int) -> *mut c_void;
    fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
}

#[inline(never)]
fn show(values: &[u8])
{
    println!("{values:?}");
}

fn main()
{
    let before = vec![1u8, 2];
    show(&before); // BREAK: before_load
    let path = CString::new(env!("PLUGIN")).unwrap();
    let plugin_add: extern "C" fn(u32) -> u32 = unsafe {
        let handle = dlopen(path.as_ptr(), 2);
        assert!(!handle.is_null());
        std::mem::transmute(dlsym(handle, c"plugin_add".as_ptr()))
    };
    let sum = plugin_add(2);
    if std::env::args().any(|arg| arg == "wait") {
        std::fs::write(concat!(env!("PLUGIN"), ".loaded"), "").unwrap();
        std::thread::sleep(std::time::Duration::from_secs(600));
    }
    println!("sum {sum}"); // BREAK: after_load
}
"#;

/// The library's `plugin.rs`.
const PLUGIN: &str = r#"#[no_mangle]
#[inline(never)]
pub extern "C" fn plugin_add(value: u32) -> u32
{
    std::hint::black_box(value) + 1 // BREAK: in_plugin
}
"#;

/// Before the version in the text a unit names its compiler with.
const PRODUCER: &[u8] = b"rustc version ";

/// Which images claim the newer compiler.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Newer
{
    /// Neither: both name the compiler that built them.
    Neither,
    /// Only the library, which the program loads after its first stop.
    Library,
    /// Both.
    Both,
}

/// The program and the library it loads with `dlopen`.
#[derive(Debug)]
pub struct NewerCompiler
{
    directory: PathBuf,
    /// The built program. With the argument `wait` it sleeps before `after_load`.
    pub fixture: Fixture,
}

impl NewerCompiler
{
    /// Build both in a scratch directory removed when the test ends.
    ///
    /// # Panics
    /// Panics if a file cannot be written, `rustc` fails, or debug information names no
    /// rustc version.
    #[must_use]
    pub fn build(t: &TestContext, newer: Newer) -> Self
    {
        let directory = scratch::create_dir("ferros-newer-compiler");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let library = directory.join("libplugin.dylib");
        write(
            &directory.join("main.rs"),
            &MAIN.replace("env!(\"PLUGIN\")", &format!("\"{}\"", library.display())),
        );
        write(&directory.join("plugin.rs"), PLUGIN);
        let packed = "-Csplit-debuginfo=packed";
        rustc(&directory, "plugin", "plugin.rs", "cdylib", &[packed]);
        rustc(&directory, "app", "main.rs", "bin", &[packed]);
        if newer != Newer::Neither {
            claim_newer(&directory, "libplugin.dylib");
        }
        if newer == Newer::Both {
            claim_newer(&directory, "app");
        }
        let program = directory.join("app").to_str().expect("UTF-8 path").to_owned();
        let fixture = Fixture::from_built("newer_compiler", Box::leak(program.into_boxed_str()));
        Self { directory, fixture }
    }

    /// Start the program on its own with `wait`, and return once it has loaded the library: an
    /// attach before that can find the dynamic loader still starting it.
    ///
    /// # Panics
    /// Panics if the program does not get there in time.
    #[must_use]
    pub fn spawn_waiting(&self, t: &TestContext) -> Spawned
    {
        let target = t.spawn(&self.fixture, &["wait"]);
        let loaded = self.directory.join("libplugin.dylib.loaded");
        let deadline = Instant::now() + Duration::from_secs(15);
        while !loaded.exists() {
            assert!(Instant::now() < deadline, "the program never loaded its library");
            std::thread::sleep(Duration::from_millis(5));
        }
        target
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

    /// `<file>:<line>` of `marker` in `file` (`main.rs` or `plugin.rs`).
    ///
    /// # Panics
    /// Panics if the marker does not exist.
    #[must_use]
    pub fn location(&self, file: &str, marker: &str) -> String
    {
        let text = fs::read_to_string(self.directory.join(file)).expect("read a source file");
        let line = find_marker(&text, marker).unwrap_or_else(|error| panic!("{file}: {error:?}"));
        format!("{file}:{line}")
    }

    /// The start of the notice about `image` (`app` or `libplugin.dylib`), up to the version.
    #[must_use]
    pub fn notice_start(&self, image: &str) -> String
    {
        format!("{} has code built with Rust 1.999", self.path(image))
    }
}

/// Make the debug information of `image` name Rust 1.999 as its compiler: the same number of
/// digits as Rust 1.100 to 1.998, so nothing in the file moves.
fn claim_newer(directory: &Path, image: &str)
{
    let dwarf = directory.join(format!("{image}.dSYM/Contents/Resources/DWARF/{image}"));
    let mut bytes = fs::read(&dwarf).unwrap_or_else(|error| panic!("read {}: {error}", dwarf.display()));
    let starts: Vec<usize> = bytes
        .windows(PRODUCER.len())
        .enumerate()
        .filter_map(|(start, text)| (text == PRODUCER).then_some(start + PRODUCER.len()))
        .collect();
    assert!(!starts.is_empty(), "{image} names no rustc version");
    for start in starts {
        let version = &mut bytes[start..start + 6];
        let digits = version[2..5].iter().all(u8::is_ascii_digit);
        assert!(
            version.starts_with(b"1.") && digits && version[5] == b'.',
            "{image}: {version:?}"
        );
        version[2..5].copy_from_slice(b"999");
    }
    fs::write(&dwarf, bytes).expect("write the debug information");
}
