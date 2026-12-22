//! The value fixtures `scripts/value-fixtures.sh` builds with another rustup toolchain.
//!
//! `just test-values` runs that script and names its directory in
//! `FERROS_FIXTURE_TOOLCHAIN_DIR`. Everything here is read at run time: a compile-time path
//! or `cfg` would recompile every test binary on each toolchain switch (#1308).
#![cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "off macOS only the unit tests use it: no fixture runs there")
)]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::{env, fs};

use crate::fixture::source_newer_than;

/// The directory of an alternate-toolchain build. Set by `just test-values`.
const DIR_VAR: &str = "FERROS_FIXTURE_TOOLCHAIN_DIR";

/// A toolchain name, which `build.rs` used to read. `scripts/dwarfdump.sh` still does.
const TOOLCHAIN_VAR: &str = "FERROS_FIXTURE_TOOLCHAIN";

/// In a build's directory: the release that built it. Written last, and touched whenever
/// the script finds the build's inputs unchanged.
const RELEASE_FILE: &str = "rustc-release";

/// A directory of value fixtures and the `rustc` release that built them.
#[derive(Debug, PartialEq, Eq)]
struct ToolchainBuild
{
    directory: PathBuf,
    release: String,
}

impl ToolchainBuild
{
    /// The build in `directory` (the value of [`DIR_VAR`]), or `None` without one. `toolchain`
    /// is the value of [`TOOLCHAIN_VAR`]: alone it selects nothing, so it is an error rather
    /// than a run that silently tests the pinned toolchain.
    fn select(directory: Option<PathBuf>, toolchain: Option<String>) -> Result<Option<Self>, String>
    {
        let Some(directory) = directory else {
            return match toolchain.filter(|toolchain| !toolchain.is_empty()) {
                Some(toolchain) => Err(format!(
                    "{TOOLCHAIN_VAR}={toolchain} does not select the value fixtures; run `just test-values {toolchain}`, \
                     or set {DIR_VAR} to the directory `sh scripts/value-fixtures.sh {toolchain}` prints"
                )),
                None => Ok(None),
            };
        };
        // `export VAR=$(script)` hides the script's failure and leaves the variable empty.
        if directory.as_os_str().is_empty() {
            return Err(format!("{DIR_VAR} is set but empty: did scripts/value-fixtures.sh fail?"));
        }
        let stamp = directory.join(RELEASE_FILE);
        let release = fs::read_to_string(&stamp).map_err(|err| {
            format!(
                "{DIR_VAR} names no finished build of scripts/value-fixtures.sh: read {}: {err}",
                stamp.display()
            )
        })?;
        // Loader-reported image paths are compared with fixture paths.
        let directory = directory
            .canonicalize()
            .map_err(|err| format!("resolve {}: {err}", directory.display()))?;
        Ok(Some(Self {
            directory,
            release: release.trim().to_owned(),
        }))
    }

    /// The executable of fixture `name`, or `None` when the pinned toolchain always builds it.
    fn fixture(&self, name: &str) -> Result<Option<PathBuf>, String>
    {
        // `values_packed` tests the pinned rustc's compilation-unit layout (#415).
        if !name.starts_with("values_") || name == "values_packed" {
            return Ok(None);
        }
        let path = self.directory.join(format!("ferros-fixture-{name}"));
        if !path.is_file() {
            return Err(format!("fixture '{name}' has no build in {}", self.directory.display()));
        }
        let checked = fs::metadata(self.directory.join(RELEASE_FILE))
            .and_then(|meta| meta.modified())
            .map_err(|err| format!("inspect {}: {err}", self.directory.display()))?;
        if let Some(source) = source_newer_than(name, checked) {
            return Err(format!(
                "the build in {} is older than {}; run scripts/value-fixtures.sh again (`just test-values` does)",
                self.directory.display(),
                source.display()
            ));
        }
        Ok(Some(path))
    }
}

/// The build this process's environment selects.
fn selected() -> Option<&'static ToolchainBuild>
{
    static SELECTED: OnceLock<Option<ToolchainBuild>> = OnceLock::new();
    SELECTED
        .get_or_init(|| {
            ToolchainBuild::select(env::var_os(DIR_VAR).map(PathBuf::from), env::var(TOOLCHAIN_VAR).ok())
                .unwrap_or_else(|err| panic!("{err}"))
        })
        .as_ref()
}

/// Fixture `name` in the selected alternate-toolchain build, or `None` when Cargo's build of
/// it is the one to use.
///
/// # Panics
/// Panics if the selected build is unusable, or older than the fixture's sources.
pub fn value_fixture(name: &str) -> Option<PathBuf>
{
    selected()?.fixture(name).unwrap_or_else(|err| panic!("{err}"))
}

/// The release that built the value fixtures: the selected build's, or the pinned toolchain's.
///
/// # Panics
/// Panics if the selected build is unusable or the pinned `rustc` cannot be run.
pub fn rustc_release() -> &'static str
{
    static PINNED: OnceLock<String> = OnceLock::new();
    selected().map_or_else(|| PINNED.get_or_init(pinned_release).as_str(), |build| build.release.as_str())
}

/// The release of the `rustc` Cargo builds this workspace with. rustup's proxy resolves it
/// from `rust-toolchain.toml`, or from the override Cargo passes on in `RUSTUP_TOOLCHAIN`.
fn pinned_release() -> String
{
    let output = Command::new(env::var_os("RUSTC").unwrap_or_else(|| "rustc".into()))
        .arg("-vV")
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .output()
        .unwrap_or_else(|err| panic!("run rustc -vV: {err}"));
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .find_map(|line| line.strip_prefix("release: "))
        .unwrap_or_else(|| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            panic!("no release line in rustc -vV ({}):\n{stdout}{stderr}", output.status)
        })
        .trim()
        .to_owned()
}

/// Whether `release` (`1.92.0`, `1.101.0-nightly`) is Rust 1.`minor` or newer.
///
/// # Panics
/// Panics if `release` is not a Rust 1.x release.
pub fn release_at_least(release: &str, minor: u32) -> bool
{
    let built: u32 = release
        .strip_prefix("1.")
        .and_then(|rest| rest.split(['.', '-']).next())
        .and_then(|minor| minor.parse().ok())
        .unwrap_or_else(|| panic!("not a Rust 1.x release: {release}"));
    built >= minor
}

#[cfg(test)]
mod tests
{
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::scratch;

    #[test]
    fn the_directory_selects_its_fixtures_and_release_at_run_time()
    {
        let root = scratch::create_dir("ferros-toolchain-dir").canonicalize().unwrap();
        let build = |release: &str| {
            let directory = root.join(release);
            fs::create_dir(&directory).unwrap();
            fs::write(directory.join("ferros-fixture-values_shared"), release).unwrap();
            fs::write(directory.join(RELEASE_FILE), format!("{release}\n")).unwrap();
            ToolchainBuild::select(Some(directory), None).unwrap().unwrap()
        };
        for build in ["1.92.0", "1.97.0"].map(build) {
            let shared = build.fixture("values_shared").unwrap().expect("a value fixture");
            assert_eq!(fs::read_to_string(shared).unwrap(), build.release);
            // The pinned toolchain builds these whatever is selected.
            assert_eq!(build.fixture("hello"), Ok(None));
            assert_eq!(build.fixture("values_packed"), Ok(None));
            let missing = build.fixture("values_maps").unwrap_err();
            assert!(missing.contains("'values_maps' has no build"), "{missing}");
        }
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_build_older_than_its_sources_is_an_error()
    {
        let root = scratch::create_dir("ferros-toolchain-stale");
        fs::write(root.join("ferros-fixture-values_shared"), "").unwrap();
        fs::write(root.join(RELEASE_FILE), "1.92.0\n").unwrap();
        fs::File::options()
            .write(true)
            .open(root.join(RELEASE_FILE))
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1))
            .unwrap();
        let build = ToolchainBuild::select(Some(root.clone()), None).unwrap().unwrap();
        let stale = build.fixture("values_shared").unwrap_err();
        assert!(stale.contains("is older than"), "{stale}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_selection_without_a_finished_build_is_an_error()
    {
        assert_eq!(ToolchainBuild::select(None, None), Ok(None));
        assert_eq!(ToolchainBuild::select(None, Some(String::new())), Ok(None));
        let empty = ToolchainBuild::select(Some(PathBuf::new()), None).unwrap_err();
        assert!(empty.contains("set but empty"), "{empty}");
        let name_only = ToolchainBuild::select(None, Some("1.92".to_owned())).unwrap_err();
        assert!(name_only.contains("just test-values 1.92"), "{name_only}");

        let root = scratch::create_dir("ferros-toolchain-partial");
        let partial = ToolchainBuild::select(Some(root.clone()), None).unwrap_err();
        assert!(partial.contains("no finished build"), "{partial}");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn release_gates_compare_minor_versions()
    {
        assert!(release_at_least("1.97.0", 97));
        assert!(release_at_least("1.100.1", 97));
        assert!(!release_at_least("1.96.1", 97));
        assert!(release_at_least("1.101.0-nightly", 101));
    }
}
