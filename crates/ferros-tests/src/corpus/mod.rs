//! `just corpus`: build pinned open-source projects and debug each one with ferros.
//!
//! The projects are other people's code, and building them runs it. They get a directory of
//! their own (`Folders`), with its own Cargo home and home directory, and an environment
//! without this process's variables, so a build script finds no token there. That is no
//! sandbox. Every project is pinned to a commit and a lock file; after the first download
//! nothing is fetched again.
#![allow(
    clippy::large_stack_arrays,
    reason = "argument lists and messages of a few hundred bytes, in a test tool"
)]

mod drive;
mod projects;
#[cfg(test)]
mod tests;

use std::ffi::OsString;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant};
use std::{env, fs};

use serde_json::Value;

use self::drive::{FirstStop, Target};
use self::projects::{PROJECTS, Program, Project, Source};
use crate::generated::command::pinned_toolchain;
use crate::script::shorten;

/// Kept free on the disk beside what a project needs, in GB.
const RESERVE_GB: u64 = 10;

/// In the corpus directory, so that a mistyped `FERROS_CORPUS_DIR` cannot make this command
/// delete somebody's files: it deletes and replaces folders only below a directory with this file.
const MARKER: &str = "ferros-corpus.txt";

const MARKER_TEXT: &str = "just corpus in the ferros repository made this directory. It is a cache: delete it to get the \
                           space back.\nEverything in it may be deleted and replaced at any time.\n";

/// Goes before `/usr/bin/make` on the `PATH` of a build. That is GNU Make 3.81, which stops with
/// an error at the address of the compile permits (`--jobserver-fds=fifo:...`) that Cargo hands
/// to a build script and the script to `make`. Two jobs without a permit instead.
const MAKE: &str = "#!/bin/sh\nunset MAKEFLAGS MFLAGS\nexec /usr/bin/make \"$@\" -j2\n";

/// Variables a build or program gets from this process. `CARGO_MAKEFLAGS` holds the compile permits.
const INHERITED: &[&str] = &[
    "CARGO_MAKEFLAGS",
    "MAKEFLAGS",
    "TMPDIR",
    "USER",
    "LANG",
    "SDKROOT",
    "DEVELOPER_DIR",
];

const USAGE: &str = "usage: just corpus [--only NAME,...] [--offline] [--list]

Builds pinned open-source projects one at a time, debugs each with a release build of ferros,
and prints one row per project with the time to the first stop. Exits 1 when a row fails.

--only NAME,...  run these rows
--offline        download nothing; a row whose source or crates are missing says so
--list           print the rows and their commits

Sources, crates and builds stay in ~/Library/Caches/ferros-corpus (FERROS_CORPUS_DIR
overrides it), about 16 GB for all rows. Delete the directory to get the space back.";

struct Options
{
    projects: Vec<&'static Project>,
    offline: bool,
    list: bool,
}

impl Options
{
    fn parse(arguments: &[String]) -> Result<Self, String>
    {
        let mut options = Self {
            projects: PROJECTS.iter().collect(),
            offline: false,
            list: false,
        };
        let mut arguments = arguments.iter();
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--offline" => options.offline = true,
                "--list" => options.list = true,
                "--only" => {
                    let names = arguments.next().ok_or("--only needs a value")?;
                    options.projects = names
                        .split(',')
                        .map(|name| {
                            PROJECTS
                                .iter()
                                .find(|project| project.name == name)
                                .ok_or_else(|| format!("no project {name:?}; --list prints them"))
                        })
                        .collect::<Result<_, _>>()?;
                }
                _ => return Err(format!("unknown option {argument}")),
            }
        }
        Ok(options)
    }
}

/// Run the command with its arguments and the signed release `ferros`.
pub fn main(arguments: &[String], ferros: &Path) -> ExitCode
{
    if arguments.iter().any(|argument| argument == "--help" || argument == "-h") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let options = match Options::parse(arguments) {
        Ok(options) => options,
        Err(message) => {
            eprintln!("corpus: {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    if options.list {
        for project in options.projects {
            let source = match project.source {
                Source::Git { repository, commit, .. } => format!("https://github.com/{repository} {commit}"),
                Source::ProcMacroDemo => "crates/ferros-tests/corpus/proc_macro_demo".to_owned(),
            };
            println!("{:<16} {source}", project.name);
        }
        return ExitCode::SUCCESS;
    }
    match run(&options, ferros) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(message) => {
            eprintln!("corpus: {message}");
            ExitCode::from(2)
        }
    }
}

/// How one project went.
enum Outcome
{
    Passed(FirstStop),
    Failed(String),
    /// Something the project needs is not on this machine.
    NotRun(String),
}

/// Why a project was not driven.
enum Obstacle
{
    /// [`Outcome::NotRun`].
    Missing(String),
    /// [`Outcome::Failed`].
    Broken(String),
}

fn run(options: &Options, ferros: &Path) -> Result<bool, String>
{
    let folders = Folders::create()?;
    let pinned = pinned_toolchain()?;
    println!("{}", machine());
    println!("{}", first_line(Command::new(ferros).arg("--version")));
    println!("projects in {}", folders.root.display());
    println!();
    println!(
        "{:<16} {:<9} {:>7} {:>7} {:>7} {:>7}  notes",
        "project", "result", "binary", "build", "cold", "warm"
    );
    let mut passed = 0;
    let mut not_run = 0;
    for project in &options.projects {
        let started = Instant::now();
        let built = folders.build(project, &pinned, options.offline);
        let build_time = started.elapsed();
        let (size, outcome) = match built {
            Ok(target) => {
                let size = fs::metadata(&target.program).map_or(0, |file| file.len());
                let outcome = drive::drive(ferros, &target, &project.expect);
                (size, outcome.map_or_else(Outcome::Failed, Outcome::Passed))
            }
            Err(Obstacle::Missing(message)) => (0, Outcome::NotRun(message)),
            Err(Obstacle::Broken(message)) => (0, Outcome::Failed(message)),
        };
        match &outcome {
            Outcome::Passed(_) => passed += 1,
            Outcome::NotRun(_) => not_run += 1,
            Outcome::Failed(_) => {}
        }
        println!("{}", row(project.name, size, build_time, &outcome));
    }
    let total = options.projects.len();
    println!();
    println!("{passed} passed, {} failed, {not_run} not run", total - passed - not_run);
    println!(
        "cold: time from starting ferros to the first stop, with ferros's debug-info cache empty, as after a build.\nwarm: \
         the same again. No limit is applied here. The v0.1 goal (C8 in #1388) is 15 s cold and 5 s\nwarm for a dev build \
         of about 200 MB on an M4 Mac: compare rust-analyzer's row, and only on an M4."
    );
    Ok(passed == total)
}

/// One line of the table.
fn row(name: &str, size: u64, build: Duration, outcome: &Outcome) -> String
{
    let seconds = |time: Duration| format!("{:.2}s", time.as_secs_f64());
    let (result, cold, warm, notes) = match outcome {
        Outcome::Passed(first) => ("ok", seconds(first.cold), seconds(first.warm), ""),
        Outcome::Failed(message) => ("FAILED", "-".to_owned(), "-".to_owned(), message.as_str()),
        Outcome::NotRun(message) => ("not run", "-".to_owned(), "-".to_owned(), message.as_str()),
    };
    let size = if size == 0 {
        "-".to_owned()
    } else {
        format!("{} MB", size.div_ceil(1_000_000))
    };
    let build = format!("{}s", build.as_secs());
    format!("{name:<16} {result:<9} {size:>7} {build:>7} {cold:>7} {warm:>7}  {notes}")
        .trim_end()
        .to_owned()
}

/// The first line a command prints, or nothing.
fn first_line(command: &mut Command) -> String
{
    let output = command.output().map_or_else(|_| Vec::new(), |output| output.stdout);
    String::from_utf8_lossy(&output).lines().next().unwrap_or_default().to_owned()
}

/// The machine the times belong to.
fn machine() -> String
{
    let sysctl = |name: &str| first_line(Command::new("/usr/sbin/sysctl").args(["-n", name]));
    let memory = sysctl("hw.memsize").parse::<u64>().unwrap_or_default() >> 30;
    format!(
        "{}, {} cores, {memory} GB, macOS {}, load {} (times are only meaningful on an idle machine)",
        sysctl("machdep.cpu.brand_string"),
        sysctl("hw.ncpu"),
        first_line(Command::new("/usr/bin/sw_vers").arg("-productVersion")),
        // `{ 1.20 1.10 1.00 }`: the last minute.
        sysctl("vm.loadavg").split_whitespace().nth(1).unwrap_or("unknown")
    )
}

/// The corpus directory: `src/<repository>`, `target/<row>`, `cache/<row>` (ferros's
/// debug-info cache), `work/<row>` (its input files), `cargo`, `home` and `bin` ([`MAKE`]).
struct Folders
{
    root: PathBuf,
}

impl Folders
{
    fn create() -> Result<Self, String>
    {
        let root = match env::var_os("FERROS_CORPUS_DIR") {
            Some(root) => env::current_dir().map_err(|err| err.to_string())?.join(root),
            None => PathBuf::from(env::var_os("HOME").ok_or("HOME is not set")?).join("Library/Caches/ferros-corpus"),
        };
        Self::at(root)
    }

    /// Use `root`: a directory this command made, or one that is empty or not there yet.
    fn at(root: PathBuf) -> Result<Self, String>
    {
        let marker = root.join(MARKER);
        if !marker.is_file() {
            let empty = match fs::read_dir(&root) {
                Ok(mut entries) => entries.next().is_none(),
                Err(err) if err.kind() == ErrorKind::NotFound => true,
                Err(err) => return Err(format!("cannot tell whether {} is empty: {err}", root.display())),
            };
            if !empty {
                return Err(format!(
                    "{} has files in it and was not made by this command (no {MARKER}); set FERROS_CORPUS_DIR to an empty \
                     directory",
                    root.display()
                ));
            }
            fs::create_dir_all(&root)
                .and_then(|()| fs::write(&marker, MARKER_TEXT))
                .map_err(|err| format!("write {}: {err}", marker.display()))?;
        }
        for name in ["src", "target", "cache", "cargo", "home", "work", "bin"] {
            let directory = root.join(name);
            fs::create_dir_all(&directory).map_err(|err| format!("create {}: {err}", directory.display()))?;
        }
        let folders = Self { root };
        let make = folders.root.join("bin/make");
        folders.check_not_linked(&make)?;
        fs::write(&make, MAKE)
            .and_then(|()| fs::set_permissions(&make, fs::Permissions::from_mode(0o755)))
            .map_err(|err| format!("write {}: {err}", make.display()))?;
        Ok(folders)
    }

    /// Fails unless `path` is below the corpus directory and neither it nor a folder between
    /// the two is a symbolic link, through which this command would write or delete elsewhere.
    fn check_not_linked(&self, path: &Path) -> Result<(), String>
    {
        let below = path
            .strip_prefix(&self.root)
            .ok()
            .filter(|below| below.components().next().is_some())
            .filter(|below| below.components().all(|part| matches!(part, Component::Normal(_))))
            .ok_or_else(|| format!("{} is not in {}", path.display(), self.root.display()))?;
        let mut current = self.root.clone();
        for part in below.components() {
            current.push(part);
            match fs::symlink_metadata(&current) {
                Ok(file) if file.is_symlink() => {
                    return Err(format!(
                        "{} is a symbolic link; just corpus deletes and replaces what is there, so remove the link",
                        current.display()
                    ));
                }
                Ok(_) => {}
                Err(err) if err.kind() == ErrorKind::NotFound => break,
                Err(err) => return Err(format!("look at {}: {err}", current.display())),
            }
        }
        Ok(())
    }

    /// Delete `folder` and everything in it, when it is there. The one place that deletes.
    fn delete(&self, folder: &Path) -> Result<(), String>
    {
        self.check_not_linked(folder)?;
        match fs::remove_dir_all(folder) {
            Err(err) if err.kind() != ErrorKind::NotFound => Err(format!("delete {}: {err}", folder.display())),
            _ => Ok(()),
        }
    }

    /// Replace `source` with a checkout of `commit`. What is there goes first: a run killed in
    /// the middle leaves half a checkout, or an `index.lock` that makes every later
    /// `git checkout` fail.
    fn fresh_checkout(&self, source: &Path, url: &str, commit: &str) -> Result<(), String>
    {
        self.delete(source)?;
        fs::create_dir_all(source).map_err(|err| format!("create {}: {err}", source.display()))?;
        git(source, &["init", "--quiet"])?;
        git(source, &["fetch", "--quiet", "--depth=1", url, commit])?;
        git(source, &["checkout", "--quiet", "--force", "FETCH_HEAD"])?;
        Ok(())
    }

    /// Get the source of `project`, build it, and prepare its program to run.
    fn build(&self, project: &Project, pinned: &str, offline: bool) -> Result<Target, Obstacle>
    {
        let request = match &project.request {
            Some(request) => Some((drive::port_of(request).map_err(Obstacle::Missing)?, request.bytes)),
            None => None,
        };
        let toolchain = Toolchain::find(project.toolchain.unwrap_or(pinned)).map_err(Obstacle::Missing)?;
        let python = matches!(project.program, Program::Python { .. })
            .then(find_python)
            .transpose()
            .map_err(Obstacle::Missing)?;
        let source = self.source(project, offline)?;
        let target = self.root.join("target").join(project.name);
        if !target.exists() {
            check_free_space(&self.root, project.disk_gb)?;
        }
        let manifest = source.join(project.manifest);
        let run = |arguments: &[&str]| {
            let mut command = Command::new(toolchain.bin.join("cargo"));
            command
                .env_clear()
                .envs(self.environment(&toolchain))
                .args(arguments)
                .arg("--manifest-path")
                .arg(&manifest)
                .current_dir(&source)
                .env("CARGO_TARGET_DIR", &target)
                .envs(project.environment.iter().copied());
            if let Some(python) = &python {
                command.env("PYO3_PYTHON", python);
            }
            output(&mut command)
        };
        if !offline {
            run(&["fetch", "--locked"]).map_err(Obstacle::Broken)?;
        }
        let mut arguments = project.cargo.to_vec();
        arguments.extend(["--locked", "--offline", "--message-format=json-render-diagnostics"]);
        if project.cargo.contains(&"test") {
            arguments.push("--no-run");
        }
        let messages = run(&arguments).map_err(|message| {
            if offline && message.contains("--offline") {
                Obstacle::Missing(format!("crates are missing; run it once without --offline: {message}"))
            } else {
                Obstacle::Broken(message)
            }
        })?;
        let artifacts = Artifacts::parse(&messages);

        let work = self.root.join("work").join(project.name);
        self.delete(&work).map_err(Obstacle::Broken)?;
        // The first run measures the first stop without it.
        let cache = self.root.join("cache").join(project.name);
        self.delete(&cache).map_err(Obstacle::Broken)?;
        fs::create_dir_all(&work).map_err(|err| Obstacle::Broken(format!("create {}: {err}", work.display())))?;
        let built =
            |found: Option<PathBuf>, what: &str| found.ok_or_else(|| Obstacle::Broken(format!("Cargo reported no {what}")));
        let mut macro_path = PathBuf::new();
        let program = match project.program {
            Program::Built(path) => target.join(path),
            Program::UnitTests => built(artifacts.unit_tests(), "test binary")?,
            Program::BuildScript(package) => built(artifacts.build_script(package), "build script")?,
            Program::Python { library, module } => {
                fs::copy(target.join(library), work.join(format!("{module}.so")))
                    .map_err(|err| Obstacle::Broken(format!("copy {library}: {err}")))?;
                python.expect("found above")
            }
            Program::Rustc { macro_library } => {
                macro_path = built(artifacts.library(macro_library), macro_library)?;
                toolchain.bin.join("rustc")
            }
        };
        let fill = |text: &str| {
            text.replace("{src}", &source.display().to_string())
                .replace("{target}", &target.display().to_string())
                .replace("{work}", &work.display().to_string())
                .replace("{macro}", &macro_path.display().to_string())
                .replace("{port}", &request.map_or(0, |(port, _)| port).to_string())
        };
        for (name, text) in project.files {
            fs::write(work.join(name), fill(text)).map_err(|err| Obstacle::Broken(format!("write {name}: {err}")))?;
        }
        let has_stdin = project.files.iter().any(|(name, _)| *name == "stdin");
        Ok(Target {
            program,
            arguments: project.arguments.iter().map(|argument| fill(argument).into()).collect(),
            environment: self.environment(&toolchain),
            stdin: has_stdin.then(|| work.join("stdin")),
            request,
            cache,
        })
    }

    /// The project's source at its pinned commit, fetched when it is not there yet.
    fn source(&self, project: &Project, offline: bool) -> Result<PathBuf, Obstacle>
    {
        let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus");
        let Source::Git {
            repository,
            commit,
            locked,
        } = project.source
        else {
            // Copied, so that Cargo writes nothing into this repository.
            let copy = self.root.join("src/proc_macro_demo");
            self.delete(&copy).map_err(Obstacle::Broken)?;
            output(Command::new("/bin/cp").arg("-R").arg(data.join("proc_macro_demo")).arg(&copy))
                .map_err(Obstacle::Broken)?;
            return Ok(copy);
        };
        let name = repository.rsplit('/').next().unwrap_or(repository);
        let source = self.root.join("src").join(name);
        self.check_not_linked(&source).map_err(Obstacle::Broken)?;
        if !is_checkout_of(&source, commit, locked) {
            if offline {
                return Err(Obstacle::Missing(format!(
                    "{name} at {commit} is not in {}; run it once without --offline",
                    source.display()
                )));
            }
            check_free_space(&self.root, project.disk_gb)?;
            self.fresh_checkout(&source, &format!("https://github.com/{repository}.git"), commit)
                .map_err(Obstacle::Broken)?;
        }
        if !locked {
            let manifest = source.join(project.manifest);
            let lock = data.join("locks").join(format!("{name}.lock"));
            fs::copy(&lock, manifest.with_file_name("Cargo.lock"))
                .map_err(|err| Obstacle::Broken(format!("copy {}: {err}", lock.display())))?;
        }
        Ok(source)
    }

    /// The environment of every build and program: the corpus's own homes, and none of this
    /// process's other variables. That includes `GIT_DIR` and the like ([`git`]): build scripts
    /// run `git` too.
    fn environment(&self, toolchain: &Toolchain) -> Vec<(OsString, OsString)>
    {
        let mut path = OsString::from(&toolchain.bin);
        path.push(":");
        path.push(self.root.join("bin"));
        path.push(":/usr/bin:/bin:/usr/sbin:/sbin");
        let mut environment: Vec<(OsString, OsString)> = vec![
            ("PATH".into(), path),
            ("HOME".into(), self.root.join("home").into()),
            ("CARGO_HOME".into(), self.root.join("cargo").into()),
        ];
        environment.extend(INHERITED.iter().filter_map(|name| Some((name.into(), env::var_os(name)?))));
        environment
    }
}

/// Run `git` in `source` without the user's configuration or any hook.
///
/// No `GIT_*` variable of this process reaches it. Git sets `GIT_DIR` for what it starts from a
/// linked worktree (hooks, aliases, `rebase --exec`), and `GIT_DIR` wins over `-C`: these
/// commands would then change that repository.
fn git(source: &Path, arguments: &[&str]) -> Result<String, String>
{
    let mut command = Command::new("/usr/bin/git");
    for (name, _) in env::vars_os() {
        if name.as_encoded_bytes().starts_with(b"GIT_") {
            command.env_remove(name);
        }
    }
    if let Some(parent) = source.parent() {
        // Nor does a repository around the corpus directory, when `source` has no `.git`.
        command.env("GIT_CEILING_DIRECTORIES", parent);
    }
    output(
        command
            .arg("-C")
            .arg(source)
            .args(["-c", "core.hooksPath=/dev/null", "-c", "advice.detachedHead=false"])
            .args(arguments)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_TERMINAL_PROMPT", "0"),
    )
}

/// Whether every tracked file of `source` is as `commit` has it. A project that is not `locked`
/// gets a `Cargo.lock` from this command, which does not count.
fn is_checkout_of(source: &Path, commit: &str, locked: bool) -> bool
{
    source.join(".git").is_dir()
        && git(source, &["rev-parse", "HEAD"]).is_ok_and(|head| head.trim() == commit)
        && git(source, &["status", "--porcelain", "--untracked-files=no"])
            .is_ok_and(|changes| changes.lines().all(|line| !locked && line.ends_with("Cargo.lock")))
}

/// An installed Rust toolchain. Its own `cargo` and `rustc` run, whatever is first on `PATH`.
struct Toolchain
{
    bin: PathBuf,
}

impl Toolchain
{
    fn find(name: &str) -> Result<Self, String>
    {
        let cargo = output(
            Command::new("rustup")
                .args(["which", "--toolchain", name, "cargo"])
                .env("RUSTUP_AUTO_INSTALL", "0"),
        )
        .map_err(|_| format!("Rust {name} is not installed (rustup toolchain install {name} --profile minimal)"))?;
        let bin = Path::new(cargo.trim()).parent().ok_or("rustup named no cargo")?;
        Ok(Self { bin: bin.to_path_buf() })
    }
}

/// A Python that can be debugged: macOS protects the one in `/usr/bin`.
fn find_python() -> Result<PathBuf, String>
{
    let path = env::var_os("PATH").unwrap_or_default();
    env::split_paths(&path)
        .filter(|directory| !directory.starts_with("/usr/bin"))
        .map(|directory| directory.join("python3"))
        .find(|python| python.is_file())
        .ok_or_else(|| "no python3 outside /usr/bin (brew install python)".to_owned())
}

/// The files Cargo reported with `--message-format=json`.
struct Artifacts(Vec<Value>);

impl Artifacts
{
    fn parse(messages: &str) -> Self
    {
        Self(
            messages
                .lines()
                .filter_map(|line| serde_json::from_str::<Value>(line).ok())
                .filter(|message| message["reason"] == "compiler-artifact")
                .collect(),
        )
    }

    fn unit_tests(&self) -> Option<PathBuf>
    {
        self.0
            .iter()
            .filter(|artifact| artifact["profile"]["test"] == true)
            .find_map(|artifact| artifact["executable"].as_str())
            .map(PathBuf::from)
    }

    /// The build script of the package in the directory `package`.
    fn build_script(&self, package: &str) -> Option<PathBuf>
    {
        let manifest = format!("/{package}/Cargo.toml");
        self.0
            .iter()
            .filter(|artifact| artifact["target"]["kind"][0] == "custom-build")
            .filter(|artifact| {
                artifact["manifest_path"]
                    .as_str()
                    .is_some_and(|path| path.ends_with(&manifest))
            })
            .find_map(|artifact| artifact["filenames"][0].as_str())
            .map(PathBuf::from)
    }

    /// The dynamic library whose file name starts with `prefix`.
    fn library(&self, prefix: &str) -> Option<PathBuf>
    {
        self.0
            .iter()
            .filter_map(|artifact| artifact["filenames"].as_array())
            .flatten()
            .filter_map(|file| file.as_str().map(PathBuf::from))
            .find(|file| {
                file.extension().is_some_and(|extension| extension == "dylib")
                    && file
                        .file_name()
                        .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
            })
    }
}

/// Fails when the disk of `root` has less free than `needed` GB and [`RESERVE_GB`].
fn check_free_space(root: &Path, needed: u64) -> Result<(), Obstacle>
{
    let table = output(Command::new("/bin/df").arg("-k").arg(root)).map_err(Obstacle::Broken)?;
    let free = table
        .lines()
        .nth(1)
        .and_then(|line| line.split_whitespace().nth(3))
        .and_then(|kilobytes| kilobytes.parse::<u64>().ok())
        .ok_or_else(|| Obstacle::Broken("df printed no free space".to_owned()))?
        / 1_000_000;
    if free < needed + RESERVE_GB {
        return Err(Obstacle::Missing(format!(
            "{free} GB free; it needs {needed} GB, and {RESERVE_GB} GB stay free"
        )));
    }
    Ok(())
}

/// What `command` printed on stdout.
///
/// # Errors
///
/// The end of its stderr, when it fails or cannot start.
fn output(command: &mut Command) -> Result<String, String>
{
    let name = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("run {name}: {err}"))?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = error.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    let first = lines.iter().position(|line| line.starts_with("error")).unwrap_or(0);
    Err(format!(
        "{name}: {}",
        shorten(&lines.get(first..).unwrap_or_default().join(" | "))
    ))
}
