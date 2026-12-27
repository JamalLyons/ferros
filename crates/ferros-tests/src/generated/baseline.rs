//! The recorded results of the generated programs, and what counts as a failure.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{fs, io};

use super::compare::{Comparison, Counts, Wrong};
use super::compiler_errors::CompilerErrors;
use super::program::{FUNCTIONS, Program};
use crate::golden::golden_dir;

/// One recorded result: a program at one optimization level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row
{
    pub seed: u64,
    pub functions: u32,
    /// [`fingerprint`] of the source the counts were recorded with.
    pub source: String,
    pub level: String,
    pub counts: Counts,
}

/// `golden/generated/baseline.txt`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Baseline
{
    /// The compiler the counts are for, without its patch version (`1.100`).
    pub release: String,
    pub rows: Vec<Row>,
}

const HEADER: &str = "# What ferros reads in the generated programs (crates/ferros-tests/README.md, \"Generated \
                      programs\").\n# `just generated-check --bless` rewrites this file.\n";

impl Baseline
{
    #[must_use]
    pub fn path() -> PathBuf
    {
        golden_dir().join("generated/baseline.txt")
    }

    /// # Errors
    ///
    /// When the file cannot be read or parsed.
    pub fn load() -> Result<Self, String>
    {
        let path = Self::path();
        let text = fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
        Self::parse(&text).ok_or_else(|| format!("{} is not a baseline", path.display()))
    }

    fn parse(text: &str) -> Option<Self>
    {
        let mut lines = text.lines().filter(|line| !line.starts_with('#'));
        let release = lines.next()?.strip_prefix("rustc ")?.to_owned();
        lines.next()?;
        let rows = lines
            .map(|line| {
                let words: Vec<&str> = line.split_whitespace().collect();
                let [seed, functions, source, level, read, unavailable, missing, moved] = words[..] else {
                    return None;
                };
                Some(Row {
                    seed: seed.parse().ok()?,
                    functions: functions.parse().ok()?,
                    source: source.to_owned(),
                    level: level.to_owned(),
                    counts: Counts {
                        read: read.parse().ok()?,
                        unavailable: unavailable.parse().ok()?,
                        missing: missing.parse().ok()?,
                        moved: moved.parse().ok()?,
                    },
                })
            })
            .collect::<Option<_>>()?;
        Some(Self { release, rows })
    }

    fn render(&self) -> String
    {
        let mut text = format!(
            "{HEADER}rustc {}\nseed functions source           level read unavailable missing moved\n",
            self.release
        );
        for row in &self.rows {
            let counts = row.counts;
            let _ = writeln!(
                text,
                "{:<4} {:<9} {:<16} {:<5} {:>4} {:>11} {:>7} {:>5}",
                row.seed,
                row.functions,
                row.source,
                row.level,
                counts.read,
                counts.unavailable,
                counts.missing,
                counts.moved
            );
        }
        text
    }

    /// # Errors
    ///
    /// When the file cannot be written.
    pub fn save(&self) -> io::Result<()>
    {
        fs::write(Self::path(), self.render())
    }

    /// The row for `seed` and `level`.
    #[must_use]
    pub fn row(&self, seed: u64, level: &str) -> Option<&Row>
    {
        self.rows.iter().find(|row| row.seed == seed && row.level == level)
    }
}

/// `1.100` for `1.100.1` or `1.100.0-beta.2`.
#[must_use]
pub fn minor_release(release: &str) -> &str
{
    let end = release.match_indices('.').nth(1).map_or(release.len(), |(at, _)| at);
    release.get(..end).unwrap_or(release)
}

/// FNV-1a of the program's source, as 16 hex digits.
#[must_use]
pub fn fingerprint(program: &Program) -> String
{
    let hash = program.source.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// What a comparison means. Anything but a note fails the check.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verdict
{
    /// The wrong values that are not known compiler errors.
    pub wrong: Vec<Wrong>,
    /// Known compiler errors with a stable value that did not occur. Left in the file, they
    /// would excuse a later bug that shows the same value.
    pub unused: Vec<String>,
    /// Differences from the recorded counts. Only these can be recorded with `--bless`.
    pub counts: Vec<String>,
    pub notes: Vec<String>,
}

/// Judge the comparison of the program `current` describes. `current` holds the counts just
/// measured, and `release` is the compiler that built the program (`1.100.1`).
///
/// A wrong value fails unless it is a known error of this compiler, and so does a known error
/// that does not occur, unless its value is a random one. When the baseline is for this compiler, so do fewer readings than
/// recorded, fewer values, and more variables missing, unavailable or moved. Another compiler
/// moves other variables: its counts say nothing about ferros, and its errors are its own.
#[must_use]
pub fn judge(comparison: &Comparison, current: &Row, release: &str, baseline: &Baseline, errors: &CompilerErrors)
-> Verdict
{
    let mut verdict = Verdict::default();
    let release = minor_release(release);
    judge_values(&mut verdict, comparison, current, release, errors);
    if release != baseline.release {
        verdict.notes.push(format!(
            "counts not compared: rustc {release} built the program, the baseline is for {}",
            baseline.release
        ));
        return verdict;
    }
    let Some(recorded) = baseline.row(current.seed, &current.level) else {
        verdict
            .notes
            .push("counts not compared: this program is not in the baseline".to_owned());
        return verdict;
    };
    if (recorded.functions, &recorded.source) != (current.functions, &current.source) {
        verdict
            .counts
            .push("the generator changed since the baseline was recorded: just generated-check --bless".to_owned());
        return verdict;
    }
    judge_counts(&mut verdict, current.counts, recorded.counts);
    verdict
}

fn judge_values(verdict: &mut Verdict, comparison: &Comparison, current: &Row, release: &str, errors: &CompilerErrors)
{
    // The file is for the recorded programs, which all have this many functions.
    let known: Vec<_> = if current.functions == FUNCTIONS {
        errors.of(current).collect()
    } else {
        Vec::new()
    };
    let applies = release == errors.release;
    for wrong in &comparison.wrong {
        match known.iter().find(|known| applies && known.explains(wrong)) {
            Some(known) => verdict.notes.push(format!("expected: {wrong} ({})", known.reason())),
            None => verdict.wrong.push(wrong.clone()),
        }
    }
    let unused = known
        .iter()
        .filter(|known| !comparison.wrong.iter().any(|wrong| known.explains(wrong)));
    if applies {
        for known in unused {
            if known.is_unstable() {
                verdict.notes.push(format!(
                    "a known compiler error did not show in this run: {}; its value differs between runs and can be right \
                     by chance",
                    known.place()
                ));
            } else {
                verdict.unused.push(known.place());
            }
        }
    } else if !known.is_empty() {
        verdict.notes.push(format!(
            "{} of the {} known compiler errors of rustc {} do not occur with {release}; the others count as wrong here",
            unused.count(),
            known.len(),
            errors.release
        ));
    }
}

fn judge_counts(verdict: &mut Verdict, now: Counts, then: Counts)
{
    // A breakpoint that no longer stops takes all its readings with it.
    let total = |counts: Counts| counts.read + counts.unavailable + counts.missing;
    for (what, now, then) in [("readings", total(now), total(then)), ("values read", now.read, then.read)] {
        if now < then {
            verdict.counts.push(format!("{what}: {now}, fewer than the recorded {then}"));
        }
    }
    let mut better = Vec::new();
    for (what, now, then) in [
        ("missing from the list", now.missing, then.missing),
        ("unavailable", now.unavailable, then.unavailable),
        ("stops in another stage", now.moved, then.moved),
    ] {
        if now > then {
            verdict.counts.push(format!("{what}: {now}, recorded {then}"));
        } else if now < then {
            better.push(format!("{what}: {now}, recorded {then}"));
        }
    }
    // Fewer unavailable variables are only good news when nothing else was lost.
    if verdict.counts.is_empty() && !better.is_empty() {
        verdict.notes.push(format!(
            "better than recorded ({}): just generated-check --bless",
            better.join("; ")
        ));
    }
}

impl Verdict
{
    /// Every reason the check fails, one per line, or `None` when it passes.
    #[must_use]
    pub fn failure(&self) -> Option<String>
    {
        let wrong = self.wrong.iter().map(|wrong| format!("wrong value in {wrong}"));
        let reasons: Vec<String> = wrong.chain(self.unused_lines()).chain(self.counts.iter().cloned()).collect();
        (!reasons.is_empty()).then(|| reasons.join("\n"))
    }

    /// A line for each entry of `unused`.
    pub fn unused_lines(&self) -> impl Iterator<Item = String>
    {
        self.unused
            .iter()
            .map(|place| format!("a known compiler error no longer occurs, remove it from compiler_errors.txt: {place}"))
    }
}
