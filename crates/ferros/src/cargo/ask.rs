//! Ask one built test binary which of its tests a command line selects (#1533).
//!
//! The libtest harness answers `--list` with one `NAME: test` line per test its other
//! arguments select, and a last line such as `2 tests, 0 benchmarks`. [`ask`] starts the binary
//! for that as a plain child process, without the debugger: in its own process group, with
//! stdin closed, its output captured up to [`MAX_OUTPUT`], and ended with its children after
//! [`TIME_LIMIT`].
//!
//! Two things can go wrong, and neither may look like "has no such test":
//!
//! - A program without the libtest harness ignores `--list` and does its real work.
//!   [`harness`] finds that out without starting it.
//! - Code that runs before `main` can hang, crash, exit, or print lines of its own. Only a
//!   successful exit with the line of counts last, and as many tests before it as it says, is
//!   an answer ([`parse`]).

use std::cell::Cell;
use std::io::Read;
use std::path::Path;
use std::process::{ChildStderr, ChildStdout, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use super::{Executable, Start};
use crate::launch_options::LaunchOptions;
use crate::platform::{self, EndingSignals};

/// How long a test binary may take to list its tests. The first start of a new program can
/// take a second while macOS checks it, more on a busy machine.
pub const TIME_LIMIT: Duration = Duration::from_secs(10);

/// How much a test binary may print. A test takes about 60 bytes.
const MAX_OUTPUT: usize = 16 << 20;

/// How much of stderr is kept to say why a binary did not answer.
const MAX_ERROR_OUTPUT: usize = 64 << 10;

/// What is known about a target's `main` before it is started.
#[derive(Debug, PartialEq, Eq)]
pub enum Harness
{
    /// It is libtest's, which answers `--list`.
    Libtest,
    /// `harness = false` in Cargo.toml: the program's own.
    Off,
    /// Nothing proves that it is libtest's.
    Unknown(String),
}

/// Whether `executable`, which Cargo's `flag` selects (`--test`, `--lib`, ...), has libtest's
/// `main`. Cargo's messages do not say, so three things must agree:
///
/// - Its manifest does not set `harness = false`.
/// - Its crate root does not say `no_main`. Such a crate has a `main` of its own under the
///   harness too, and can still hold all of libtest (`-C link-dead-code`). The same goes for
///   `test_runner`, with which a nightly crate runs its tests itself.
/// - The program holds libtest's parser of the command line and its runner.
pub fn harness(executable: &Executable, flag: &str) -> Harness
{
    let unread = |path: &Path, error: String| Harness::Unknown(format!("cannot read {}: {error}", path.display()));
    let manifest = match std::fs::read_to_string(&executable.manifest)
        .map_err(|error| error.to_string())
        .and_then(|text| text.parse::<toml::Table>().map_err(|error| error.message().to_owned()))
    {
        Ok(manifest) => manifest,
        Err(error) => return unread(&executable.manifest, error),
    };
    if harness_is_off(&manifest, flag, &executable.name) {
        return Harness::Off;
    }
    match std::fs::read_to_string(&executable.source) {
        Ok(source) => {
            if let Some(word) = ["no_main", "test_runner"].into_iter().find(|word| source.contains(word)) {
                return Harness::Unknown(format!("{} says `{word}`", executable.source.display()));
            }
        }
        Err(error) => return unread(&executable.source, error.to_string()),
    }
    let (parser, runner) = (Cell::new(false), Cell::new(false));
    let both = |symbol: &str| {
        parser.set(parser.get() || is_in_test_crate(symbol, "3cli10parse_opts"));
        runner.set(runner.get() || is_in_test_crate(symbol, "7console17run_tests_console"));
        parser.get() && runner.get()
    };
    match platform::has_symbol(&executable.path, both) {
        Ok(true) => Harness::Libtest,
        Ok(false) => Harness::Unknown(
            "it does not show that it uses Rust's test harness (its symbols are stripped, or it has a harness of its own)"
                .to_owned(),
        ),
        Err(error) => Harness::Unknown(format!("cannot read its symbols: {error}")),
    }
}

/// Whether `manifest` sets `harness = false` for the target `name` that `flag` selects.
fn harness_is_off(manifest: &toml::Table, flag: &str, name: &str) -> bool
{
    let table = flag.trim_start_matches("--");
    let off = |target: &toml::Value| target.get("harness").and_then(toml::Value::as_bool) == Some(false);
    match manifest.get(table) {
        Some(toml::Value::Array(targets)) => targets
            .iter()
            .any(|target| target.get("name").and_then(toml::Value::as_str) == Some(name) && off(target)),
        // `[lib]`, of which there is one.
        Some(target) => off(target),
        None => false,
    }
}

/// Whether the mangled `symbol` is the function `path` of a crate `test`, `path` being a module
/// and a function, each as its length and text. Both manglings start with the crate: v0 as
/// `_RNvNtCs<hash>_4test<path>`, the older one as `_ZN4test<path>17h<hash>E`. A module `test` in
/// another crate does not match.
///
/// A crate of the user's can be called `test` too. It would need private functions with the
/// names of both that [`harness`] asks for, which only a copy of libtest has.
fn is_in_test_crate(symbol: &str, path: &str) -> bool
{
    let symbol = symbol.trim_start_matches('_');
    let rest = match symbol.strip_prefix("RNvNtCs") {
        Some(rest) => rest.split_once('_').map(|(_, rest)| rest),
        None => symbol.strip_prefix("ZN"),
    };
    rest.and_then(|rest| rest.strip_prefix("4test"))
        .is_some_and(|rest| rest.starts_with(path))
}

/// One test a binary listed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Test
{
    /// Its name, as libtest prints it, without control characters.
    pub name: String,
    /// The run reports it as ignored instead of running it.
    pub ignored: bool,
}

/// Why a test binary gave no answer.
#[derive(Debug, PartialEq, Eq)]
pub enum Silence
{
    /// What it did instead of listing its tests.
    Failed(String),
    /// A signal is ending ferros.
    Ending,
}

/// The tests of the libtest program `start` that its arguments select, started as Cargo
/// starts it with the working directory and variables of `options` on top.
pub fn ask(
    start: &Start,
    options: &LaunchOptions,
    signals: &EndingSignals,
    time_limit: Duration,
) -> Result<Vec<Test>, Silence>
{
    let list = |more: Option<&str>| {
        let output = run(start, &list_args(&start.args, more), options, signals, time_limit)?;
        parse(&output)
            .map(|listed| {
                listed
                    .into_iter()
                    .filter(|entry| runs(&start.args, entry))
                    .collect::<Vec<_>>()
            })
            .ok_or_else(|| {
                let second = output.lines().filter_map(counts).count() > 1;
                let what = if second {
                    "a second count line"
                } else {
                    "something else than a list of its tests"
                };
                Silence::Failed(format!("it printed {what}"))
            })
    };
    let listed = list(None)?;
    // The list does not mark ignored tests, so ask which they are, unless the command line
    // runs them.
    let options = own_options(&start.args);
    let ignored = if listed.is_empty() || options.iter().any(|o| *o == "--ignored" || *o == "--include-ignored") {
        Vec::new()
    } else {
        list(Some("--ignored"))?
    };
    Ok(listed
        .into_iter()
        .map(|entry| Test {
            ignored: ignored.iter().any(|other| other.name == entry.name),
            name: entry.name,
        })
        .collect())
}

/// One line of a list.
#[derive(Debug, PartialEq, Eq)]
struct Entry
{
    name: String,
    benchmark: bool,
}

/// Whether a run with `args` runs `entry`. Without `--bench` libtest runs each benchmark once,
/// as a test. With it, only benchmarks run, unless `--test` is there too.
fn runs(args: &[String], entry: &Entry) -> bool
{
    let options = own_options(args);
    entry.benchmark || !options.contains(&"--bench") || options.contains(&"--test")
}

/// The list in what a libtest program printed for `--list`; `None` when there is none, or when
/// it is not whole.
fn parse(output: &str) -> Option<Vec<Entry>>
{
    let lines: Vec<&str> = output.lines().collect();
    let mut ends = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| Some((index, counts(line)?)));
    let (end, count) = ends.next()?;
    // Code before or after `main` printed the other one, and nothing tells which is libtest's.
    if ends.next().is_some() {
        return None;
    }
    let mut entries: Vec<Entry> = lines
        .into_iter()
        .take(end)
        .filter_map(|line| {
            let (name, benchmark) = match line.strip_suffix(": test") {
                Some(name) => (name, false),
                None => (line.strip_suffix(": benchmark")?, true),
            };
            Some(Entry {
                name: printable(name),
                benchmark,
            })
        })
        .collect();
    // Code that ran before `main` may have printed such a line too: libtest's are the last.
    let extra = entries.len().checked_sub(count)?;
    entries.drain(..extra);
    Some(entries)
}

/// The sum of libtest's last line, `2 tests, 1 benchmark`; `None` for any other line.
fn counts(line: &str) -> Option<usize>
{
    let (tests, benchmarks) = line.split_once(", ")?;
    let number = |text: &str, noun: &str| {
        text.trim_end_matches('s')
            .strip_suffix(noun)?
            .trim_end()
            .parse::<usize>()
            .ok()
    };
    number(tests, "test")?.checked_add(number(benchmarks, "benchmark")?)
}

/// `text` without control characters, which could change the user's terminal.
fn printable(text: &str) -> String
{
    text.chars().filter(|c| !c.is_control()).collect()
}

/// Whether the libtest option `arg` takes the next argument as its value.
fn takes_a_value(arg: &str) -> bool
{
    matches!(
        arg,
        "--skip" | "--test-threads" | "--color" | "--shuffle-seed" | "--format" | "--logfile" | "-Z"
    )
}

/// The options among libtest's arguments `args`: no value of an option, and nothing after `--`.
fn own_options(args: &[String]) -> Vec<&str>
{
    let mut options = Vec::new();
    let mut args = args.iter().map(String::as_str).take_while(|arg| *arg != "--");
    while let Some(arg) = args.next() {
        if takes_a_value(arg) {
            args.next();
        } else if arg.starts_with('-') {
            options.push(arg);
        }
    }
    options
}

/// The arguments that make a libtest program list what it would run with `args`, and `more`.
/// Only those that change the form of the list, or would write a file, are left out.
fn list_args(args: &[String], more: Option<&str>) -> Vec<String>
{
    let mut list: Vec<String> = ["--list"].into_iter().chain(more).map(str::to_owned).collect();
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let dropped = match arg.as_str() {
            "--" => {
                list.push(arg.clone());
                list.extend(args.cloned());
                break;
            }
            "--list" | "-q" | "--quiet" | "-h" | "--help" | "--format" | "--logfile" => true,
            other => other.starts_with("--format=") || other.starts_with("--logfile="),
        };
        let value = takes_a_value(arg).then(|| args.next()).flatten();
        if !dropped {
            list.push(arg.clone());
            list.extend(value.cloned());
        }
    }
    list
}

/// What `start`'s program prints on stdout with `args`, when it exits successfully in time.
fn run(
    start: &Start,
    args: &[String],
    options: &LaunchOptions,
    signals: &EndingSignals,
    time_limit: Duration,
) -> Result<String, Silence>
{
    let mut command = Command::new(&start.program);
    command
        .args(args)
        .current_dir(options.cwd.as_deref().unwrap_or(&start.cwd))
        .envs(start.env.iter().map(|(name, value)| (name, value)))
        .envs(options.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let deadline = Instant::now() + time_limit;
    let mut child = platform::start_helper(&mut command)
        .map_err(|error| Silence::Failed(format!("it could not be started: {error}")))?;
    let stdout = child.stdout.take().map(|pipe: ChildStdout| Captured::start(pipe, MAX_OUTPUT));
    let stderr = child
        .stderr
        .take()
        .map(|pipe: ChildStderr| Captured::start(pipe, MAX_ERROR_OUTPUT));
    let too_much = || stdout.as_ref().is_some_and(|stdout| stdout.len() > MAX_OUTPUT);

    let failure = loop {
        // Before the deadline: ferros may have been suspended meanwhile.
        match platform::helper_has_ended(&mut child) {
            Ok(true) => break None,
            Ok(false) => {}
            Err(error) => break Some(Silence::Failed(format!("its end could not be awaited: {error}"))),
        }
        if signals.arrived() {
            break Some(Silence::Ending);
        }
        if too_much() {
            break Some(Silence::Failed(format!("it printed more than {} MiB", MAX_OUTPUT >> 20)));
        }
        if Instant::now() >= deadline {
            break Some(Silence::Failed(format!("no answer within {} s", time_limit.as_secs_f32())));
        }
        thread::sleep(Duration::from_millis(2));
    };
    // Also after an answer: it may have left a process behind, which would hold the pipes.
    let status = platform::end_helper(&mut child);
    if let Some(failure) = failure {
        return Err(failure);
    }
    let status = status.map_err(|error| Silence::Failed(format!("its end could not be awaited: {error}")))?;
    let text = |captured: Option<&Captured>| captured.map_or_else(String::new, Captured::text);
    if !status.success() {
        let stderr = text(stderr.as_ref());
        let said = stderr.lines().map(printable).find(|line| !line.trim().is_empty());
        let said = said.map_or_else(String::new, |line| {
            format!(": {}", line.chars().take(300).collect::<String>())
        });
        return Err(Silence::Failed(format!("it ended with {status}{said}")));
    }
    let stdout = text(stdout.as_ref());
    if stdout.len() > MAX_OUTPUT {
        return Err(Silence::Failed(format!("it printed more than {} MiB", MAX_OUTPUT >> 20)));
    }
    Ok(stdout)
}

/// A pipe read on a thread of its own, so the child never blocks on a full one.
struct Captured
{
    bytes: Arc<Mutex<Vec<u8>>>,
    /// Closed at the end of the pipe.
    end: Receiver<()>,
}

impl Captured
{
    /// Read `pipe` to its end and keep a little more than `limit` bytes of it.
    fn start(mut pipe: impl Read + Send + 'static, limit: usize) -> Self
    {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let (open, end) = mpsc::channel::<()>();
        let kept = Arc::clone(&bytes);
        thread::spawn(move || {
            let _open = open;
            let mut buffer = vec![0; 8192];
            while let Ok(read @ 1..) = pipe.read(&mut buffer) {
                let mut kept = kept.lock().unwrap_or_else(PoisonError::into_inner);
                if kept.len() <= limit {
                    kept.extend_from_slice(buffer.get(..read).unwrap_or_default());
                }
            }
        });
        Self { bytes, end }
    }

    fn len(&self) -> usize
    {
        self.bytes.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Everything read. The child is gone, so the pipe ends now, unless a process that left
    /// its group still holds it: that one is not waited for.
    fn text(&self) -> String
    {
        let _ = self.end.recv_timeout(Duration::from_secs(1));
        String::from_utf8_lossy(&self.bytes.lock().unwrap_or_else(PoisonError::into_inner)).into_owned()
    }
}

#[cfg(test)]
#[allow(clippy::large_stack_arrays, reason = "short lists of cases")]
mod tests
{
    use super::*;

    fn words(line: &str) -> Vec<String>
    {
        line.split_whitespace().map(str::to_owned).collect()
    }

    /// The names in the list `output`, a benchmark with a `*`.
    fn listed(output: &str) -> Option<Vec<String>>
    {
        let entries = parse(output)?.into_iter();
        Some(
            entries
                .map(|e| if e.benchmark { format!("{}*", e.name) } else { e.name })
                .collect(),
        )
    }

    #[test]
    fn a_list_is_the_lines_its_last_line_counts()
    {
        let names = |output| listed(output).expect("a list");
        assert_eq!(names("a::b: test\nc: benchmark\n\n1 test, 1 benchmark\n"), ["a::b", "c*"]);
        assert_eq!(names("0 tests, 0 benchmarks\n"), Vec::<String>::new());
        assert!(
            names("early: test\n0 tests, 0 benchmarks\n").is_empty(),
            "printed before the list"
        );
        assert_eq!(names("early: test\na: test\n\n1 test, 0 benchmarks\nbye\n"), ["a"]);
        assert_eq!(names("\x1b[1ma: test\n\n1 test, 0 benchmarks\n"), ["[1ma"]);
    }

    #[test]
    fn anything_else_is_no_list()
    {
        for output in [
            "",
            "a: test\n",
            "a: test\n\n2 tests, 0 benchmarks\n",
            "running 1 test\ntest a ... ok\n",
            "two tests, 0 benchmarks\n",
            "1 test\n",
            "18446744073709551615 tests, 1 benchmark\n",
        ] {
            assert_eq!(listed(output), None, "{output:?}");
        }
    }

    #[test]
    fn the_question_keeps_what_selects_tests()
    {
        for (given, asked) in [
            ("f --nocapture --exact --skip x", "--list f --nocapture --exact --skip x"),
            (
                "f --format json -q --quiet --logfile l -Z unstable-options",
                "--list f -Z unstable-options",
            ),
            (
                "f --format=terse --logfile=l --list -h --help --ignored",
                "--list f --ignored",
            ),
            ("--skip --list f -- -q --format", "--list --skip --list f -- -q --format"),
            ("f --skip", "--list f --skip"),
        ] {
            assert_eq!(list_args(&words(given), None), words(asked), "{given}");
        }
        assert_eq!(list_args(&words("f"), Some("--ignored")), words("--list --ignored f"));
    }

    #[test]
    fn a_value_is_no_option()
    {
        assert_eq!(own_options(&words("f --skip --bench --exact -Z --x -- --test")), ["--exact"]);
    }

    #[test]
    fn benchmarks_run_as_tests_and_alone_with_bench()
    {
        let runs = |args: &str, benchmark| {
            let name = String::new();
            runs(&words(args), &Entry { name, benchmark })
        };
        assert!(runs("f", true) && runs("f", false));
        assert!(runs("--bench", true) && !runs("--bench", false));
        assert!(runs("--bench --test", true) && runs("--bench --test", false));
    }

    #[test]
    fn harness_false_is_read_for_the_target_of_that_kind_and_name()
    {
        let manifest: toml::Table = "[lib]\nharness = false\n[[test]]\nname = \"a\"\nharness = false\n[[test]]\nname = \
                                     \"b\"\nharness = true\n[[bin]]\nname = \"b\"\nharness = false\n"
            .parse()
            .expect("TOML");
        let off = |flag, name| harness_is_off(&manifest, flag, name);
        assert!(off("--lib", "any") && off("--test", "a") && off("--bin", "b"));
        assert!(!off("--test", "b") && !off("--test", "c") && !off("--bin", "a") && !off("--example", "a"));
    }

    #[test]
    fn a_program_without_libtest_is_not_taken_for_one_that_has_it()
    {
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let executable = Executable {
            manifest: here.join("Cargo.toml"),
            source: here.join("src/setup.rs"),
            path: "/bin/sh".into(),
            ..Executable::default()
        };
        assert!(matches!(harness(&executable, "--test"), Harness::Unknown(_)));
    }

    #[test]
    fn libtests_functions_are_known_in_both_manglings()
    {
        let parser = |symbol| is_in_test_crate(symbol, "3cli10parse_opts");
        assert!(parser("__RNvNtCshDgNKWcpqTV_4test3cli10parse_opts"));
        assert!(parser("__ZN4test3cli10parse_opts17hb4c2bf69aa84ae2aE"));
        for symbol in [
            // A module `test` of a crate `own`.
            "__RNvNtNtCsgGBAMn5xkja_3own4test3cli10parse_opts",
            "__ZN3own4test3cli10parse_opts17hb4c2bf69aa84ae2aE",
            "__RNvNtCsgGBAMn5xkja_3own4test9test_main",
            // A crate `test` of the user's.
            "__RNvCs5rNauKieWOX_4test9test_main",
            "__RNvNtCshDgNKWcpqTV_4test3cli9optgroups",
            "_main",
            "",
        ] {
            assert!(!parser(symbol), "{symbol}");
        }
    }
}
