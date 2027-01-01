//! Which test binary `ferros test FILTER` debugs when several were built and the command line
//! names none (#1533).
//!
//! [`start`] asks every candidate that has the libtest harness for its tests ([`ask`]), started
//! as Cargo starts it, and [`Question::decide`] takes the only one with a test for the filter:
//!
//! - An ignored test counts: `ferros test --lib NAME` would also launch the binary and report
//!   it as ignored. The line on stderr says so and how to run it.
//! - A target with `harness = false` is never started, and does not stand in the way: libtest
//!   cannot select a test in it. The line on stderr, or the error, names it.
//! - Any other binary without an answer does. It could have a test of that name too, so there
//!   is no only one.

use std::fmt::Write as _;

use serde_json::Value;

use super::ask::{self, Harness, Silence, Test};
use super::runner::{self, WaysOut, shell_words};
use super::{Build, CargoError, Executable, OsString, Start, TestTarget, Words};
use crate::launch_options::LaunchOptions;
use crate::platform::EndingSignals;
use crate::slow_start::Reminder;

/// How long a binary may be silent before a line on stderr says what ferros waits for.
const QUIET: std::time::Duration = std::time::Duration::from_secs(2);

/// How many test names a message shows per binary.
const NAMES: usize = 3;

/// The line under commands that narrow the build to one package.
const CAUTION: &str = "A command with `--package` builds that package without the others. Its features can then differ \
                       from this build, so it can fail or have other tests.";

/// What one candidate said.
#[derive(Debug)]
enum Answer
{
    /// Its tests for the filter, none or more.
    Tests(Vec<Test>),
    /// It has `harness = false`.
    OwnHarness,
    /// Why it was not asked or gave no answer.
    Silent(String),
}

/// What Cargo starts for the one test binary among `candidates` that has a test for the
/// filter of `words`.
pub(super) fn start(
    cargo: &OsString,
    target: &TestTarget,
    candidates: &[Executable],
    metadata: &Value,
    words: &Words,
    options: &LaunchOptions,
) -> Result<Start, CargoError>
{
    let build = &Build::Test(target.clone());
    let question = Question {
        target,
        words,
        targets: selected_targets(target, candidates, metadata),
    };
    let reports = runner::reports(
        cargo,
        build,
        candidates,
        metadata,
        &build.run_all_args(),
        &words.program_args(build),
        || WaysOut {
            commands: candidates
                .iter()
                .map(|candidate| Build::Test(question.select(candidate)).run_args(candidate))
                .collect(),
            caution: candidates
                .iter()
                .any(|candidate| question.is_shared(candidate))
                .then_some(CAUTION),
        },
    )?;

    let signals = EndingSignals::hold();
    let mut answers = Vec::new();
    for candidate in candidates {
        let (flag, _) = candidate.selector(build);
        let answer = match (ask::harness(candidate, flag), reports.find(&candidate.path)) {
            (Harness::Off, _) => Answer::OwnHarness,
            (Harness::Unknown(why), _) => Answer::Silent(format!("not asked: {why}")),
            (Harness::Libtest, None) => Answer::Silent("not asked: Cargo did not say how it starts".to_owned()),
            (Harness::Libtest, Some(start)) => {
                let waiting = format!(
                    "note: ferros test: waiting up to {} s for the test binary of {} to list its tests",
                    ask::TIME_LIMIT.as_secs(),
                    question.label(candidate)
                );
                let _reminder = Reminder::start(waiting, QUIET, std::io::stderr);
                match ask::ask(start, options, &signals, ask::TIME_LIMIT) {
                    Ok(tests) => Answer::Tests(tests),
                    Err(Silence::Failed(why)) => Answer::Silent(format!("could not be asked: {why}")),
                    Err(Silence::Ending) => break,
                }
            }
        };
        answers.push((candidate, answer));
    }
    // A signal that came meanwhile ends ferros here.
    drop(signals);

    let (chosen, notes) = question.decide(&answers)?;
    eprintln!("{notes}");
    reports.start_of(build, &chosen.path)
}

/// A target as Cargo's flags name it: the package, the flag, and the name unless it is `--lib`.
type Target = (String, &'static str, Option<String>);

/// Every target that a flag for one target can mean in the packages this command line selects.
/// That flag also builds targets with `test = false`, which are no candidates.
fn selected_targets(target: &TestTarget, candidates: &[Executable], metadata: &Value) -> Vec<Target>
{
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let defaults = list(&metadata["workspace_default_members"]);
    let packages = list(&metadata["packages"]);
    // `--package` also takes patterns and package IDs. Any member may be meant by those. An
    // `--exclude` that is no plain name leaves nothing out here, for the same reason.
    let only = target.package.package.as_ref();
    let only = only.filter(|only| packages.iter().any(|package| text(&package["name"]) == **only));
    let selected = |package: &Value| {
        let name = text(&package["name"]);
        if candidates.iter().any(|candidate| candidate.package == name) {
            true
        } else if target.workspace {
            !target.exclude.contains(&name)
        } else if target.package.package.is_some() {
            only.is_none_or(|only| *only == name)
        } else {
            defaults.contains(&package["id"])
        }
    };
    let build = Build::Test(target.clone());
    let named = |executable: &Executable| {
        let (flag, name) = executable.selector(&build);
        (executable.package.clone(), flag, name.map(str::to_owned))
    };
    let mut targets: Vec<Target> = candidates.iter().map(named).collect();
    for package in packages.iter().filter(|package| selected(package)) {
        for target in list(&package["targets"]) {
            let kind: Vec<String> = list(&target["kind"]).iter().map(text).collect();
            if kind.iter().any(|kind| kind == "custom-build") {
                continue;
            }
            let target = named(&Executable {
                package: text(&package["name"]),
                name: text(&target["name"]),
                kind,
                ..Executable::default()
            });
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
    }
    targets
}

/// What the candidates are asked, for the messages.
struct Question<'a>
{
    target: &'a TestTarget,
    words: &'a Words,
    /// [`selected_targets`].
    targets: Vec<Target>,
}

impl Question<'_>
{
    /// Whether the flag for `candidate` alone also means a target of another package. Its
    /// command must then name the package, and a narrower build can have other features.
    fn is_shared(&self, candidate: &Executable) -> bool
    {
        let (flag, name) = candidate.selector(&Build::Test(self.target.clone()));
        let same = |target: &&Target| target.1 == flag && target.2.as_deref() == name;
        self.targets.iter().filter(same).count() > 1
    }

    /// The flags of this command line that go to Cargo, for `candidate`: the same packages,
    /// so the same features, unless that would build two targets.
    fn select(&self, candidate: &Executable) -> TestTarget
    {
        let mut target = TestTarget {
            package: self.target.package.clone(),
            ..TestTarget::default()
        };
        if self.is_shared(candidate) {
            target.package.package = Some(candidate.package.clone());
        } else {
            target.workspace = self.target.workspace;
            target.exclude.clone_from(&self.target.exclude);
        }
        target
    }

    /// `candidate` in a sentence: its command, or only its name when the command builds
    /// something else.
    fn label(&self, candidate: &Executable) -> String
    {
        if !self.is_shared(candidate) {
            return format!("`{}`", self.command(candidate, false));
        }
        let (flag, name) = candidate.selector(&Build::Test(self.target.clone()));
        let name = name.map_or_else(String::new, |name| format!(" {name}"));
        format!("`{flag}{name}` in package `{}`", candidate.package)
    }

    /// [`CAUTION`] as a last line, when a command for one of `listed` needs it.
    fn caution<'c>(&self, mut listed: impl Iterator<Item = &'c Executable>) -> String
    {
        if listed.any(|candidate| self.is_shared(candidate)) {
            format!("\n{CAUTION}")
        } else {
            String::new()
        }
    }

    /// The `ferros test` command line that debugs `candidate`, with this one's flags for
    /// Cargo and, with `filter`, its filter and arguments.
    fn command(&self, candidate: &Executable, filter: bool) -> String
    {
        self.command_line(
            self.select(candidate),
            |build| build.run_args(candidate),
            filter.then_some(&[]),
        )
    }

    /// This command line again, with `--ignored`: it finds the same test binary.
    fn command_for_ignored(&self) -> String
    {
        let again = |build: &Build| build.command_args(self.target.group_args());
        self.command_line(self.target.clone(), again, Some(&["--ignored"]))
    }

    /// `ferros` with the arguments `args` makes of `target`. With `first`, also the filter and
    /// the program's arguments, `first` before those.
    fn command_line(&self, mut target: TestTarget, args: impl Fn(&Build) -> Vec<OsString>, first: Option<&[&str]>)
    -> String
    {
        for arg in &mut target.package.cargo_arg {
            arg.insert_str(0, "--cargo-arg=");
        }
        let mut words = vec!["ferros".to_owned()];
        words.extend(args(&Build::Test(target)).iter().map(|arg| arg.display().to_string()));
        if let Some(first) = first {
            words.extend(self.words.filter.clone());
            let mut args = first
                .iter()
                .map(|arg| (*arg).to_owned())
                .chain(self.words.args.iter().cloned())
                .peekable();
            if args.peek().is_some() {
                words.push("--".to_owned());
                words.extend(args);
            }
        }
        shell_words(&words)
    }

    /// What is looked for: a test that matches the filter, with the other arguments.
    fn wanted(&self) -> String
    {
        let filter = self.words.filter.as_deref().unwrap_or_default();
        let args = if self.words.args.is_empty() {
            String::new()
        } else {
            format!(" (with `{}`)", shell_words(&self.words.args))
        };
        format!("a test that matches `{filter}`{args}")
    }

    /// The only candidate with a test, and the lines that say why, or the error that lists
    /// what the candidates said and the command that picks each.
    fn decide<'e>(&self, answers: &[(&'e Executable, Answer)]) -> Result<(&'e Executable, String), CargoError>
    {
        let wanted = self.wanted();
        let found: Vec<(&Executable, &[Test])> = answers
            .iter()
            .filter_map(|(candidate, answer)| match answer {
                Answer::Tests(tests) if !tests.is_empty() => Some((*candidate, tests.as_slice())),
                _ => None,
            })
            .collect();
        let silent = answers.iter().any(|(_, answer)| matches!(answer, Answer::Silent(_)));
        let asked = answers.iter().any(|(_, answer)| matches!(answer, Answer::Tests(_)));
        if let ([(chosen, tests)], false) = (found.as_slice(), silent) {
            return Ok((chosen, self.notes(chosen, tests, answers)));
        }
        if found.is_empty() && !silent && asked {
            let mut text = format!("ferros test: no test binary has {wanted}; the command for each, without the filter:");
            for (candidate, answer) in answers {
                let _ = write!(text, "\n  {}", self.command(candidate, false));
                if !matches!(answer, Answer::Tests(_)) {
                    let _ = write!(text, "\n      {}", said(answer));
                }
            }
            text.push_str(&self.caution(answers.iter().map(|(candidate, _)| *candidate)));
            return Err(CargoError::NoTestMatched(text));
        }
        let mut text = if found.len() > 1 {
            format!("ferros test: {} test binaries have {wanted}; pick one:", found.len())
        } else {
            format!("ferros test: cannot tell which test binary has {wanted}; pick one:")
        };
        let listed = || {
            answers
                .iter()
                .filter(|(_, answer)| !matches!(answer, Answer::Tests(tests) if tests.is_empty()))
        };
        for (candidate, answer) in listed() {
            let _ = write!(text, "\n  {}\n      {}", self.command(candidate, true), said(answer));
        }
        text.push_str(&self.caution(listed().map(|(candidate, _)| *candidate)));
        Err(CargoError::Ambiguous(text))
    }

    /// The lines for stderr when `chosen` is the only binary with `tests` for the filter.
    fn notes(&self, chosen: &Executable, tests: &[Test], answers: &[(&Executable, Answer)]) -> String
    {
        let (label, count, wanted) = (self.label(chosen), answers.len(), self.wanted());
        let mut text = format!("note: ferros test: debugging {label}, the only one of {count} test binaries with {wanted}");
        let _ = write!(text, ": {}", names(tests));
        if tests.iter().all(|test| test.ignored) {
            let _ = write!(
                text,
                "\nnote: ferros test: nothing will run, because that is ignored; to run it: {}",
                self.command_for_ignored()
            );
        }
        for (candidate, answer) in answers {
            if !matches!(answer, Answer::Tests(_)) {
                let _ = write!(text, "\nnote: ferros test: {} was {}", self.label(candidate), said(answer));
            }
        }
        text
    }
}

/// What a candidate said, for a message.
fn said(answer: &Answer) -> String
{
    match answer {
        Answer::Tests(tests) => names(tests),
        Answer::OwnHarness => "not asked: it has `harness = false`, so asking would run it".to_owned(),
        Answer::Silent(why) => why.clone(),
    }
}

/// The first [`NAMES`] of `tests`, and how many more there are.
fn names(tests: &[Test]) -> String
{
    let mut text = String::new();
    for (index, test) in tests.iter().take(NAMES).enumerate() {
        let comma = if index == 0 { "" } else { ", " };
        let ignored = if test.ignored { " (ignored)" } else { "" };
        let _ = write!(text, "{comma}{}{ignored}", test.name);
    }
    if let Some(more @ 1..) = tests.len().checked_sub(NAMES) {
        let _ = write!(text, " and {more} more");
    }
    text
}
