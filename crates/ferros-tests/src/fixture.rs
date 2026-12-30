//! Fixture representations, locating logic, and source marker resolution.

use std::error::Error;
use std::fmt::{self, Display, Formatter};
use std::fs;
use std::path::{Path, PathBuf};
#[cfg(any(target_os = "macos", test))]
use std::time::SystemTime;

use ferros_core::BreakpointLocation;

#[cfg(target_os = "macos")]
use crate::toolchain_dir;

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

/// The marker named by a trailing `// BREAK: <marker>` comment on `line`, if any.
fn marker_on(line: &str) -> Option<&str>
{
    line.split_once("// BREAK:")
        .and_then(|(_, after)| after.split_whitespace().next())
}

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

        if marker_on(line) == Some(target) {
            if found_line.is_some() {
                return Err(MarkerError::Duplicate);
            }
            found_line = Some(line_number);
        }
    }

    found_line.ok_or(MarkerError::NotFound)
}

/// The names of every `// BREAK: <marker>` comment in `source`, in file order.
#[must_use]
pub fn marker_names(source: &str) -> Vec<&str>
{
    source.lines().filter_map(marker_on).collect()
}

/// The fixture sources directory, `crates/ferros-tests/fixtures`.
fn fixtures_dir() -> PathBuf
{
    Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures")
}

/// Reads fixture source `path`, panicking with the fixture's name when it cannot.
fn read_source(name: &str, path: &Path) -> String
{
    fs::read_to_string(path)
        .unwrap_or_else(|err| panic!("failed to read fixture source for '{name}' at {}: {err}", path.display()))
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
    /// With `FERROS_FIXTURE_TOOLCHAIN_DIR` set (see [`fixture_rustc`]), a `values_*` fixture is
    /// the one in that directory, used in place: no Cargo command touches it.
    #[must_use]
    pub fn stable(name: &'static str, path: &'static str, root: &'static str) -> Self
    {
        #[cfg(target_os = "macos")]
        let path = toolchain_dir::value_fixture(name).unwrap_or_else(|| {
            let built = Path::new(path);
            let check_age = std::env::var_os(SOURCES_VERIFIED).is_none();
            verify_fixture_fresh(name, built, check_age).unwrap_or_else(|err| panic!("{err}"));
            crate::staging::staged(built, Path::new(root))
        });
        #[cfg(not(target_os = "macos"))]
        let (path, _) = (PathBuf::from(path), root);
        Self { name, path }
    }

    /// The same fixture (name, sources and markers) at another executable path, such as a
    /// copy a test made and signed differently.
    #[must_use]
    pub fn at(&self, path: impl Into<PathBuf>) -> Self
    {
        Self {
            name: self.name,
            path: path.into(),
        }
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

    /// Returns the path to the fixture's primary source file: the first of
    /// `fixtures/<name>.rs`, `fixtures/c/<name>.c` and `fixtures/<name>/main.rs` that exists
    /// (`fixtures/<name>.rs` when none does).
    ///
    /// A C fixture keeps a Rust stub at `fixtures/<name>.rs`, so this is the stub; its
    /// markers are in the C file, which [`Fixture::marker_line`] also searches.
    #[must_use]
    pub fn source_path(&self) -> PathBuf
    {
        self.source_files()
            .into_iter()
            .next()
            .unwrap_or_else(|| fixtures_dir().join(format!("{}.rs", self.name)))
    }

    /// The fixture's source files that hold markers, in search order: `fixtures/<name>.rs`,
    /// `fixtures/c/<name>.c` and `fixtures/<name>/main.rs`, each only if it exists.
    fn source_files(&self) -> Vec<PathBuf>
    {
        let dir = fixtures_dir();
        vec![
            dir.join(format!("{}.rs", self.name)),
            dir.join("c").join(format!("{}.c", self.name)),
            dir.join(self.name).join("main.rs"),
        ]
        .into_iter()
        .filter(|path| path.is_file())
        .collect()
    }

    /// Returns the path to the fixture's `.dSYM` bundle on macOS.
    #[must_use]
    pub fn dsym_path(&self) -> PathBuf
    {
        PathBuf::from(format!("{}.dSYM", self.path.display()))
    }

    /// Resolves a marker name to its 1-based line number in the fixture source.
    ///
    /// Searches every file [`Fixture::source_path`] lists as a candidate: `fixtures/<name>.rs`,
    /// `fixtures/c/<name>.c` (a C fixture's program) and `fixtures/<name>/main.rs` (a
    /// multi-file fixture's executable). For another file of a multi-file fixture, use
    /// [`Fixture::marker_line_in`].
    ///
    /// # Panics
    ///
    /// Panics if a source file cannot be read, if the fixture has no source file, or if the
    /// marker is missing or appears more than once across them.
    #[must_use]
    pub fn marker_line(&self, marker: &str) -> u32
    {
        self.marker_source(marker).1
    }

    /// Resolves `marker` to its 1-based line number in `file`, a path relative to
    /// `crates/ferros-tests/fixtures` (for example `"shared_lib/lib.rs"` or
    /// `"c/long_jump.c"`).
    ///
    /// # Panics
    ///
    /// Panics if the file cannot be read, or if the marker is missing or appears more than
    /// once in it.
    #[must_use]
    pub fn marker_line_in(&self, file: &str, marker: &str) -> u32
    {
        let path = fixtures_dir().join(file);
        let source = read_source(self.name, &path);
        match find_marker(&source, marker) {
            Ok(line) => line,
            Err(err) => {
                let at = format!("fixture '{}' at {}", self.name, path.display());
                panic!("marker '{marker}' in {at}: {err}")
            }
        }
    }

    /// A line breakpoint location at `marker` (see [`Fixture::marker_line`]). Its file is
    /// the marker's source path relative to `crates/ferros-tests/fixtures`, which matches
    /// the debug info's path on component boundaries: `nested_calls.rs`, `c/long_jump.c`,
    /// `shared_lib/main.rs`.
    ///
    /// # Panics
    ///
    /// As for [`Fixture::marker_line`].
    #[must_use]
    pub fn marker_location(&self, marker: &str) -> BreakpointLocation
    {
        let (path, line) = self.marker_source(marker);
        let file = path
            .strip_prefix(fixtures_dir())
            .expect("fixture sources are under fixtures/")
            .to_str()
            .expect("utf-8 fixture path")
            .to_owned();
        BreakpointLocation::Line { file, line }
    }

    /// The source file holding `marker` and its 1-based line there.
    fn marker_source(&self, marker: &str) -> (PathBuf, u32)
    {
        let files = self.source_files();
        assert!(
            !files.is_empty(),
            "fixture '{}' has no source file under {}",
            self.name,
            fixtures_dir().display()
        );
        let mut found: Option<(PathBuf, u32)> = None;
        for path in files {
            let source = read_source(self.name, &path);
            match find_marker(&source, marker) {
                Ok(line) => {
                    if let Some((first, _)) = &found {
                        let both = format!("{} and {}", first.display(), path.display());
                        panic!(
                            "marker '{marker}' appeared in more than one source of fixture '{}': {both}",
                            self.name
                        );
                    }
                    found = Some((path, line));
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
            let searched: Vec<String> = self.source_files().iter().map(|p| p.display().to_string()).collect();
            panic!(
                "marker '{marker}' not found in fixture '{}' (searched {})",
                self.name,
                searched.join(", ")
            )
        })
    }
}

/// The release of the `rustc` that built the value fixtures (`values_*`), for example
/// `"1.92.0"`.
///
/// That is the pinned toolchain unless `FERROS_FIXTURE_TOOLCHAIN_DIR` names a directory
/// `scripts/value-fixtures.sh` built with another one, as `just test-values` does (see
/// "Debuggee toolchains" in the crate README). Read at run time, once per process, so
/// switching toolchains recompiles nothing.
///
/// # Panics
///
/// Panics when the release cannot be read.
#[cfg(target_os = "macos")]
#[must_use]
pub fn fixture_rustc() -> &'static str
{
    toolchain_dir::rustc_release()
}

/// Whether Rust 1.`minor` or newer built the value fixtures (see [`fixture_rustc`]), for a
/// test whose expected output depends on the debuggee's std.
///
/// # Panics
///
/// As for [`fixture_rustc`].
#[cfg(target_os = "macos")]
#[must_use]
pub fn fixture_rustc_at_least(minor: u32) -> bool
{
    toolchain_dir::release_at_least(fixture_rustc(), minor)
}

/// Set by `just test-values` once it has compared the fixture sources with the checksums in
/// an unpacked `just values-bundle` file. In a fresh checkout those sources are newer than the
/// fixtures built from them (issue #1373), so [`Fixture::stable`] then skips the age check.
#[cfg(target_os = "macos")]
const SOURCES_VERIFIED: &str = "FERROS_FIXTURE_SOURCES_VERIFIED";

/// Checks that `built` exists and, with `check_age`, that it is at least as new as every
/// source file of fixture `name` under `crates/ferros-tests/fixtures`.
///
/// Fixtures live in the separate `ferros-fixtures` package, so running `cargo nextest run
/// -p ferros-tests` alone will not build or rebuild them. Failing loudly here catches a
/// missing or stale binary immediately instead of testing stale DWARF or spinning in
/// staging.
#[cfg(any(target_os = "macos", test))]
fn verify_fixture_fresh(name: &str, built: &Path, check_age: bool) -> Result<(), String>
{
    use std::io::ErrorKind;
    use std::time::{Duration, Instant};

    // Cargo briefly unlinks an uplifted binary during a concurrent build (#84); give it a
    // short window before reporting the fixture missing.
    let deadline = Instant::now() + Duration::from_millis(250);
    let built_mtime = loop {
        match fs::metadata(built).and_then(|meta| meta.modified()) {
            Ok(mtime) => break mtime,
            Err(err) if err.kind() == ErrorKind::NotFound && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {
                return Err(format!(
                    "fixture '{name}' is missing at {}; build fixtures first with: cargo build -p ferros-fixtures (or run \
                     via `just test-integration`)",
                    built.display()
                ));
            }
            Err(err) => {
                return Err(format!("inspect fixture '{name}' at {}: {err}", built.display()));
            }
        }
    };

    if check_age && let Some(source) = source_newer_than(name, built_mtime) {
        return Err(format!(
            "fixture '{name}' at {} is older than its source {}; rebuild fixtures with: cargo build -p ferros-fixtures (or \
             run via `just test-integration`)",
            built.display(),
            source.display()
        ));
    }
    Ok(())
}

/// A source file of fixture `name` modified after `built`, if there is one.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn source_newer_than(name: &str, built: SystemTime) -> Option<PathBuf>
{
    fixture_sources_for_freshness(name).into_iter().find(|source| {
        fs::metadata(source)
            .and_then(|meta| meta.modified())
            .is_ok_and(|modified| built < modified)
    })
}

/// Source files whose edits require rebuilding fixture `name`.
#[cfg(any(target_os = "macos", test))]
fn fixture_sources_for_freshness(name: &str) -> Vec<PathBuf>
{
    let dir = fixtures_dir();
    let mut sources = vec![
        dir.join(format!("{name}.rs")),
        dir.join("c").join(format!("{name}.c")),
        dir.join("asm").join(format!("{name}.s")),
        dir.join(name).join("main.rs"),
        dir.join(name).join("lib.rs"),
    ];
    if name == "values_basic" {
        sources.push(dir.join("c/values_registers.c"));
    }
    // Built from `old_tokio`'s source with an older Tokio, by `build.rs`.
    if name == "old_tokio_1_22" {
        sources.push(dir.join("old_tokio/main.rs"));
    }
    if name == "symbols" {
        sources.push(dir.join("symbols/left/twin.rs"));
        sources.push(dir.join("symbols/right/twin.rs"));
    }
    sources.into_iter().filter(|path| path.is_file()).collect()
}

/// Locates a built fixture binary by short name using the compile-time path emitted by
/// `build.rs`, and returns its stable path (see [`Fixture::stable`]).
///
/// Only usable in integration tests, where Cargo sets `CARGO_TARGET_TMPDIR`.
#[macro_export]
macro_rules! fixture {
    ($name:literal) => {
        $crate::Fixture::stable(
            $name,
            env!(concat!("FERROS_FIXTURE_BIN_", $name)),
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
    fn test_marker_names_in_file_order()
    {
        let src = "a(); // BREAK: first\nb();\nc(); // BREAK: second extra words\n";
        assert_eq!(marker_names(src), ["first", "second"]);
    }

    #[test]
    fn test_marker_line_searches_c_source()
    {
        let fixture = Fixture::from_built("long_jump", "unused");
        let path = fixtures_dir().join("c/long_jump.c");
        let expected = find_marker(&fs::read_to_string(path).expect("read"), "call_middle").expect("marker");
        assert_eq!(fixture.marker_line("call_middle"), expected);
        assert_eq!(
            fixture.marker_location("call_middle"),
            BreakpointLocation::Line {
                file: "c/long_jump.c".into(),
                line: expected,
            }
        );
    }

    #[test]
    fn test_marker_line_searches_multi_file_main()
    {
        let fixture = Fixture::from_built("shared_lib", "unused");
        assert_eq!(fixture.source_path(), fixtures_dir().join("shared_lib/main.rs"));
        let main = fs::read_to_string(fixtures_dir().join("shared_lib/main.rs")).expect("read");
        let lib = fs::read_to_string(fixtures_dir().join("shared_lib/lib.rs")).expect("read");
        assert_eq!(
            fixture.marker_line("before_call"),
            find_marker(&main, "before_call").expect("main")
        );
        assert_eq!(
            fixture.marker_line_in("shared_lib/lib.rs", "in_exported"),
            find_marker(&lib, "in_exported").expect("lib")
        );
    }

    #[test]
    #[should_panic(expected = "not found in fixture 'shared_lib'")]
    fn test_marker_line_does_not_search_other_library_files()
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

    #[test]
    fn a_fixture_built_from_another_fixtures_source_is_checked_against_it()
    {
        let source = fixtures_dir().join("old_tokio/main.rs");
        let expected = std::slice::from_ref(&source);
        assert_eq!(fixture_sources_for_freshness("old_tokio"), expected);
        assert_eq!(fixture_sources_for_freshness("old_tokio_1_22"), expected);
    }

    #[test]
    fn verify_fixture_fresh_fails_loudly_when_missing()
    {
        let missing = std::env::temp_dir().join("ferros-nonexistent-fixture-binary-1306");
        let _ = fs::remove_file(&missing);
        let err = verify_fixture_fresh("hello", &missing, true).expect_err("missing fixture must fail");
        assert!(verify_fixture_fresh("hello", &missing, false).is_err());
        assert!(err.contains("is missing"), "{err}");
        assert!(err.contains("cargo build -p ferros-fixtures"), "{err}");
    }

    #[test]
    fn verify_fixture_fresh_fails_loudly_when_older_than_source()
    {
        let dir = std::env::temp_dir().join(format!("ferros-stale-fixture-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let binary = dir.join("ferros-fixture-hello");
        fs::write(&binary, b"").expect("write dummy binary");
        // Set the dummy binary's mtime to UNIX_EPOCH (1970), well before fixtures/hello.rs.
        let file = fs::File::options().write(true).open(&binary).expect("open dummy binary");
        file.set_modified(std::time::SystemTime::UNIX_EPOCH).expect("set old mtime");
        drop(file);

        let err = verify_fixture_fresh("hello", &binary, true).expect_err("stale fixture must fail");
        assert_eq!(verify_fixture_fresh("hello", &binary, false), Ok(()));
        assert!(err.contains("is older than its source"), "{err}");
        assert!(err.contains("cargo build -p ferros-fixtures"), "{err}");
        let _ = fs::remove_dir_all(&dir);
    }
}
