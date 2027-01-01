//! Ferros as Cargo's `runner`: how Cargo tells `ferros run` and `ferros test` what it starts.
//!
//! Cargo runs a program as `RUNNER PROGRAM ARGS...` when a `target.<triple>.runner` or
//! `target.'cfg(..)'.runner` is configured. [`start`] runs `cargo run` or `cargo test` with
//! this `ferros` executable as that runner, in the mode [`REPORT`] names. In that mode
//! ([`report_to_ferros`]) it starts nothing: it prints the program, the arguments, the working
//! directory and the environment Cargo gave it as one JSON line and exits. The first `ferros`
//! reads the line and launches the program itself, so the session keeps the terminal, its own
//! working directory, and its place as the process a signal is sent to; under `cargo test` it
//! would otherwise be a child Cargo leaves behind when it is killed.
//!
//! The runner is set under a `cfg()` that is always true, so it applies whatever `--target`
//! or `build.target` selects. A project that has a runner of its own is refused, not
//! overridden ([`own_runner`], [`matching_cfg_runners`]).

use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Build, CargoError, Executable, spawn_error};

/// The first argument of a `ferros` that Cargo runs as its runner. Not a subcommand: every
/// word after it is Cargo's.
const REPORT: &str = "__cargo-runner";

/// The configuration key for the runner of any target. `cfg(all())` would do; this spelling
/// does not collide with a project that uses it.
const ANY_TARGET_RUNNER: &str = "target.'cfg(all(not(any())))'.runner";

/// What Cargo starts: the program and how it runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Start
{
    /// The executable, absolute.
    pub program: PathBuf,
    /// Its arguments.
    pub args: Vec<String>,
    /// Its working directory.
    pub cwd: PathBuf,
    /// The variables Cargo set or changed. In the report, every variable that is UTF-8 (the
    /// others Cargo did not set, and the program inherits them from this `ferros`).
    pub env: Vec<(String, String)>,
}

/// Print a [`Start`] on stdout when `args` is a command line Cargo made from the runner
/// ([`REPORT`]); `None` for any other command line.
pub fn report_to_ferros(args: impl IntoIterator<Item = OsString>) -> Option<ExitCode>
{
    let mut args = args.into_iter().skip(1);
    if args.next()? != REPORT {
        return None;
    }
    let written = this_start(args).and_then(|start| {
        let line = serde_json::to_string(&start).map_err(|error| error.to_string())?;
        writeln!(std::io::stdout(), "{line}").map_err(|error| error.to_string())
    });
    Some(match written {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: ferros as Cargo's runner: {error}");
            ExitCode::FAILURE
        }
    })
}

/// The program Cargo asked this process to run: `words` is it and its arguments.
fn this_start(mut words: impl Iterator<Item = OsString>) -> Result<Start, String>
{
    let cwd = std::env::current_dir().map_err(|error| format!("current directory: {error}"))?;
    let program = words.next().ok_or("Cargo named no program")?;
    let args = words
        .map(|word| {
            word.into_string()
                .map_err(|word| format!("program argument {} is not valid UTF-8", word.display()))
        })
        .collect::<Result<_, _>>()?;
    let env = std::env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .collect();
    Ok(Start {
        program: cwd.join(program),
        args,
        cwd,
        env,
    })
}

/// Run `cargo run` or `cargo test` for `chosen` with `args`, and return what Cargo starts.
/// `metadata` is the project's `cargo metadata`.
pub(super) fn start(
    cargo: &OsString,
    build: &Build,
    chosen: &Executable,
    metadata: &Value,
    args: &[String],
) -> Result<Start, CargoError>
{
    let run_args = build.run_args(chosen);
    let started = reports(cargo, build, std::slice::from_ref(chosen), metadata, &run_args, args, || {
        WaysOut {
            commands: vec![run_args.clone()],
            caution: None,
        }
    })?;
    started.start_of(build, &chosen.path)
}

/// What a refusal for a runner of the project's own offers instead.
pub(super) struct WaysOut
{
    /// The Cargo arguments that run each program alone.
    pub(super) commands: Vec<Vec<OsString>>,
    /// What to know about them, a last line.
    pub(super) caution: Option<&'static str>,
}

/// What Cargo says it starts.
pub(super) struct Reports
{
    starts: Vec<Start>,
    /// Cargo's own messages, for when a program is missing.
    stderr: String,
}

impl Reports
{
    /// The report for `program`, or the only one.
    pub(super) fn start_of(self, build: &Build, program: &Path) -> Result<Start, CargoError>
    {
        reported(self.starts, program).ok_or_else(|| {
            eprint!("{}", self.stderr);
            CargoError::NoExecutable(format!(
                "{}: cargo {} did not start {}",
                build.command_name(),
                build.subcommand(),
                program.display()
            ))
        })
    }

    /// The report for `program` itself.
    pub(super) fn find(&self, program: &Path) -> Option<&Start>
    {
        self.starts.iter().find(|start| start.program == program)
    }
}

/// Run `cargo` with `run_args`, then the programs' `args`, and return what it starts. Nothing
/// is started, and Cargo has nothing to compile when `run_args` selects what was built.
///
/// `programs` is the executables this may start. `ways_out` runs each of them alone, for the refusal of a project with a runner of its own.
pub(super) fn reports(
    cargo: &OsString,
    build: &Build,
    programs: &[Executable],
    metadata: &Value,
    run_args: &[OsString],
    args: &[String],
    ways_out: impl Fn() -> WaysOut,
) -> Result<Reports, CargoError>
{
    let mut triples: Vec<Option<String>> = programs
        .iter()
        .map(|executable| triple_in(metadata, &executable.path))
        .collect();
    triples.dedup();
    for triple in &mut triples {
        if triple.is_none() {
            *triple = host(cargo);
        }
        if let Some(triple) = triple
            && let Some(own) = own_runner(cargo, build, triple)?
        {
            return Err(refuse(build, triple, &own, &ways_out(), args));
        }
    }

    let ferros = std::env::current_exe().map_err(|error| CargoError::Spawn(format!("this ferros executable: {error}")))?;
    let ferros = ferros
        .to_str()
        .ok_or_else(|| CargoError::Spawn(format!("the path {} is not valid UTF-8", ferros.display())))?;
    let runner = format!("{ANY_TARGET_RUNNER}=[{}, {}]", toml_string(ferros), toml_string(REPORT));
    let output = Command::new(cargo)
        .args(run_args)
        .args(["--config", &runner, "--"])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|error| spawn_error(cargo, &error))?;
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    if !output.status.success() {
        if let Some(own) = matching_cfg_runners(&stderr) {
            let triple = triples.first().and_then(Option::as_deref).unwrap_or("<triple>");
            return Err(refuse(build, triple, &own, &ways_out(), args));
        }
        // Held back until now: it repeats the build's output.
        eprint!("{stderr}");
        return Err(CargoError::Failed(format!(
            "{}: cargo {} failed ({})",
            build.command_name(),
            build.subcommand(),
            output.status
        )));
    }
    let starts = String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Start>(line).ok())
        .map(|start| Start {
            env: changed(start.env, |name| std::env::var(name).ok()),
            ..start
        })
        .collect();
    Ok(Reports { starts, stderr })
}

/// The report for `program` among `starts`, or the only report.
fn reported(mut starts: Vec<Start>, program: &Path) -> Option<Start>
{
    let index = starts.iter().position(|start| start.program == program);
    match index {
        Some(index) => Some(starts.swap_remove(index)),
        None if starts.len() == 1 => starts.pop(),
        None => None,
    }
}

/// The variables of `env` whose value differs from the one `inherited` gives.
fn changed(env: Vec<(String, String)>, inherited: impl Fn(&str) -> Option<String>) -> Vec<(String, String)>
{
    env.into_iter()
        .filter(|(name, value)| inherited(name).as_ref() != Some(value))
        .collect()
}

/// A runner the project or the user set.
#[derive(Debug, PartialEq, Eq)]
struct OwnRunner
{
    /// Where it is set: the key or variable, and the file when Cargo names it.
    setting: String,
    /// It is a TOML string, so only a string can replace it on the command line.
    string: bool,
}

/// The runner set for `triple` itself: by `CARGO_TARGET_<TRIPLE>_RUNNER`, or in any
/// configuration Cargo reads (files, their includes, `--config`). It would win over the
/// `cfg()` runner Ferros sets, without a word.
///
/// Cargo has no stable command that prints its configuration. But it refuses to merge a
/// string with an array, so `--config` with one of each tells whether a runner is set, and as
/// which. `cargo locate-project` reads the configuration and does nothing else.
fn own_runner(cargo: &OsString, build: &Build, triple: &str) -> Result<Option<OwnRunner>, CargoError>
{
    let variable = format!("CARGO_TARGET_{}_RUNNER", triple.to_uppercase().replace(['-', '.'], "_"));
    if std::env::var_os(&variable).is_some() {
        return Ok(Some(OwnRunner {
            setting: format!("the environment variable {variable}"),
            string: false,
        }));
    }
    for (probe, string) in [("[\"ferros\"]", true), ("\"ferros\"", false)] {
        let output = Command::new(cargo)
            .arg("locate-project")
            .args(build.package().project_args())
            .args(["--config", &format!("target.{}.runner={probe}", toml_string(triple))])
            .stdin(Stdio::null())
            .output()
            .map_err(|error| spawn_error(cargo, &error))?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let file = merged_file(&stderr).map_or_default(|file| format!(" in {file}"));
            return Ok(Some(OwnRunner {
                setting: format!("target.{triple}.runner{file}"),
                string,
            }));
        }
    }
    Ok(None)
}

/// The configuration file in Cargo's `failed to merge key .. between <file> and --config ..`.
fn merged_file(stderr: &str) -> Option<&str>
{
    let (_, rest) = stderr.split_once(" between ")?;
    rest.split_once(" and --config").map(|(file, _)| file)
}

/// The project's `cfg()` runner, from Cargo's refusal to choose between it and the one Ferros
/// sets. It names both, one line each: ``second match `cfg(unix)` located in <file>``.
fn matching_cfg_runners(stderr: &str) -> Option<OwnRunner>
{
    if !stderr.contains("several matching instances of `target.'cfg(..)'.runner`") {
        return None;
    }
    let setting = stderr
        .lines()
        .filter(|line| !line.contains("cfg(all(not(any())))"))
        .find_map(|line| line.split_once(" match `")?.1.split_once("` located in "))
        .map_or_else(
            || "a `target.'cfg(..)'.runner`".to_owned(),
            |(cfg, file)| format!("target.'{cfg}'.runner in {file}"),
        );
    Some(OwnRunner { setting, string: false })
}

/// The error for a project with a runner of its own, and the command that replaces it: the
/// one Ferros would have run (`cargo` with `ways_out`, then the program's `args`), or one for
/// each test binary when Ferros would first have asked them for their tests.
fn refuse(build: &Build, triple: &str, own: &OwnRunner, ways_out: &WaysOut, args: &[String]) -> CargoError
{
    let value = if own.string {
        "\"ferros launch\""
    } else {
        "[\"ferros\",\"launch\"]"
    };
    let commands = ways_out.commands.iter().fold(String::new(), |mut commands, run_args| {
        let mut words: Vec<String> = run_args.iter().map(|arg| arg.display().to_string()).collect();
        words.extend(["--config".to_owned(), format!("target.{}.runner={value}", bare_key(triple))]);
        if !args.is_empty() {
            words.push("--".to_owned());
            words.extend(args.iter().cloned());
        }
        let _ = write!(commands, "\n  cargo {}", shell_words(&words));
        commands
    });
    let which = if ways_out.commands.len() > 1 {
        ", and did not ask the test binaries for their tests"
    } else {
        ""
    };
    let mut text = format!(
        "{}: Cargo already starts this project's programs with another runner, {}.",
        build.command_name(),
        own.setting,
    );
    let _ = write!(text, " Ferros does not replace it by itself{which}.");
    let _ = write!(
        text,
        " To debug without it, replace it for one command (Ferros's options go after `launch`):{commands}"
    );
    if let Some(caution) = ways_out.caution {
        let _ = write!(text, "\n{caution}");
    }
    CargoError::OwnRunner(text)
}

/// The triple `executable` was built for, when Cargo was told one (`--target`,
/// `CARGO_BUILD_TARGET`, `build.target`): it is then the first directory under the target or
/// build directory `metadata` names, before the profile's. `None` for a plain host build.
fn triple_in(metadata: &Value, executable: &Path) -> Option<String>
{
    // One directory can be inside the other (`build.build-dir`): the shortest rest is the one
    // under the inner directory.
    let inside = ["target_directory", "build_directory"]
        .iter()
        .filter_map(|key| metadata[key].as_str())
        .filter_map(|dir| executable.strip_prefix(dir).ok())
        .min_by_key(|rest| rest.components().count())?;
    let mut parts = inside.components().map(Component::as_os_str);
    let (first, second) = (parts.next()?, parts.next()?);
    // `<profile>/<file>`, or `<profile>/{examples,deps,build}/..`.
    if parts.next().is_none() || ["examples", "deps", "build"].iter().any(|dir| second == *dir) {
        return None;
    }
    first.to_str().map(str::to_owned)
}

/// The host triple, from `cargo -vV`.
fn host(cargo: &OsString) -> Option<String>
{
    let output = Command::new(cargo).arg("-vV").stdin(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("host: ").map(str::to_owned))
}

/// `text` as a TOML string: a JSON string is one, except that TOML also escapes DEL.
fn toml_string(text: &str) -> String
{
    Value::from(text).to_string().replace('\u{7f}', "\\u007F")
}

/// `words` as a shell command line.
pub(super) fn shell_words(words: &[String]) -> String
{
    words.iter().map(|word| shell_word(word)).collect::<Vec<_>>().join(" ")
}

/// `word` as one word of a shell command line.
fn shell_word(word: &str) -> String
{
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./=,:@%+".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// `key` as it is when TOML allows that, otherwise as a string.
fn bare_key(key: &str) -> String
{
    if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        key.to_owned()
    } else {
        toml_string(key)
    }
}

#[cfg(test)]
#[allow(clippy::large_stack_arrays, reason = "small test inputs: a few paths")]
mod tests
{
    use super::*;
    use crate::cargo::RunTarget;

    #[test]
    fn the_triple_is_the_directory_above_the_profile()
    {
        let metadata = serde_json::json!({"target_directory": "/w/target", "build_directory": "/b"});
        let triple = |path: &str| triple_in(&metadata, Path::new(path));
        for host in [
            "/w/target/debug/app",
            "/w/target/debug/examples/demo",
            "/w/target/debug/deps/app-1",
            "/b/debug/build/app/1/out/app-1",
            "/elsewhere/t/debug/app",
        ] {
            assert_eq!(triple(host), None, "{host}");
        }
        for path in [
            "/w/target/x86_64-apple-darwin/debug/app",
            "/w/target/x86_64-apple-darwin/debug/examples/demo",
            "/b/x86_64-apple-darwin/debug/build/app/1/out/app-1",
        ] {
            assert_eq!(triple(path).as_deref(), Some("x86_64-apple-darwin"), "{path}");
        }
        for (target, build) in [("/w/target", "/w/target/inner"), ("/w/target/inner", "/w/target")] {
            let nested = serde_json::json!({"target_directory": target, "build_directory": build});
            assert_eq!(
                triple_in(&nested, Path::new("/w/target/inner/debug/build/app/1/out/app-1")),
                None
            );
        }
    }

    #[test]
    fn a_cfg_runner_is_named_with_its_file()
    {
        let stderr = "error: several matching instances of `target.'cfg(..)'.runner` in configurations\nfirst match \
                      `cfg(all(not(any())))` located in --config cli option\nsecond match `cfg(unix)` located in \
                      /w/.cargo/config.toml\n";
        let own = matching_cfg_runners(stderr).expect("a runner");
        assert_eq!(own.setting, "target.'cfg(unix)'.runner in /w/.cargo/config.toml");
        assert_eq!(matching_cfg_runners("error: could not compile `app`"), None);
    }

    #[test]
    fn the_refusal_replaces_a_runner_with_a_value_of_its_type()
    {
        let build = Build::Run(RunTarget::default());
        let text = |string| {
            let own = OwnRunner {
                setting: "target.t.runner".to_owned(),
                string,
            };
            let run_args = ["run", "--bin", "it's"].map(OsString::from);
            refuse(
                &build,
                "t",
                &own,
                &WaysOut {
                    commands: vec![run_args.to_vec()],
                    caution: None,
                },
                &["a b".to_owned()],
            )
            .to_string()
        };
        let command = |value: &str| format!("\n  cargo run --bin 'it'\\''s' --config 'target.t.runner={value}' -- 'a b'");
        assert!(text(true).ends_with(&command("\"ferros launch\"")), "{}", text(true));
        assert!(text(false).ends_with(&command("[\"ferros\",\"launch\"]")), "{}", text(false));
    }

    #[test]
    fn the_report_of_the_chosen_program_is_taken()
    {
        let start = |program: &str| Start {
            program: program.into(),
            args: vec!["--".to_owned(), "a b".to_owned()],
            cwd: "/w/m".into(),
            env: vec![("CARGO_PKG_NAME".to_owned(), "m".to_owned())],
        };
        let both = || vec![start("/t/one"), start("/t/two")];
        assert_eq!(reported(both(), Path::new("/t/two")), Some(start("/t/two")));
        assert_eq!(reported(both(), Path::new("/t/three")), None);
        assert_eq!(reported(vec![start("/t/one")], Path::new("/t/three")), Some(start("/t/one")));
        assert_eq!(reported(Vec::new(), Path::new("/t/one")), None);
    }

    #[test]
    fn only_what_cargo_changed_is_set()
    {
        let env = ["SAME", "NEW", "OTHER"]
            .map(|name| (name.to_owned(), "1".to_owned()))
            .to_vec();
        let kept = changed(env, |name| match name {
            "SAME" => Some("1".to_owned()),
            "OTHER" => Some("0".to_owned()),
            _ => None,
        });
        assert_eq!(
            kept.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(),
            ["NEW", "OTHER"]
        );
    }

    #[test]
    fn another_command_line_is_no_report()
    {
        let words = |words: &[&str]| words.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(report_to_ferros(words(&["ferros", "launch", REPORT])).is_none());
        assert!(report_to_ferros(words(&["ferros"])).is_none());
    }

    #[test]
    fn paths_are_quoted_for_toml()
    {
        let path = "/a b/\"q\"\\x\u{7f}\u{1}é";
        let table: toml::Table = toml::from_str(&format!("a = {}", toml_string(path))).expect("TOML");
        assert_eq!(table["a"].as_str(), Some(path));
        assert_eq!(bare_key("aarch64-apple-darwin"), "aarch64-apple-darwin");
        assert_eq!(bare_key("thumbv7.json"), "\"thumbv7.json\"");
    }
}
