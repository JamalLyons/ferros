//! `ferros run` and `ferros test`: build a Cargo target, pick the executable, and let Cargo
//! say how it runs.
//!
//! Three steps ([`start`]):
//!
//! 1. Build: `cargo build` or `cargo test --no-run` with
//!    `--message-format=json-render-diagnostics`. Cargo's progress and compiler diagnostics
//!    stay on stderr as text, and each `compiler-artifact` message on stdout names the
//!    executables it produced ([`executables`]).
//! 2. Pick: exactly one must match ([`pick`]); otherwise the error lists the candidates with
//!    the flag that selects each. For `ferros run` with no `--bin` or `--example`, several
//!    binaries of one package that sets Cargo's `default-run` launch that binary, as
//!    `cargo run` does ([`default_run_in`] reads it from `cargo metadata`). For `ferros test`
//!    with a filter and no named target, the test binaries are asked which of them has a test
//!    for it ([`choose`]).
//! 3. Run: `cargo run` or `cargo test` for that one target, with Ferros as Cargo's `runner`.
//!    Cargo then calls Ferros with the program, its arguments, its working directory and its
//!    environment ([`runner`]), and the session launches exactly that.
//!
//! So Ferros computes nothing Cargo sets up for a program (`CARGO_MANIFEST_DIR`, the library
//! path, a test's package directory), and Cargo parses its own flags.

mod ask;
mod choose;
mod runner;

use std::ffi::OsString;
use std::fmt::{self, Write as _};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use clap::Args;
use serde_json::Value;

pub use self::runner::{Start, report_to_ferros};
use crate::launch_options::LaunchOptions;

/// Which Cargo package to build and how, shared by `ferros run` and `ferros test`. Every
/// flag is passed to Cargo unchecked: Cargo decides what it means and whether it is valid.
#[allow(
    clippy::large_stack_arrays,
    reason = "the derived `Args` code builds arrays of `&str` (a known false positive)"
)]
#[expect(clippy::struct_excessive_bools, reason = "independent command-line flags, one field each")]
#[derive(Args, Debug, Clone, Default)]
pub struct CargoPackage
{
    /// Build the target in this workspace package (Cargo's `--package`)
    #[arg(long, short = 'p', value_name = "SPEC", help_heading = CARGO_OPTIONS)]
    pub package: Option<String>,
    /// Build with the release profile (Cargo's `--release`)
    #[arg(long, short = 'r', help_heading = CARGO_OPTIONS)]
    pub release: bool,
    /// Build with the profile NAME (Cargo's `--profile`)
    #[arg(long, value_name = "NAME", help_heading = CARGO_OPTIONS)]
    pub profile: Option<String>,
    /// Activate these features, separated by spaces or commas (Cargo's `--features`, repeatable)
    #[arg(long, short = 'F', value_name = "FEATURES", help_heading = CARGO_OPTIONS)]
    pub features: Vec<String>,
    /// Activate all features (Cargo's `--all-features`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub all_features: bool,
    /// Do not activate the `default` feature (Cargo's `--no-default-features`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub no_default_features: bool,
    /// Build for the target TRIPLE (Cargo's `--target`)
    #[arg(long, value_name = "TRIPLE", help_heading = CARGO_OPTIONS)]
    pub target: Option<String>,
    /// Directory for everything Cargo builds (Cargo's `--target-dir`)
    #[arg(long, value_name = "DIR", help_heading = CARGO_OPTIONS)]
    pub target_dir: Option<PathBuf>,
    /// Path to the Cargo.toml of the project to build (Cargo's `--manifest-path`)
    #[arg(long, value_name = "PATH", help_heading = CARGO_OPTIONS)]
    pub manifest_path: Option<PathBuf>,
    /// Override a Cargo configuration value, or read the configuration file at this path
    /// (Cargo's `--config`, repeatable)
    #[arg(long, value_name = "KEY=VALUE", help_heading = CARGO_OPTIONS)]
    pub config: Vec<String>,
    /// Number of parallel build jobs (Cargo's `--jobs`)
    #[arg(long, short = 'j', value_name = "N", allow_hyphen_values = true, help_heading = CARGO_OPTIONS)]
    pub jobs: Option<String>,
    /// Require `Cargo.lock` to stay unchanged (Cargo's `--locked`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub locked: bool,
    /// Build without the network (Cargo's `--offline`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub offline: bool,
    /// `--locked` and `--offline` together (Cargo's `--frozen`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub frozen: bool,
    /// Use an unstable Cargo feature (Cargo's `-Z`, nightly only, repeatable)
    #[arg(short = 'Z', value_name = "FLAG", help_heading = CARGO_OPTIONS)]
    pub unstable: Vec<String>,
    /// Pass ARG to Cargo as it is, for a Cargo flag Ferros does not list (repeatable; write
    /// `--cargo-arg=--ignore-rust-version`)
    #[arg(long, value_name = "ARG", allow_hyphen_values = true, help_heading = CARGO_OPTIONS)]
    pub cargo_arg: Vec<String>,
}

/// The `--help` section of the flags that go to Cargo.
const CARGO_OPTIONS: &str = "Cargo options";

/// Which binary `ferros run` builds and launches.
#[derive(Args, Debug, Clone, Default)]
pub struct RunTarget
{
    /// Build and launch the binary target NAME (Cargo's `--bin`)
    #[arg(long, value_name = "NAME", conflicts_with = "example", help_heading = CARGO_OPTIONS)]
    pub bin: Option<String>,
    /// Build and launch the example NAME (Cargo's `--example`)
    #[arg(long, value_name = "NAME", help_heading = CARGO_OPTIONS)]
    pub example: Option<String>,
    #[command(flatten)]
    pub package: CargoPackage,
}

/// Which test binary `ferros test` builds and launches.
#[allow(
    clippy::large_stack_arrays,
    reason = "the derived `Args` code builds arrays of `&str` (a known false positive)"
)]
#[expect(clippy::struct_excessive_bools, reason = "independent command-line flags, one field each")]
#[derive(Args, Debug, Clone, Default)]
pub struct TestTarget
{
    /// Build and launch the integration test target NAME (Cargo's `--test`)
    #[arg(long = "test", value_name = "NAME", conflicts_with_all = ["lib", "bin"], help_heading = CARGO_OPTIONS)]
    pub test: Option<String>,
    /// Build and launch the library's unit-test binary (Cargo's `--lib`)
    #[arg(long, conflicts_with = "bin", help_heading = CARGO_OPTIONS)]
    pub lib: bool,
    /// Build and launch the unit-test binary of the binary target NAME (Cargo's `--bin`)
    #[arg(long, value_name = "NAME", help_heading = CARGO_OPTIONS)]
    pub bin: Option<String>,
    /// Build and launch the benchmark target NAME (Cargo's `--bench`)
    #[arg(long, value_name = "NAME", help_heading = CARGO_OPTIONS)]
    pub bench: Option<String>,
    /// Build and launch the tests of the example NAME (Cargo's `--example`)
    #[arg(long, value_name = "NAME", help_heading = CARGO_OPTIONS)]
    pub example: Option<String>,
    /// Look for the test binary among all binaries (Cargo's `--bins`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub bins: bool,
    /// Look for the test binary among all examples (Cargo's `--examples`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub examples: bool,
    /// Look for the test binary among all targets with `test = true` (Cargo's `--tests`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub tests: bool,
    /// Look for the test binary among all targets with `bench = true` (Cargo's `--benches`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub benches: bool,
    /// Look for the test binary among all targets (Cargo's `--all-targets`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub all_targets: bool,
    /// Look for the test binary in every workspace package (Cargo's `--workspace`)
    #[arg(long, help_heading = CARGO_OPTIONS)]
    pub workspace: bool,
    /// Leave out this package, with `--workspace` (Cargo's `--exclude`, repeatable)
    #[arg(long, value_name = "SPEC", help_heading = CARGO_OPTIONS)]
    pub exclude: Vec<String>,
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

/// Append `name` when `on`.
fn flag(args: &mut Vec<OsString>, name: &str, on: bool)
{
    if on {
        args.push(name.into());
    }
}

/// Append `name VALUE` for each of `values`.
fn values<V: Into<OsString>>(args: &mut Vec<OsString>, name: &str, values: impl IntoIterator<Item = V>)
{
    for value in values {
        args.extend([name.into(), value.into()]);
    }
}

impl TestTarget
{
    /// Whether the command line names a target. Cargo then builds only that one (or one of
    /// that name per package), and no test binary is asked for its tests.
    const fn names_one(&self) -> bool
    {
        self.test.is_some() || self.lib || self.bin.is_some() || self.bench.is_some() || self.example.is_some()
    }

    /// The flags for whole groups of targets.
    fn group_args(&self) -> Vec<OsString>
    {
        let mut args = Vec::new();
        flag(&mut args, "--bins", self.bins);
        flag(&mut args, "--examples", self.examples);
        flag(&mut args, "--tests", self.tests);
        flag(&mut args, "--benches", self.benches);
        flag(&mut args, "--all-targets", self.all_targets);
        args
    }
}

impl CargoPackage
{
    /// The flags every Cargo command here takes: which project and which configuration.
    fn project_args(&self) -> Vec<OsString>
    {
        let mut args = Vec::new();
        values(&mut args, "--manifest-path", self.manifest_path.as_ref());
        values(&mut args, "--config", &self.config);
        flag(&mut args, "--locked", self.locked);
        flag(&mut args, "--offline", self.offline);
        flag(&mut args, "--frozen", self.frozen);
        values(&mut args, "-Z", &self.unstable);
        args
    }

    /// The flags of a build: [`project_args`](Self::project_args), the package, profile,
    /// features and target.
    fn build_args(&self) -> Vec<OsString>
    {
        let mut args = self.project_args();
        values(&mut args, "--package", self.package.as_ref());
        flag(&mut args, "--release", self.release);
        values(&mut args, "--profile", self.profile.as_ref());
        values(&mut args, "--features", &self.features);
        flag(&mut args, "--all-features", self.all_features);
        flag(&mut args, "--no-default-features", self.no_default_features);
        values(&mut args, "--target", self.target.as_ref());
        values(&mut args, "--target-dir", self.target_dir.as_ref());
        values(&mut args, "--jobs", self.jobs.as_ref());
        args.extend(self.cargo_arg.iter().map(OsString::from));
        args
    }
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
    /// Every test binary with the libtest harness was asked, and none has a test for the
    /// filter.
    NoTestMatched(String),
    /// The project already has its own Cargo runner, which Ferros does not replace.
    OwnRunner(String),
}

impl fmt::Display for CargoError
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        match self {
            Self::Spawn(text)
            | Self::Failed(text)
            | Self::NoExecutable(text)
            | Self::Ambiguous(text)
            | Self::NoTestMatched(text)
            | Self::OwnRunner(text) => f.write_str(text),
        }
    }
}

/// One executable a build produced.
#[allow(clippy::large_stack_arrays, reason = "the derived `Debug` lists the fields")]
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Executable
{
    /// The package's name.
    pub package: String,
    /// The package's `Cargo.toml`.
    pub manifest: PathBuf,
    /// The target's crate root, a source file.
    pub source: PathBuf,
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
    /// The Cargo flag and name that select this executable under `build`: `--bin NAME`,
    /// `--example NAME`, `--test NAME`, `--bench NAME` or `--lib`.
    fn selector(&self, build: &Build) -> (&'static str, Option<&str>)
    {
        let has = |kind: &str| self.kind.iter().any(|k| k == kind);
        let flag = match build {
            _ if has("example") => "--example",
            Build::Run(_) => "--bin",
            Build::Test(_) if has("test") => "--test",
            Build::Test(_) if has("bench") => "--bench",
            Build::Test(_) if has("bin") => "--bin",
            Build::Test(_) => return ("--lib", None),
        };
        (flag, Some(&self.name))
    }
}

impl Build
{
    /// The `ferros` command this build is for.
    pub const fn command_name(&self) -> &'static str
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

    /// The arguments after `cargo` that build without running anything.
    fn build_args(&self) -> Vec<OsString>
    {
        let mut args: Vec<OsString> = Vec::new();
        match self {
            Self::Run(target) => {
                args.push("build".into());
                values(&mut args, "--bin", target.bin.as_ref());
                values(&mut args, "--example", target.example.as_ref());
            }
            Self::Test(target) => {
                args.extend(["test".into(), "--no-run".into()]);
                values(&mut args, "--test", target.test.as_ref());
                flag(&mut args, "--lib", target.lib);
                values(&mut args, "--bin", target.bin.as_ref());
                values(&mut args, "--bench", target.bench.as_ref());
                values(&mut args, "--example", target.example.as_ref());
                args.extend(target.group_args());
            }
        }
        args.extend(self.workspace_args());
        args.extend(self.package().build_args());
        args.push("--message-format=json-render-diagnostics".into());
        args
    }

    /// The arguments after `cargo` that run only `chosen`, up to the program's own: the same
    /// packages, features and profile as the build, so Cargo has nothing left to compile.
    fn run_args(&self, chosen: &Executable) -> Vec<OsString>
    {
        let (selector, name) = chosen.selector(self);
        let mut target: Vec<OsString> = vec![selector.into()];
        target.extend(name.map(OsString::from));
        self.command_args(target)
    }

    /// The arguments after `cargo` that run what the flags `targets` select.
    fn command_args(&self, targets: Vec<OsString>) -> Vec<OsString>
    {
        let mut args: Vec<OsString> = vec![self.subcommand().into()];
        args.extend(targets);
        args.extend(self.workspace_args());
        args.extend(self.package().build_args());
        args
    }

    /// The arguments after `cargo` that run every executable the build made, up to the
    /// programs' own. Doctests, which Cargo runs as well when no target is selected, are left
    /// out: `--tests` selects the same test binaries.
    fn run_all_args(&self) -> Vec<OsString>
    {
        let mut groups = Vec::new();
        if let Self::Test(target) = self {
            groups = target.group_args();
            let none = groups.is_empty();
            flag(&mut groups, "--tests", none);
        }
        self.command_args(groups)
    }

    /// The Cargo subcommand that runs the target.
    const fn subcommand(&self) -> &'static str
    {
        match self {
            Self::Run(_) => "run",
            Self::Test(_) => "test",
        }
    }

    /// `--workspace` and `--exclude`, which only `cargo test` has.
    fn workspace_args(&self) -> Vec<OsString>
    {
        let mut args = Vec::new();
        if let Self::Test(target) = self {
            flag(&mut args, "--workspace", target.workspace);
            values(&mut args, "--exclude", &target.exclude);
        }
        args
    }

    /// Whether `executable` is one this build launches: a non-test `bin` or `example` for
    /// `run`, any test-harness executable for `test` (those are the ones `cargo test` runs).
    fn wants(&self, executable: &Executable) -> bool
    {
        match self {
            Self::Run(_) => !executable.test && executable.kind.iter().any(|k| k == "bin" || k == "example"),
            Self::Test(_) => executable.test,
        }
    }
}

/// What the command line gives the program: `ferros test [FILTER] -- ARGS`, `ferros run -- ARGS`.
#[derive(Debug, Clone, Default)]
pub struct Words
{
    /// FILTER of `ferros test`.
    pub filter: Option<String>,
    pub args: Vec<String>,
}

impl Words
{
    /// The arguments the program gets. A test binary gets the filter, then `--nocapture` so
    /// the test's output shows while it is debugged, then ARGS.
    fn program_args(&self, build: &Build) -> Vec<String>
    {
        let nocapture = matches!(build, Build::Test(_)).then(|| "--nocapture".to_owned());
        self.filter
            .iter()
            .cloned()
            .chain(nocapture)
            .chain(self.args.iter().cloned())
            .collect()
    }
}

/// Build `build` with Cargo (`CARGO` when set, as under `cargo`, otherwise `cargo` on
/// `PATH`), pick the one executable to launch, and return what Cargo starts for it:
/// `cargo run` or `cargo test` with the program arguments `words`. `options` is how the
/// command line wants the program started.
pub fn start(build: &Build, words: &Words, options: &LaunchOptions) -> Result<Start, CargoError>
{
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let output = Command::new(&cargo)
        .args(build.build_args())
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| spawn_error(&cargo, &error))?;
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
    let metadata = metadata(&cargo, build.package());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let candidates = candidates(build, executables(&stdout));
    if let Build::Test(target) = build
        && !target.names_one()
        && words.filter.is_some()
        && candidates.len() > 1
    {
        return choose::start(&cargo, target, &candidates, &metadata, words, options);
    }
    let chosen = pick(build, candidates, |package| default_run_in(&metadata, package))?;
    runner::start(&cargo, build, &chosen, &metadata, &words.program_args(build))
}

/// Cargo itself could not be started.
fn spawn_error(cargo: &OsString, error: &std::io::Error) -> CargoError
{
    CargoError::Spawn(format!("cannot run {}: {error}", cargo.display()))
}

/// `cargo metadata --no-deps` of the project; [`Value::Null`] when it cannot be read.
fn metadata(cargo: &OsString, package: &CargoPackage) -> Value
{
    let mut command = Command::new(cargo);
    command
        .args(["metadata", "--no-deps", "--format-version=1"])
        .args(package.project_args());
    // `cargo metadata` has no `--target-dir`; the variable means the same.
    if let Some(dir) = &package.target_dir {
        command.env("CARGO_TARGET_DIR", dir);
    }
    command
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| serde_json::from_slice(&output.stdout).ok())
        .unwrap_or_default()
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
                manifest: PathBuf::from(message["manifest_path"].as_str().unwrap_or_default()),
                source: PathBuf::from(target["src_path"].as_str().unwrap_or_default()),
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

/// The executables out of `executables` that `build` may launch, each file once.
fn candidates(build: &Build, executables: Vec<Executable>) -> Vec<Executable>
{
    let mut candidates: Vec<Executable> = executables.into_iter().filter(|e| build.wants(e)).collect();
    // A fresh build and a cached one can both report the same file.
    candidates.dedup_by(|a, b| a.path == b.path);
    candidates
}

/// The one executable `build` launches out of `candidates`, or an error naming the
/// candidates and the flag that picks each.
///
/// When a `ferros run` with no `--bin` or `--example` finds several binaries, all from
/// one package, `default_run` is asked for that package's `default-run` binary; a
/// candidate of that name is launched, as `cargo run` would.
fn pick(
    build: &Build,
    mut candidates: Vec<Executable>,
    default_run: impl FnOnce(&str) -> Option<String>,
) -> Result<Executable, CargoError>
{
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
                let (flag, name) = candidate.selector(build);
                let _ = write!(text, "\n  {}{package} {flag}", build.command_name());
                if let Some(name) = name {
                    let _ = write!(text, " {name}");
                }
            }
            Err(CargoError::Ambiguous(text))
        }
    }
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
            "manifest_path": "/p/Cargo.toml",
            "target": {"name": name, "kind": [kind], "crate_types": [kind], "src_path": format!("/p/src/{name}.rs")},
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

    /// What `build` picks from Cargo's messages `stdout`.
    fn pick_from(
        build: &Build,
        stdout: &str,
        default_run: impl FnOnce(&str) -> Option<String>,
    ) -> Result<Executable, CargoError>
    {
        pick(build, candidates(build, executables(stdout)), default_run)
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
        let picked = pick_from(&run(), &stdout, |package| {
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
            pick_from(&named, &stdout, |_| panic!("not asked")),
            Err(CargoError::Ambiguous(_))
        ));
        assert!(matches!(
            pick_from(&run(), &stdout, |_| Some("missing".to_owned())),
            Err(CargoError::Ambiguous(_))
        ));
        let workspace = [
            artifact("path+file:///w/a#0.1.0", "a", "bin", false, Some("/t/a")),
            artifact("path+file:///w/b#0.1.0", "b", "bin", false, Some("/t/b")),
        ]
        .join("\n");
        assert!(matches!(
            pick_from(&run(), &workspace, |_| panic!("not asked")),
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
                manifest: PathBuf::from("/p/Cargo.toml"),
                source: PathBuf::from("/p/src/app.rs"),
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
        let picked = pick_from(&run(), &stdout, no_default).expect("one binary");
        assert_eq!(picked.path, PathBuf::from("/t/app"));
    }

    #[test]
    fn test_picks_the_one_test_binary()
    {
        let stdout = [
            artifact(ID, "app", "bin", false, Some("/t/app")),
            artifact(ID, "app", "lib", true, Some("/t/deps/app-1234")),
            artifact(ID, "demo", "example", false, Some("/t/examples/demo")),
        ]
        .join("\n");
        let picked = pick_from(&test(), &stdout, no_default).expect("one test binary");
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
        let error = pick_from(&run(), &stdout, no_default).unwrap_err();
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
            artifact(ID, "speed", "bench", true, Some("/t/deps/speed-4")),
            artifact(ID, "demo", "example", true, Some("/t/deps/demo-5")),
        ]
        .join("\n");
        let error = pick_from(&test(), &stdout, no_default).unwrap_err().to_string();
        assert_eq!(
            error,
            "ferros test: the build produced 5 test binaries; pick one:\n  ferros test --lib\n  ferros test --bin app\n  \
             ferros test --test it\n  ferros test --bench speed\n  ferros test --example demo"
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
        let error = pick_from(&run(), &stdout, no_default).unwrap_err().to_string();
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
            pick_from(&run(), &stdout, no_default),
            Err(CargoError::NoExecutable(_))
        ));
        assert!(matches!(pick_from(&test(), "", no_default), Err(CargoError::NoExecutable(_))));
    }

    #[test]
    fn the_same_file_reported_twice_is_one_candidate()
    {
        let line = artifact(ID, "app", "bin", false, Some("/t/app"));
        let stdout = [line.clone(), line].join("\n");
        assert!(pick_from(&run(), &stdout, no_default).is_ok());
    }

    /// `args` joined with spaces.
    fn line(args: &[OsString]) -> String
    {
        args.iter()
            .map(|arg| arg.to_str().expect("UTF-8"))
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// Parse `words` as the flags of a `ferros run` or `ferros test` target.
    fn parse<T: Args>(words: &str) -> T
    {
        let command = T::augment_args(clap::Command::new("ferros").no_binary_name(true));
        T::from_arg_matches(&command.get_matches_from(words.split_whitespace())).expect("parse")
    }

    #[test]
    fn every_cargo_flag_reaches_the_build_and_the_run()
    {
        let shared = "--manifest-path w/Cargo.toml --config a=1 --config b=2 --locked --offline --frozen -Z x --package \
                      app --release --profile dist --features f,g --features h --all-features --no-default-features \
                      --target t --target-dir out --jobs -1 --keep-going";
        let words = shared.replace("--keep-going", "--cargo-arg=--keep-going");
        let chosen = |kind: &str| {
            let line = artifact(ID, "one", kind, false, Some("/t/one"));
            executables(&line).remove(0)
        };

        let build = Build::Run(parse(&format!("--bin one {words}")));
        assert_eq!(
            line(&build.build_args()),
            format!("build --bin one {shared} --message-format=json-render-diagnostics")
        );
        assert_eq!(line(&build.run_args(&chosen("bin"))), format!("run --bin one {shared}"));

        let select = "--bench b --example e --bins --examples --tests --benches --all-targets";
        let build = Build::Test(parse(&format!("{select} --workspace --exclude z {words}")));
        assert_eq!(
            line(&build.build_args()),
            format!("test --no-run {select} --workspace --exclude z {shared} --message-format=json-render-diagnostics")
        );
        assert_eq!(
            line(&build.run_args(&chosen("lib"))),
            format!("test --lib --workspace --exclude z {shared}"),
            "only the chosen target runs, from the same packages"
        );
    }

    #[test]
    fn a_named_test_target_reaches_the_build()
    {
        for select in ["--test it", "--lib", "--bin app"] {
            let build = Build::Test(parse(select));
            assert_eq!(
                line(&build.build_args()),
                format!("test --no-run {select} --message-format=json-render-diagnostics")
            );
        }
    }

    #[test]
    fn test_args_put_the_filter_and_nocapture_first()
    {
        let words = |filter: Option<&str>, args: &[&str]| Words {
            filter: filter.map(str::to_owned),
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        };
        assert_eq!(
            words(Some("my_test"), &["--exact"]).program_args(&test()),
            ["my_test", "--nocapture", "--exact"]
        );
        assert_eq!(words(None, &[]).program_args(&test()), ["--nocapture"]);
        assert_eq!(words(None, &["one"]).program_args(&run()), ["one"]);
    }
}
