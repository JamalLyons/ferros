//! Which test binary `ferros test FILTER` debugs when several were built and the command line
//! names none (#1533).
//!
//! [`start`] asks every candidate that has the libtest harness for its tests ([`ask`]), started
//! as Cargo starts it, and [`decide`] takes the only one with a test for the filter:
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
use super::runner::{self, shell_words};
use super::{Build, CargoError, Executable, OsString, Start, TestTarget, Words};
use crate::launch_options::LaunchOptions;
use crate::platform::EndingSignals;
use crate::slow_start::Reminder;

/// How long a binary may be silent before a line on stderr says what ferros waits for.
const QUIET: std::time::Duration = std::time::Duration::from_secs(2);

/// How many test names a message shows per binary.
const NAMES: usize = 3;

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
    let members = metadata["packages"].as_array().map_or(0, Vec::len);
    let question = Question {
        target,
        words,
        packages: members > 1 || candidates.iter().any(|c| c.package != candidates[0].package),
    };
    let reports = runner::reports(
        cargo,
        build,
        candidates,
        metadata,
        &build.run_all_args(),
        &words.program_args(build),
        || {
            let named = |candidate| Build::Test(question.select(candidate)).run_args(candidate);
            candidates.iter().map(named).collect()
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
                    "note: ferros test: waiting up to {} s for the test binary of `{}` to list its tests",
                    ask::TIME_LIMIT.as_secs(),
                    question.command(candidate, None)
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

/// What the candidates are asked, for the messages.
struct Question<'a>
{
    target: &'a TestTarget,
    words: &'a Words,
    /// A command must name the package: another one can have a target of the same name.
    packages: bool,
}

impl Question<'_>
{
    /// The flags of this command line that go to Cargo, for `candidate`'s package only.
    fn select(&self, candidate: &Executable) -> TestTarget
    {
        let mut package = self.target.package.clone();
        let mut target = TestTarget::default();
        if self.packages {
            package.package = Some(candidate.package.clone());
        } else {
            target.workspace = self.target.workspace;
            target.exclude.clone_from(&self.target.exclude);
        }
        target.package = package;
        target
    }

    /// The `ferros test` command line that debugs `candidate`, with this one's flags for
    /// Cargo. With `first`, also with its filter and arguments, `first` before those.
    fn command(&self, candidate: &Executable, first: Option<&[&str]>) -> String
    {
        let mut target = self.select(candidate);
        for arg in &mut target.package.cargo_arg {
            arg.insert_str(0, "--cargo-arg=");
        }
        let build = Build::Test(target);
        let mut words = vec!["ferros".to_owned()];
        words.extend(build.run_args(candidate).iter().map(|arg| arg.display().to_string()));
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
                let _ = write!(text, "\n  {}", self.command(candidate, None));
                if !matches!(answer, Answer::Tests(_)) {
                    let _ = write!(text, "\n      {}", said(answer));
                }
            }
            return Err(CargoError::NoTestMatched(text));
        }
        let mut text = if found.len() > 1 {
            format!("ferros test: {} test binaries have {wanted}; pick one:", found.len())
        } else {
            format!("ferros test: cannot tell which test binary has {wanted}; pick one:")
        };
        for (candidate, answer) in answers {
            if !matches!(answer, Answer::Tests(tests) if tests.is_empty()) {
                let _ = write!(text, "\n  {}\n      {}", self.command(candidate, Some(&[])), said(answer));
            }
        }
        Err(CargoError::Ambiguous(text))
    }

    /// The lines for stderr when `chosen` is the only binary with `tests` for the filter.
    fn notes(&self, chosen: &Executable, tests: &[Test], answers: &[(&Executable, Answer)]) -> String
    {
        let (command, count, wanted) = (self.command(chosen, None), answers.len(), self.wanted());
        let mut text =
            format!("note: ferros test: debugging `{command}`, the only one of {count} test binaries with {wanted}");
        let _ = write!(text, ": {}", names(tests));
        if tests.iter().all(|test| test.ignored) {
            let _ = write!(
                text,
                "\nnote: ferros test: nothing will run, because that is ignored; to run it: {}",
                self.command(chosen, Some(&["--ignored"]))
            );
        }
        for (candidate, answer) in answers {
            if !matches!(answer, Answer::Tests(_)) {
                let _ = write!(
                    text,
                    "\nnote: ferros test: `{}` was {}",
                    self.command(candidate, None),
                    said(answer)
                );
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
