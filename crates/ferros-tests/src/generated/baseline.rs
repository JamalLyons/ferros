//! The recorded results of the generated programs, and what counts as a failure.

use std::fmt::Write as _;
use std::path::PathBuf;
use std::{fs, io};

use super::compare::{Comparison, Counts, Wrong};
use super::compiler_errors;
use super::program::Program;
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

/// What a comparison means.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verdict
{
    /// The check fails when there is one, or a wrong value.
    pub problems: Vec<String>,
    /// The wrong values that are not in `compiler_errors.rs`.
    pub wrong: Vec<Wrong>,
    pub notes: Vec<String>,
}

/// Judge the comparison of the program `current` describes. `current` holds the counts just
/// measured, and `release` is the compiler that built the program (`1.100.1`).
///
/// Any wrong value outside `compiler_errors.rs` is a problem. So is more missing, unavailable
/// or moved than recorded, when the baseline is for this compiler; another one moves other
/// variables, so its counts say nothing about ferros.
#[must_use]
pub fn judge(comparison: &Comparison, current: &Row, release: &str, baseline: &Baseline) -> Verdict
{
    let mut verdict = Verdict::default();
    for wrong in &comparison.wrong {
        match compiler_errors::reason(wrong, current) {
            Some(reason) => verdict.notes.push(format!("expected: {wrong} ({reason})")),
            None => verdict.wrong.push(wrong.clone()),
        }
    }
    if minor_release(release) != baseline.release {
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
            .problems
            .push("the generator changed since the baseline was recorded: just generated-check --bless".to_owned());
        return verdict;
    }
    let (now, then) = (current.counts, recorded.counts);
    for (what, now, then) in [
        ("missing from the list", now.missing, then.missing),
        ("unavailable", now.unavailable, then.unavailable),
        ("stops in another stage", now.moved, then.moved),
    ] {
        if now > then {
            verdict.problems.push(format!("{what}: {now}, recorded {then}"));
        } else if now < then {
            verdict.notes.push(format!(
                "{what}: {now}, better than the recorded {then}; record it with just generated-check --bless"
            ));
        }
    }
    verdict
}

impl Verdict
{
    /// Every reason the check fails, one per line, or `None` when it passes.
    #[must_use]
    pub fn failure(&self) -> Option<String>
    {
        let wrong = self.wrong.iter().map(|wrong| format!("wrong value in {wrong}"));
        let reasons: Vec<String> = wrong.chain(self.problems.iter().cloned()).collect();
        (!reasons.is_empty()).then(|| reasons.join("\n"))
    }
}
