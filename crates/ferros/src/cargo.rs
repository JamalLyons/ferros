//! `ferros run` and `ferros test`: build a Cargo target and find the executable to launch.
//!
//! `ferros run` runs `cargo build --message-format=json-render-diagnostics` and
//! `ferros test` runs `cargo test --no-run --message-format=json-render-diagnostics`;
//! Cargo's progress and compiler diagnostics stay on stderr as text, and each
//! `compiler-artifact` message on stdout names the executables it produced
//! ([`executables`]). Exactly one must match ([`pick`]); otherwise the error lists the
//! candidates with the flag that selects each. For `ferros run` with no `--bin` or
//! `--example`, several binaries of one package that sets Cargo's `default-run` launch
//! that binary, as `cargo run` does ([`default_run`] reads it from `cargo metadata`).

use std::ffi::OsString;
use std::fmt::{self, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use clap::Args;
use serde_json::Value;

/// Which Cargo package and build profile, shared by `ferros run` and `ferros test`.
#[derive(Args, Debug, Clone, Default)]
pub struct CargoPackage
{
    /// Build the target in this workspace package (Cargo's `--package`)
    #[arg(long, short = 'p', value_name = "SPEC")]
    pub package: Option<String>,
    /// Build with the release profile (Cargo's `--release`)
    #[arg(long)]
    pub release: bool,
    /// Path to the Cargo.toml of the project to build (Cargo's `--manifest-path`)
    #[arg(long, value_name = "PATH")]
    pub manifest_path: Option<PathBuf>,
}

/// Which binary `ferros run` builds and launches.
#[derive(Args, Debug, Clone, Default)]
pub struct RunTarget
{
    /// Build and launch the binary target NAME (Cargo's `--bin`); with `test`, its unit-test binary
    #[arg(long, value_name = "NAME", conflicts_with = "example")]
    pub bin: Option<String>,
    /// Build and launch the example NAME (Cargo's `--example`)
    #[arg(long, value_name = "NAME")]
    pub example: Option<String>,
    #[command(flatten)]
    pub package: CargoPackage,
}

/// Which test binary `ferros test` builds and launches.
#[derive(Args, Debug, Clone, Default)]
pub struct TestTarget
{
    /// Build and launch the integration test target NAME (Cargo's `--test`)
    #[arg(long = "test", value_name = "NAME", conflicts_with_all = ["lib", "bin"])]
    pub test: Option<String>,
    /// Build and launch the library's unit-test binary (Cargo's `--lib`)
    #[arg(long, conflicts_with = "bin")]
    pub lib: bool,
    /// Build and launch the binary target NAME (Cargo's `--bin`); with `test`, its unit-test binary
    #[arg(long, value_name = "NAME")]
    pub bin: Option<String>,
    #[command(flatten)]
    pub package: CargoPackage,
}

/// What to build: a `ferros run` binary or a `ferros test` test binary.
#[derive(Debug, Clone)]
pub enum Build
{
    Run(RunTarget),
    Test(TestTarget),
}

/// A failed build or an executable that could not be picked.
#[derive(Debug, PartialEq, Eq)]
pub enum CargoError
{
    /// Cargo could not be started or its output read.
    Spawn(String),
    /// Cargo exited with a failure; its diagnostics are already on stderr.
    Failed(String),
    /// The build produced no executable that fits.
    NoExecutable(String),
    /// More than one executable fits; each is listed with the flag that picks it.
    Ambiguous(String),
}

impl fmt::Display for CargoError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Spawn(text) | Self::Failed(text) | Self::NoExecutable(text) | Self::Ambiguous(text) => f.write_str(text),
        }
    }
}

/// One executable a build produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Executable
{
    /// The package's name.
    pub package: String,
    /// The target's name (`--bin`, `--example`, `--test` NAME).
    pub name: String,
    /// The target's kinds, as Cargo prints them (`bin`, `example`, `test`, `lib`, ...).
    pub kind: Vec<String>,
    /// Built with the test harness (a `cargo test` binary).
    pub test: bool,
    /// Where the executable is.
    pub path: PathBuf,
}

impl Executable
{
    /// The Cargo selection flag for this executable under `build`: `--bin NAME`,
    /// `--example NAME`, `--test NAME` or `--lib`.
    fn flag(&self, build: &Build) -> String
    {
        let has = |kind: &str| self.kind.iter().any(|k| k == kind);
        match build {
            Build::Run(_) if has("example") => format!("--example {}", self.name),
            Build::Run(_) => format!("--bin {}", self.name),
            Build::Test(_) if has("test") => format!("--test {}", self.name),
            Build::Test(_) if has("bin") => format!("--bin {}", self.name),
            Build::Test(_) => "--lib".to_owned(),
        }
    }
}

impl Build
{
    /// The cargo subcommand: `ferros` name and arguments.
    fn command_name(&self) -> &'static str
    {
        match self {
            Self::Run(_) => "ferros run",
            Self::Test(_) => "ferros test",
        }
    }

    const fn package(&self) -> &CargoPackage
    {
        match self {
            Self::Run(target) => &target.package,
            Self::Test(target) => &target.package,
        }
    }

    /// The arguments after `cargo`.
    pub fn cargo_args(&self) -> Vec<OsString>
    {
        let mut args: Vec<OsString> = Vec::new();
        match self {
            Self::Run(target) => {
                args.push("build".into());
                if let Some(bin) = &target.bin {
                    args.extend(["--bin".into(), bin.into()]);
                }
                if let Some(example) = &target.example {
                    args.extend(["--example".into(), example.into()]);
                }
            }
            Self::Test(target) => {
                args.extend(["test".into(), "--no-run".into()]);
                if let Some(test) = &target.test {
                    args.extend(["--test".into(), test.into()]);
                }
                if target.lib {
                    args.push("--lib".into());
                }
                if let Some(bin) = &target.bin {
                    args.extend(["--bin".into(), bin.into()]);
                }
            }
        }
        let package = self.package();
        if let Some(spec) = &package.package {
            args.extend(["--package".into(), spec.into()]);
        }
        if package.release {
            args.push("--release".into());
        }
        if let Some(path) = &package.manifest_path {
            args.extend(["--manifest-path".into(), path.into()]);
        }
        args.push("--message-format=json-render-diagnostics".into());
        args
    }

    /// Whether `executable` is one this build launches: a non-test `bin` or `example`
    /// for `run`, a test-harness `lib`, `bin` or `test` binary for `test`.
    fn wants(&self, executable: &Executable) -> bool
    {
        match self {
            Self::Run(_) => !executable.test && executable.kind.iter().any(|k| k == "bin" || k == "example"),
            // An example or bench built with `test = true` has no flag here to pick it.
            Self::Test(_) => executable.test && !executable.kind.iter().any(|k| k == "example" || k == "bench"),
        }
    }
}

/// Build `build` with Cargo (`CARGO` when set, as under `cargo`, otherwise `cargo` on
/// `PATH`) and return the one executable to launch.
pub fn build(build: &Build) -> Result<PathBuf, CargoError>
{
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(&cargo)
        .args(build.cargo_args())
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| CargoError::Spawn(format!("cannot run {}: {error}", PathBuf::from(&cargo).display())))?;
    if !output.status.success() {
        return Err(CargoError::Failed(format!(
            "{}: cargo {} failed ({})",
            build.command_name(),
            match build {
                Build::Run(_) => "build",
                Build::Test(_) => "test --no-run",
            },
            output.status
        )));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    pick(build, executables(&stdout), |package| default_run(&cargo, build, package)).map(|executable| executable.path)
}

/// The `default-run` binary `package` names in its manifest, from
/// `cargo metadata --no-deps` run with `build`'s `--manifest-path`; `None` when it sets
/// none or the metadata cannot be read.
fn default_run(cargo: &OsString, build: &Build, package: &str) -> Option<String>
{
    let mut command = Command::new(cargo);
    command.arg("metadata").arg("--no-deps").arg("--format-version=1");
    if let Some(path) = &build.package().manifest_path {
        command.arg("--manifest-path").arg(path);
    }
    let output = command.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !output.status.success() {
        return None;
    }
    let metadata: Value = serde_json::from_slice(&output.stdout).ok()?;
    default_run_in(&metadata, package)
}

/// The `default_run` of the package named `package` in `cargo metadata` output.
fn default_run_in(metadata: &Value, package: &str) -> Option<String>
{
    metadata["packages"].as_array()?.iter().find(|p| p["name"] == package)?["default_run"]
        .as_str()
        .map(str::to_owned)
}

/// The executables in Cargo's JSON message stream `stdout`, one per
/// `compiler-artifact` message with a non-null `executable`, in build order.
pub fn executables(stdout: &str) -> Vec<Executable>
{
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| message["reason"] == "compiler-artifact")
        .filter_map(|message| {
            let path = message["executable"].as_str()?;
            let target = &message["target"];
            Some(Executable {
                package: package_name(message["package_id"].as_str().unwrap_or_default()),
                name: target["name"].as_str().unwrap_or_default().to_owned(),
                kind: target["kind"].as_array().map_or_else(Vec::new, |kinds| {
                    kinds.iter().filter_map(Value::as_str).map(str::to_owned).collect()
                }),
                test: message["profile"]["test"].as_bool().unwrap_or(false),
                path: PathBuf::from(path),
            })
        })
        .collect()
}

/// The package name in a Cargo package ID: `path+file:///p/foo#bar@0.1.0` (`bar`),
/// `path+file:///p/foo#0.1.0` (`foo`), or the older `foo 0.1.0 (path+file:///p/foo)`.
fn package_name(id: &str) -> String
{
    if let Some((url, fragment)) = id.rsplit_once('#') {
        return match fragment.split_once('@') {
            Some((name, _)) => name.to_owned(),
            None => url.trim_end_matches('/').rsplit('/').next().unwrap_or(url).to_owned(),
        };
    }
    id.split_whitespace().next().unwrap_or(id).to_owned()
}

/// The one executable `build` launches out of `executables`, or an error naming the
/// candidates and the flag that picks each.
///
/// When a `ferros run` with no `--bin` or `--example` finds several binaries, all from
/// one package, `default_run` is asked for that package's `default-run` binary; a
/// candidate of that name is launched, as `cargo run` would.
pub fn pick(
    build: &Build,
    executables: Vec<Executable>,
    default_run: impl FnOnce(&str) -> Option<String>,
) -> Result<Executable, CargoError>
{
    let mut candidates: Vec<Executable> = executables.into_iter().filter(|e| build.wants(e)).collect();
    // A fresh build and a cached one can both report the same file.
    candidates.dedup_by(|a, b| a.path == b.path);
    if let Build::Run(RunTarget {
        bin: None,
        example: None,
        ..
    }) = build
        && candidates.len() > 1
        && candidates.iter().all(|c| c.package == candidates[0].package)
        && let Some(name) = default_run(&candidates[0].package)
        && let Some(index) = candidates
            .iter()
            .position(|c| c.name == name && c.kind.iter().any(|k| k == "bin"))
    {
        return Ok(candidates.swap_remove(index));
    }
    match candidates.len() {
        1 => Ok(candidates.remove(0)),
        0 => Err(CargoError::NoExecutable(match build {
            Build::Run(_) => "ferros run: the build produced no binary to launch (is this a library-only package? pick one \
                              with --bin or --example)"
                .to_owned(),
            Build::Test(_) => "ferros test: the build produced no test binary to launch".to_owned(),
        })),
        _ => {
            let several_packages = candidates.iter().any(|c| c.package != candidates[0].package);
            let mut text = format!(
                "{}: the build produced {} {}; pick one:",
                build.command_name(),
                candidates.len(),
                match build {
                    Build::Run(_) => "binaries",
                    Build::Test(_) => "test binaries",
                }
            );
            for candidate in &candidates {
                let package = if several_packages {
                    format!(" -p {}", candidate.package)
                } else {
                    String::new()
                };
                let _ = write!(text, "\n  {}{package} {}", build.command_name(), candidate.flag(build));
            }
            Err(CargoError::Ambiguous(text))
        }
    }
}

/// The program arguments `ferros test` passes to the test binary: the filter, then
/// `--nocapture` so the test's output shows while it is debugged, then `args`.
pub fn test_args(filter: Option<String>, args: Vec<String>) -> Vec<String>
{
    filter.into_iter().chain(["--nocapture".to_owned()]).chain(args).collect()
}

#[cfg(test)]
#[allow(clippy::large_stack_arrays, reason = "small test inputs: a few lines of Cargo JSON")]
mod tests
{
    use super::*;

    /// One `compiler-artifact` line as Cargo prints it.
    fn artifact(package_id: &str, name: &str, kind: &str, test: bool, executable: Option<&str>) -> String
    {
        serde_json::json!({
            "reason": "compiler-artifact",
            "package_id": package_id,
            "target": {"name": name, "kind": [kind], "crate_types": [kind]},
            "profile": {"test": test},
            "executable": executable,
            "fresh": false,
        })
        .to_string()
    }

    fn run() -> Build
    {
        Build::Run(RunTarget::default())
    }

    fn test() -> Build
    {
        Build::Test(TestTarget::default())
    }

    const ID: &str = "path+file:///p/app#0.1.0";

    /// A package with no `default-run`.
    fn no_default(_package: &str) -> Option<String>
    {
        None
    }

    #[test]
    fn run_launches_the_default_run_binary_of_the_one_package()
    {
        let stdout = [
            artifact(ID, "one", "bin", false, Some("/t/one")),
            artifact(ID, "two", "bin", false, Some("/t/two")),
        ]
        .join("\n");
        let picked = pick(&run(), executables(&stdout), |package| {
            assert_eq!(package, "app");
            Some("two".to_owned())
        })
        .expect("default-run picks one");
        assert_eq!(picked.path, PathBuf::from("/t/two"));
    }

    #[test]
    fn default_run_is_ignored_when_a_flag_picks_or_packages_differ()
    {
        let stdout = [
            artifact(ID, "one", "bin", false, Some("/t/one")),
            artifact(ID, "two", "bin", false, Some("/t/two")),
        ]
        .join("\n");
        let named = Build::Run(RunTarget {
            bin: Some("one".to_owned()),
            ..RunTarget::default()
        });
        assert!(matches!(
            pick(&named, executables(&stdout), |_| panic!("not asked")),
            Err(CargoError::Ambiguous(_))
        ));
        assert!(matches!(
            pick(&run(), executables(&stdout), |_| Some("missing".to_owned())),
            Err(CargoError::Ambiguous(_))
        ));
        let workspace = [
            artifact("path+file:///w/a#0.1.0", "a", "bin", false, Some("/t/a")),
            artifact("path+file:///w/b#0.1.0", "b", "bin", false, Some("/t/b")),
        ]
        .join("\n");
        assert!(matches!(
            pick(&run(), executables(&workspace), |_| panic!("not asked")),
            Err(CargoError::Ambiguous(_))
        ));
    }

    #[test]
    fn default_run_comes_from_the_named_package_in_metadata()
    {
        let metadata = serde_json::json!({"packages": [
            {"name": "lib", "default_run": null},
            {"name": "app", "default_run": "two"},
        ]});
        assert_eq!(default_run_in(&metadata, "app").as_deref(), Some("two"));
        assert_eq!(default_run_in(&metadata, "lib"), None);
        assert_eq!(default_run_in(&metadata, "absent"), None);
    }

    #[test]
    fn executables_come_from_compiler_artifacts_with_an_executable()
    {
        let stdout = [
            r#"{"reason":"compiler-message","message":{}}"#.to_owned(),
            artifact(ID, "app", "lib", false, None),
            artifact(ID, "app", "bin", false, Some("/p/target/debug/app")),
            "not json".to_owned(),
            r#"{"reason":"build-finished","success":true}"#.to_owned(),
        ]
        .join("\n");
        let found = executables(&stdout);
        assert_eq!(
            found,
            vec![Executable {
                package: "app".to_owned(),
                name: "app".to_owned(),
                kind: vec!["bin".to_owned()],
                test: false,
                path: PathBuf::from("/p/target/debug/app"),
            }]
        );
    }

    #[test]
    fn package_names_come_from_every_package_id_form()
    {
        assert_eq!(package_name("path+file:///p/foo#bar@0.1.0"), "bar");
        assert_eq!(package_name("path+file:///p/foo#0.1.0"), "foo");
        assert_eq!(
            package_name("registry+https://github.com/rust-lang/crates.io-index#serde@1.0.0"),
            "serde"
        );
        assert_eq!(package_name("foo 0.1.0 (path+file:///p/foo)"), "foo");
    }

    #[test]
    fn run_picks_the_one_binary_and_ignores_test_binaries()
    {
        let stdout = [
            artifact(ID, "app", "bin", false, Some("/t/app")),
            artifact(ID, "app", "bin", true, Some("/t/deps/app-1234")),
        ]
        .join("\n");
        let picked = pick(&run(), executables(&stdout), no_default).expect("one binary");
        assert_eq!(picked.path, PathBuf::from("/t/app"));
    }

    #[test]
    fn test_picks_the_one_test_binary()
    {
        let stdout = [
            artifact(ID, "app", "bin", false, Some("/t/app")),
            artifact(ID, "app", "lib", true, Some("/t/deps/app-1234")),
            artifact(ID, "demo", "example", true, Some("/t/examples/demo-5678")),
        ]
        .join("\n");
        let picked = pick(&test(), executables(&stdout), no_default).expect("one test binary");
        assert_eq!(picked.path, PathBuf::from("/t/deps/app-1234"));
    }

    #[test]
    fn several_binaries_list_the_bin_and_example_flags()
    {
        let stdout = [
            artifact(ID, "one", "bin", false, Some("/t/one")),
            artifact(ID, "two", "bin", false, Some("/t/two")),
            artifact(ID, "demo", "example", false, Some("/t/examples/demo")),
        ]
        .join("\n");
        let error = pick(&run(), executables(&stdout), no_default).unwrap_err();
        assert_eq!(
            error,
            CargoError::Ambiguous(
                "ferros run: the build produced 3 binaries; pick one:\n  ferros run --bin one\n  ferros run --bin two\n  \
                 ferros run --example demo"
                    .to_owned()
            )
        );
    }

    #[test]
    fn several_test_binaries_list_lib_bin_and_test_flags()
    {
        let stdout = [
            artifact(ID, "app", "lib", true, Some("/t/deps/app-1")),
            artifact(ID, "app", "bin", true, Some("/t/deps/app-2")),
            artifact(ID, "it", "test", true, Some("/t/deps/it-3")),
        ]
        .join("\n");
        let error = pick(&test(), executables(&stdout), no_default).unwrap_err().to_string();
        assert_eq!(
            error,
            "ferros test: the build produced 3 test binaries; pick one:\n  ferros test --lib\n  ferros test --bin app\n  \
             ferros test --test it"
        );
    }

    #[test]
    fn a_workspace_names_the_package_of_each_candidate()
    {
        let stdout = [
            artifact("path+file:///w/a#0.1.0", "a", "bin", false, Some("/t/a")),
            artifact("path+file:///w/b#0.1.0", "b", "bin", false, Some("/t/b")),
        ]
        .join("\n");
        let error = pick(&run(), executables(&stdout), no_default).unwrap_err().to_string();
        assert!(
            error.contains("\n  ferros run -p a --bin a\n  ferros run -p b --bin b"),
            "{error}"
        );
    }

    #[test]
    fn no_binary_is_an_error()
    {
        let stdout = artifact(ID, "app", "lib", false, None);
        assert!(matches!(
            pick(&run(), executables(&stdout), no_default),
            Err(CargoError::NoExecutable(_))
        ));
        assert!(matches!(
            pick(&test(), Vec::new(), no_default),
            Err(CargoError::NoExecutable(_))
        ));
    }

    #[test]
    fn the_same_file_reported_twice_is_one_candidate()
    {
        let line = artifact(ID, "app", "bin", false, Some("/t/app"));
        let stdout = [line.clone(), line].join("\n");
        assert!(pick(&run(), executables(&stdout), no_default).is_ok());
    }

    #[test]
    fn cargo_args_forward_every_selection_flag()
    {
        let package = CargoPackage {
            package: Some("app".to_owned()),
            release: true,
            manifest_path: Some(PathBuf::from("w/Cargo.toml")),
        };
        let build = Build::Run(RunTarget {
            bin: Some("one".to_owned()),
            example: None,
            package,
        });
        assert_eq!(
            build.cargo_args(),
            vec![
                "build",
                "--bin",
                "one",
                "--package",
                "app",
                "--release",
                "--manifest-path",
                "w/Cargo.toml",
                "--message-format=json-render-diagnostics"
            ]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>()
        );
        let build = Build::Test(TestTarget {
            test: Some("it".to_owned()),
            lib: false,
            bin: None,
            package: CargoPackage::default(),
        });
        assert_eq!(
            build.cargo_args(),
            vec!["test", "--no-run", "--test", "it", "--message-format=json-render-diagnostics"]
                .into_iter()
                .map(OsString::from)
                .collect::<Vec<_>>()
        );
        let build = Build::Test(TestTarget {
            lib: true,
            ..TestTarget::default()
        });
        assert!(build.cargo_args().contains(&OsString::from("--lib")));
    }

    #[test]
    fn test_args_put_the_filter_and_nocapture_first()
    {
        assert_eq!(
            test_args(Some("my_test".to_owned()), vec!["--exact".to_owned()]),
            ["my_test", "--nocapture", "--exact"]
        );
        assert_eq!(test_args(None, Vec::new()), ["--nocapture"]);
    }
}
