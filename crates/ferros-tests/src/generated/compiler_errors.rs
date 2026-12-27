//! Wrong values that ferros is right to show, because the compiler's debug info says so:
//! `golden/generated/compiler_errors.txt`.
//!
//! One line is one reading, at one stop, of one variable. The file is written by hand.
//! `just generated-check` prints the line of a wrong value it does not know, with a `?` for
//! the kind, and what LLDB shows there. Before adding it, show from the location list and the
//! machine code that the debug info is wrong; a value LLDB reads correctly is a ferros bug.

use std::fs;
use std::path::PathBuf;

use super::baseline::Row;
use super::compare::{Stop, Wrong};
use crate::golden::golden_dir;

/// The kinds of error, by the word the file uses.
const KINDS: &[(&str, &str)] = &[
    (
        "loop",
        "the debug info gives the value from before an unrolled loop, or from an earlier round",
    ),
    (
        "register",
        "the debug info names a register that holds another value at this instruction",
    ),
    (
        "expression",
        "the debug info computes the variable from another value and gets it wrong",
    ),
    (
        "store",
        "the debug info names a stack slot the program has not written yet, or never writes",
    ),
];

/// In place of the shown value: it differs between runs, because it is an address or what the
/// stack held before.
const UNSTABLE: &str = "*";

/// One known wrong reading.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Known
{
    seed: u64,
    /// The optimization levels it occurs at.
    levels: String,
    tag: u32,
    stop: Stop,
    variable: String,
    kind: &'static str,
    /// `None` when it is not the same in every run.
    shown: Option<String>,
}

/// The file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompilerErrors
{
    /// The compiler the errors are in, without its patch version (`1.100`).
    pub release: String,
    pub known: Vec<Known>,
}

impl CompilerErrors
{
    #[must_use]
    pub fn path() -> PathBuf
    {
        golden_dir().join("generated/compiler_errors.txt")
    }

    /// # Errors
    ///
    /// When the file cannot be read, or names the line that is not a known error.
    pub fn load() -> Result<Self, String>
    {
        let path = Self::path();
        let text = fs::read_to_string(&path).map_err(|err| format!("read {}: {err}", path.display()))?;
        Self::parse(&text).map_err(|line| format!("{}: not a known error: {line}", path.display()))
    }

    /// # Errors
    ///
    /// The first line that cannot be parsed.
    pub fn parse(text: &str) -> Result<Self, String>
    {
        let mut lines = text.lines().filter(|line| !line.starts_with('#'));
        let first = lines.next().unwrap_or_default();
        let release = first.strip_prefix("rustc ").ok_or(first)?.to_owned();
        let known = lines
            .map(|line| Known::parse(line).ok_or_else(|| line.to_owned()))
            .collect::<Result<_, _>>()?;
        Ok(Self { release, known })
    }

    /// The errors in the program and level of `row`.
    pub fn of<'a>(&'a self, row: &'a Row) -> impl Iterator<Item = &'a Known>
    {
        self.known
            .iter()
            .filter(|known| known.seed == row.seed && known.levels.contains(&row.level))
    }
}

impl Known
{
    fn parse(line: &str) -> Option<Self>
    {
        // The shown value comes last and may contain spaces.
        let mut words = line.splitn(7, ' ');
        let mut next = || words.next();
        let (seed, levels, tag, stop) = (next()?, next()?, next()?, next()?);
        let (variable, kind, shown) = (next()?, next()?, next()?);
        let (place, hit) = stop.split_once('#')?;
        Some(Self {
            seed: seed.parse().ok()?,
            levels: levels.to_owned(),
            tag: tag.parse().ok()?,
            stop: Stop {
                line: if place == "emit" {
                    None
                } else {
                    Some(place.strip_prefix("line")?.parse().ok()?)
                },
                hit: hit.parse().ok()?,
            },
            variable: variable.to_owned(),
            kind: KINDS.iter().find(|(name, _)| *name == kind)?.0,
            shown: (shown != UNSTABLE).then(|| shown.to_owned()),
        })
    }

    /// Whether `wrong`, a reading of this program at this level, is the known one.
    #[must_use]
    pub fn explains(&self, wrong: &Wrong) -> bool
    {
        self.tag == wrong.tag
            && self.stop == wrong.stop
            && self.variable == wrong.variable
            && wrong.function == format!("generated::f{}", wrong.tag / 10)
            && self.shown.as_ref().is_none_or(|shown| *shown == wrong.shown)
    }

    /// Whether the value differs between runs. It can then also be the true one by chance, so
    /// the error may not show in a run.
    #[must_use]
    pub fn is_unstable(&self) -> bool
    {
        self.shown.is_none()
    }

    #[must_use]
    pub fn reason(&self) -> &'static str
    {
        KINDS
            .iter()
            .find(|(name, _)| *name == self.kind)
            .map_or("", |(_, reason)| reason)
    }

    /// Where it is, for a message that it no longer occurs.
    #[must_use]
    pub fn place(&self) -> String
    {
        format!("{} at {}, tag {}", self.variable, stop_text(self.stop), self.tag)
    }
}

/// The line that would make `wrong` a known error, without its kind.
#[must_use]
pub fn line_for(wrong: &Wrong, row: &Row) -> String
{
    format!(
        "{} {} {} {} {} ? {}",
        row.seed,
        row.level,
        wrong.tag,
        stop_text(wrong.stop),
        wrong.variable,
        wrong.shown
    )
}

fn stop_text(stop: Stop) -> String
{
    match stop.line {
        Some(line) => format!("line{line}#{}", stop.hit),
        None => format!("emit#{}", stop.hit),
    }
}
