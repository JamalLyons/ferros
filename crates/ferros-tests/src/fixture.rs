//! Fixture representations, locating logic, and source marker resolution.

use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::fs;
use std::path::{Path, PathBuf};

/// Error returned when locating a marker comment in fixture source code fails.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkerError
{
    /// The specified marker was not found in the source text.
    NotFound,
    /// The specified marker appeared more than once in the source text.
    Duplicate,
}

impl Display for MarkerError
{
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::NotFound => write!(f, "marker not found in source"),
            Self::Duplicate => write!(f, "marker found multiple times in source"),
        }
    }
}

impl Error for MarkerError {}

/// Searches fixture source code for a trailing `// BREAK: <marker>` comment.
///
/// Returns the 1-based line number of the matching line.
///
/// # Errors
///
/// Returns [`MarkerError::NotFound`] if the marker does not appear in `source`,
/// or [`MarkerError::Duplicate`] if it appears more than once.
pub fn find_marker(source: &str, marker: &str) -> Result<u32, MarkerError>
{
    let target = marker.trim();
    if target.is_empty() {
        return Err(MarkerError::NotFound);
    }

    let mut found_line = None;
    for (idx, line) in source.lines().enumerate() {
        let Ok(line_number) = u32::try_from(idx + 1) else {
            return Err(MarkerError::NotFound);
        };

        if let Some((_, after)) = line.split_once("// BREAK:")
            && after.split_whitespace().next() == Some(target)
        {
            if found_line.is_some() {
                return Err(MarkerError::Duplicate);
            }
            found_line = Some(line_number);
        }
    }

    found_line.ok_or(MarkerError::NotFound)
}

/// A built fixture binary and its associated paths.
#[derive(Debug, Clone)]
pub struct Fixture
{
    name: &'static str,
    path: PathBuf,
}

impl Fixture
{
    /// Creates a new fixture descriptor from its short name and executable path.
    ///
    /// The path is used as given. [`fixture!`](crate::fixture!) uses [`Fixture::stable`]
    /// instead, so tests do not read Cargo's uplifted executable.
    #[must_use]
    pub fn from_built(name: &'static str, path: &'static str) -> Self
    {
        Self {
            name,
            path: PathBuf::from(path),
        }
    }

    /// Creates a fixture descriptor for a stable executable path (and, on macOS, its dSYM).
    ///
    /// Every Cargo command removes and recreates the uplifted `target/debug/ferros-fixture-*`
    /// files, so a concurrent `cargo test` could otherwise find them missing (issue #84).
    /// The copy is made once per test process and fixture and keeps the executable's file
    /// name. `root` is the test crate's `CARGO_TARGET_TMPDIR`. On other systems the path is
    /// used as given.
    ///
    /// # Panics
    ///
    /// Panics when the copy cannot be made, for example when the fixture stays missing.
    ///
    /// When the value fixtures were built with `FERROS_FIXTURE_TOOLCHAIN` (see
    /// [`fixture_rustc`]), the test binary embeds a private build directory that later
    /// builds leave intact. A `values_*` fixture uses that path directly.
    #[must_use]
    pub fn stable(name: &'static str, path: &'static str, root: &'static str) -> Self
    {
        #[cfg(target_os = "macos")]
        let path = toolchain_build(name).unwrap_or_else(|| crate::staging::staged(Path::new(path), Path::new(root)));
        #[cfg(not(target_os = "macos"))]
        let (path, _) = (PathBuf::from(path), root);
        Self { name, path }
    }

    /// Returns the short name of the fixture (e.g. `"hello"`).
    #[must_use]
    pub fn name(&self) -> &str
    {
        self.name
    }

    /// Returns the path to the fixture executable (for [`fixture!`](crate::fixture!), the
    /// stable path).
    #[must_use]
    pub fn path(&self) -> &Path
    {
        &self.path
    }

    /// Returns the path to the fixture's Rust source file: `fixtures/<name>.rs`, or
    /// `fixtures/<name>/main.rs` for a fixture built from a directory (`shared_lib`).
    ///
    /// A C fixture's path is its Rust stub; its markers are in [`Fixture::source_paths`].
    #[must_use]
    pub fn source_path(&self) -> PathBuf
    {
        let single = fixtures_dir().join(format!("{}.rs", self.name));
        let directory = fixtures_dir().join(self.name).join("main.rs");
        if !single.is_file() && directory.is_file() {
            directory
        } else {
            single
        }
    }

    /// Returns every source file of the fixture that exists, in search order:
    /// `fixtures/<name>.rs`, `fixtures/c/<name>.c`, and `fixtures/<name>/main.rs`.
    ///
    /// [`Fixture::marker_line`] searches these. Other files of a directory fixture (its
    /// `lib.rs`) are reached with [`Fixture::marker_line_in`].
    #[must_use]
    pub fn source_paths(&self) -> Vec<PathBuf>
    {
        let dir = fixtures_dir();
        let mut paths = vec![
            dir.join(format!("{}.rs", self.name)),
            dir.join("c").join(format!("{}.c", self.name)),
            dir.join(self.name).join("main.rs"),
        ];
        paths.retain(|path| path.is_file());
        paths
    }

    /// Returns the path to the fixture's `.dSYM` bundle on macOS.
    #[must_use]
    pub fn dsym_path(&self) -> PathBuf
    {
        PathBuf::from(format!("{}.dSYM", self.path.display()))
    }

    /// Resolves a marker name to its 1-based line number in the fixture's sources.
    ///
    /// Searches every file of [`Fixture::source_paths`], so a C fixture's markers (in
    /// `fixtures/c/<name>.c`) and a directory fixture's `main.rs` markers resolve too.
    ///
    /// # Panics
    ///
    /// Panics if the fixture has no source file, a source cannot be read, or the marker is
    /// missing from every source or appears more than once across them.
    #[must_use]
    pub fn marker_line(&self, marker: &str) -> u32
    {
        self.marker_source(marker).1
    }

    /// Resolves a marker to the source file that holds it and its 1-based line there.
    ///
    /// The file is searched as for [`Fixture::marker_line`]. The returned path is relative
    /// to the `fixtures/` directory (`nested_calls.rs`, `c/long_jump.c`,
    /// `shared_lib/main.rs`), so it also works as a `file:line` breakpoint's file.
    ///
    /// # Panics
    ///
    /// As for [`Fixture::marker_line`].
    #[must_use]
    pub fn marker_source(&self, marker: &str) -> (String, u32)
    {
        let sources = self.source_paths();
        assert!(
            !sources.is_empty(),
            "fixture '{}' has no source file under {}",
            self.name,
            fixtures_dir().display()
        );
        let mut found = None;
        for path in &sources {
            match find_marker(&read_source(self.name, path), marker) {
                Ok(line) => {
                    if let Some((other, _)) = &found {
                        let files = format!("{other} and {}", relative(path));
                        panic!("marker '{marker}' appeared in both {files} of fixture '{}'", self.name);
                    }
                    found = Some((relative(path), line));
                }
                Err(MarkerError::NotFound) => {}
                Err(MarkerError::Duplicate) => {
                    panic!(
                        "marker '{marker}' appeared more than once in fixture '{}' at {}",
                        self.name,
                        path.display()
                    );
                }
            }
        }
        found.unwrap_or_else(|| {
            let searched: Vec<String> = sources.iter().map(|path| relative(path)).collect();
            panic!(
                "marker '{marker}' not found in fixture '{}' (searched {searched:?})",
                self.name
            )
        })
    }

    /// Resolves a marker to its 1-based line in `file`, a path relative to the `fixtures/`
    /// directory (for example `"shared_lib/lib.rs"` or `"c/long_jump.c"`).
    ///
    /// # Panics
    ///
    /// Panics if `file` cannot be read, or if the marker is missing from it or appears
    /// more than once.
    #[must_use]
    pub fn marker_line_in(&self, file: &str, marker: &str) -> u32
    {
        let path = fixtures_dir().join(file);
        match find_marker(&read_source(self.name, &path), marker) {
            Ok(line) => line,
            Err(MarkerError::NotFound) => {
                panic!("marker '{marker}' not found in fixture '{}' at {}", self.name, path.display());
            }
            Err(MarkerError::Duplicate) => {
                panic!(
                    "marker '{marker}' appeared more than once in fixture '{}' at {}",
                    self.name,
                    path.display()
                );
            }
        }
    }
}

/// The crate's `fixtures/` directory.
fn fixtures_dir() -> PathBuf
{
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

/// `path` relative to `fixtures/`, with `/` separators.
fn relative(path: &Path) -> String
{
    let dir = fixtures_dir();
    let relative = path.strip_prefix(&dir).unwrap_or(path);
    relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn read_source(name: &str, path: &Path) -> String
{
    fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read fixture source for '{name}' at {}: {err}", path.display()))
}

/// Names of the `// BREAK: <name>` markers in `source`, in file order.
#[must_use]
pub fn markers(source: &str) -> Vec<&str>
{
    source
        .lines()
        .filter_map(|line| line.split_once("// BREAK:"))
        .filter_map(|(_, after)| after.split_whitespace().next())
        .collect()
}

/// The release of the `rustc` that built the value fixtures (`values_*`), for example
/// `"1.92.0"`.
///
/// That is the pinned toolchain unless `FERROS_FIXTURE_TOOLCHAIN` named another one when
/// this crate was built (see "Debuggee toolchains" in the crate README). A test whose
/// expected output depends on the debuggee's std can branch on the
/// `fixture_rustc_at_least = "1.N"` cfg instead, which `build.rs` sets for every release up
/// to this one.
#[must_use]
pub const fn fixture_rustc() -> &'static str
{
    env!("FERROS_FIXTURE_RUSTC")
}

/// The build of value fixture `name` made with `FERROS_FIXTURE_TOOLCHAIN`, if there is one.
#[cfg(target_os = "macos")]
fn toolchain_build(name: &str) -> Option<PathBuf>
{
    let directory = option_env!("FERROS_FIXTURE_TOOLCHAIN_DIR")?;
    // `values_packed` tests the pinned rustc's unit layout (`PINNED_FIXTURES` in build.rs).
    if !name.starts_with("values_") || name == "values_packed" {
        return None;
    }
    let path = Path::new(directory).join(format!("ferros-fixture-{name}"));
    assert!(
        path.is_file(),
        "fixture {name} has no build in {directory}; build.rs compiles every fixtures/values_*.rs there"
    );
    Some(path)
}

/// Locates a built fixture binary by short name using compile-time cargo environment
/// variables, and returns its stable path (see [`Fixture::stable`]).
///
/// Only usable in integration tests, where Cargo sets `CARGO_TARGET_TMPDIR`.
#[macro_export]
macro_rules! fixture {
    ($name:literal) => {
        $crate::Fixture::stable(
            $name,
            env!(concat!("CARGO_BIN_EXE_ferros-fixture-", $name)),
            env!("CARGO_TARGET_TMPDIR"),
        )
    };
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn test_find_marker_found()
    {
        let src = "fn main() {\n    let x = 1; // BREAK: hello_print\n}";
        assert_eq!(find_marker(src, "hello_print"), Ok(2));
    }

    #[test]
    fn test_find_marker_not_found()
    {
        let src = "fn main() {\n    let x = 1; // BREAK: hello_print\n}";
        assert_eq!(find_marker(src, "missing"), Err(MarkerError::NotFound));
    }

    #[test]
    fn test_find_marker_duplicate()
    {
        let src = "fn main() {\n    let x = 1; // BREAK: dup\n    let y = 2; // BREAK: dup\n}";
        assert_eq!(find_marker(src, "dup"), Err(MarkerError::Duplicate));
    }

    #[test]
    fn test_find_marker_exact_name_matching()
    {
        let src = "fn main() {\n    let a = 1; // BREAK: in_ab\n    let b = 2; // BREAK: in_a\n}";
        assert_eq!(find_marker(src, "in_a"), Ok(3));
        assert_eq!(find_marker(src, "in_ab"), Ok(2));
        assert_eq!(find_marker(src, "in"), Err(MarkerError::NotFound));
    }

    #[test]
    fn markers_lists_names_in_file_order()
    {
        let src = "a(); // BREAK: first\nb();\nc(); // BREAK: second trailing words\n";
        assert_eq!(markers(src), ["first", "second"]);
    }

    #[test]
    fn marker_line_falls_back_to_the_c_source()
    {
        let fixture = Fixture::from_built("long_jump", "unused");
        let (file, line) = fixture.marker_source("call_middle");
        assert_eq!(file, "c/long_jump.c");
        assert_eq!(fixture.marker_line("call_middle"), line);
        assert_eq!(fixture.marker_line_in("c/long_jump.c", "call_middle"), line);
    }

    #[test]
    fn marker_line_falls_back_to_a_directory_main()
    {
        let fixture = Fixture::from_built("shared_lib", "unused");
        assert!(fixture.source_path().ends_with("shared_lib/main.rs"));
        assert_eq!(fixture.marker_source("before_call").0, "shared_lib/main.rs");
        assert!(fixture.marker_line_in("shared_lib/lib.rs", "in_exported") > 0);
    }

    #[test]
    #[should_panic(expected = "not found in fixture 'shared_lib'")]
    fn marker_line_does_not_search_a_directory_library()
    {
        let _ = Fixture::from_built("shared_lib", "unused").marker_line("in_exported");
    }

    #[test]
    fn test_find_marker_one_based_numbering()
    {
        let src = "// BREAK: top_line\nfn main() {}\n// BREAK: third_line";
        assert_eq!(find_marker(src, "top_line"), Ok(1));
        assert_eq!(find_marker(src, "third_line"), Ok(3));
    }
}
