//! A program and a shared library whose sources a test edits after the build (issue #1397).

use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fs, io};

use crate::harness::TestContext;
use crate::relative_paths::{rustc, write};
use crate::{Fixture, find_marker, scratch};

/// The program's `main.rs`. With the argument `crash` it writes to address 8.
const MAIN: &str = r#"#[link(name = "plugin")]
unsafe extern "C" {
    safe fn plugin_add(value: u32) -> u32;
}

fn main()
{
    if std::env::args().nth(1).as_deref() == Some("crash") {
        unsafe { (8 as *mut u32).write_volatile(1) }; // BREAK: crash
    }
    let sum = plugin_add(2);
    println!("sum {sum}"); // BREAK: in_main
}
"#;

/// The shared library's `plugin.rs`.
const PLUGIN: &str = r#"#[no_mangle]
#[inline(never)]
pub extern "C" fn plugin_add(value: u32) -> u32
{
    std::hint::black_box(value) + 1 // BREAK: in_plugin
}
"#;

/// The places the program stops at with a breakpoint on each, in order: file and marker.
pub const STOPS: &[(&str, &str)] = &[("plugin.rs", "in_plugin"), ("main.rs", "in_main")];

/// A program built from `main.rs` that calls `plugin_add` of the shared library built from
/// `plugin.rs`, both recorded under their absolute paths.
#[derive(Debug)]
pub struct StaleSource
{
    /// The build directory, without symbolic links.
    pub directory: PathBuf,
    /// The built program.
    pub fixture: Fixture,
}

impl StaleSource
{
    /// Build both in a scratch directory removed when the test ends. Neither source is
    /// newer than what was built from it.
    ///
    /// # Panics
    /// Panics if a file cannot be written or `rustc` fails.
    #[must_use]
    pub fn build(t: &TestContext) -> Self
    {
        let directory = scratch::create_dir("ferros-stale-source");
        t.remove_on_cleanup(directory.clone());
        let directory = directory.canonicalize().expect("resolve the scratch directory");
        let path = |name: &str| directory.join(name).to_str().expect("UTF-8 path").to_owned();
        write(&directory.join("main.rs"), MAIN);
        write(&directory.join("plugin.rs"), PLUGIN);
        let install_name = format!("-Clink-arg=-Wl,-install_name,{}", path("libplugin.dylib"));
        rustc(&directory, "plugin", &path("plugin.rs"), "cdylib", &[&install_name]);
        rustc(&directory, "app", &path("main.rs"), "bin", &["-L."]);
        let fixture = Fixture::from_built("stale_source", Box::leak(path("app").into_boxed_str()));
        Self { directory, fixture }
    }

    /// The absolute path of `file` (`main.rs` or `plugin.rs`).
    ///
    /// # Panics
    /// Panics if the path is not UTF-8.
    #[must_use]
    pub fn path(&self, file: &str) -> String
    {
        self.directory.join(file).to_str().expect("UTF-8 path").to_owned()
    }

    /// `<path>:<line>` of `marker` in `file` as it is now.
    ///
    /// # Panics
    /// Panics if the file or the marker does not exist.
    #[must_use]
    pub fn location(&self, file: &str, marker: &str) -> String
    {
        let path = self.path(file);
        let text = fs::read_to_string(&path).expect("read a source file");
        let line = find_marker(&text, marker).unwrap_or_else(|error| panic!("{file}: {error:?}"));
        format!("{path}:{line}")
    }

    /// Add a line at the top of `file`, a minute after `image` (`app` or `libplugin.dylib`)
    /// was built.
    ///
    /// # Panics
    /// Panics if a file cannot be read or written.
    pub fn edit(&self, file: &str, image: &str)
    {
        let file = self.directory.join(file);
        let text = fs::read_to_string(&file).expect("read a source file");
        write(&file, &format!("// a new line\n{text}"));
        set_later(&file, &self.directory.join(image)).expect("set the modification time");
    }

    /// The text of the notice for a stop in `file`, edited after `image` was built.
    #[must_use]
    pub fn notice(&self, file: &str, image: &str) -> String
    {
        format!(
            "{} changed after {} was built: its lines may not be the ones that were compiled",
            self.path(file),
            self.path(image)
        )
    }
}

/// Make `file` one minute newer than `image`.
fn set_later(file: &Path, image: &Path) -> io::Result<()>
{
    let built = fs::metadata(image)?.modified()?;
    fs::File::open(file)?.set_modified(built + Duration::from_secs(60))
}
