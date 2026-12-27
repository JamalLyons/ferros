//! What `ferros` read at every stop of a generated program, against the truth.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::Value;

use super::program::{Program, Stage};
use crate::script::{Line, program_stdout, shorten};

/// What one `emit` call printed: its tag, and the `Debug` text of each variable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record
{
    pub tag: u32,
    pub values: BTreeMap<String, String>,
}

/// The records in the output of a generated program, in the order of the calls.
///
/// # Errors
///
/// When a line that starts with `@` is not `@<tag> <name>=<value> ; ...`.
pub fn records(output: &str) -> Result<Vec<Record>, String>
{
    output
        .lines()
        .filter_map(|line| line.strip_prefix('@'))
        .map(|line| {
            let parse = || {
                let (tag, rest) = line.split_once(' ')?;
                let values = rest
                    .split(" ; ")
                    .map(|part| part.split_once('=').map(|(name, value)| (name.to_owned(), value.to_owned())))
                    .collect::<Option<_>>()?;
                Some(Record {
                    tag: tag.parse().ok()?,
                    values,
                })
            };
            parse().ok_or_else(|| format!("not a line of a generated program: @{line}"))
        })
        .collect()
}

/// How many variables `ferros` read, over every stop of a run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts
{
    /// Shown with a value.
    pub read: u32,
    /// Listed as unavailable, with a reason.
    pub unavailable: u32,
    /// Not listed at all.
    pub missing: u32,
    /// Stops on the line of another stage than the program is in. The optimizer moved
    /// code across a call, so there is nothing to compare with.
    pub moved: u32,
}

/// A value `ferros` showed that the variable does not have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Wrong
{
    pub function: String,
    pub tag: u32,
    pub variable: String,
    pub shown: String,
    pub truth: String,
    pub stop: Stop,
}

/// The stop a value was read at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stop
{
    /// The line of a stage, read in the innermost frame, or `None` for the breakpoint on
    /// `emit`, read in its caller.
    pub line: Option<u32>,
    /// How often that breakpoint had stopped the program, this stop included.
    pub hit: u32,
}

impl fmt::Display for Wrong
{
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result
    {
        let Self {
            function,
            tag,
            variable,
            shown,
            truth,
            stop,
        } = self;
        write!(f, "{function}, tag {tag}, ")?;
        match stop.line {
            Some(line) => write!(f, "at line {line}")?,
            None => f.write_str("at its call of emit")?,
        }
        write!(f, ": {variable} is {truth}, ferros shows {shown}")
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Comparison
{
    pub counts: Counts,
    pub wrong: Vec<Wrong>,
}

/// The commands that stop at every `emit` call and at every line that formats its text, and
/// read the innermost frame and its caller each time.
#[must_use]
pub fn commands(program: &Program, truth: &[Record]) -> Vec<String>
{
    let mut commands = vec!["break generated::emit".to_owned()];
    commands.extend(
        program
            .stages
            .iter()
            .map(|stage| format!("break generated.rs:{}", stage.line)),
    );
    // An optimized line can have several addresses. `compare` fails when the program has not
    // ended by the last of these; what is left over after its end is skipped.
    for _ in 0..truth.len() * 4 + 20 {
        commands.extend(["continue", "locals", "up", "locals"].map(str::to_owned));
    }
    commands
}

/// Compare the output of [`commands`] with `truth`, the records of the build that prints
/// every variable.
///
/// # Errors
///
/// When the run is not one to draw conclusions from: a breakpoint did not resolve, a command
/// failed, the program did not run to its end with a stop in every `emit` call, or it printed
/// other values than the truth build.
pub fn compare(lines: &[Line], program: &Program, truth: &[Record]) -> Result<Comparison, String>
{
    check_output(&program_stdout(lines), program, truth)?;
    let mut comparison = Comparison::default();
    // The stage of each line breakpoint, and how often it stopped the program.
    let mut breakpoints: BTreeMap<u64, (&Stage, u32)> = BTreeMap::new();
    let mut stages = program.stages.iter();
    let mut emit = None;
    // The stop the next `locals` belongs to, and what the variables hold there.
    let mut reading: Option<(Stop, &Record)> = None;
    let mut function = String::new();
    // `emit` calls entered so far; the next one prints `truth[entered]`.
    let mut entered = 0;
    let mut in_emit = false;
    let mut exit_code = None;
    for line in lines {
        if let Some((code, message)) = line.error() {
            // Commands after the program's end are skipped with an error.
            if exit_code.is_none() {
                return Err(format!("{}: {code}: {message}", line.value["command"]));
            }
        } else if let Some(breakpoint) = line.response("break") {
            let id = breakpoint["id"].as_u64().ok_or("a breakpoint without an id")?;
            if emit.is_none() {
                emit = Some(id);
            } else {
                breakpoints.insert(id, (stages.next().ok_or("more breakpoints than stages")?, 0));
            }
        } else if let Some(stop) = line.stop() {
            reading = None;
            let id = stop["breakpoint_id"].as_u64();
            function = name(&stop["location"]);
            if stop["reason"] == "exited" {
                exit_code = Some(stop["exit_code"].clone());
            } else if stop["reason"] != "breakpoint" {
                return Err(format!("an unexpected stop: {stop}"));
            } else if id == emit {
                entered += 1;
            } else if let Some((stage, hits)) = id.and_then(|id| breakpoints.get_mut(&id)) {
                *hits += 1;
                match truth.get(entered) {
                    Some(record) if record.tag == stage.tag => {
                        let stop = Stop {
                            line: Some(stage.line),
                            hit: *hits,
                        };
                        reading = Some((stop, record));
                    }
                    _ => comparison.counts.moved += 1,
                }
            }
            in_emit = id == emit && exit_code.is_none();
        } else if let Some(selected) = line.response("up") {
            function = name(&selected["frame"]);
            reading = entered.checked_sub(1).filter(|_| in_emit).and_then(|call| {
                let hit = u32::try_from(entered).ok()?;
                Some((Stop { line: None, hit }, truth.get(call)?))
            });
        } else if let Some(locals) = line.response("locals")
            && let Some((stop, record)) = reading.take()
        {
            let variables = locals["variables"].as_array().map_or(&[][..], Vec::as_slice);
            compare_frame(&mut comparison, variables, record, &function, stop);
        }
    }
    match exit_code {
        Some(code) if code == 0 => {}
        Some(code) => return Err(format!("the program exited with status {code}")),
        None => return Err("the program had not ended after the last command".to_owned()),
    }
    if entered != truth.len() {
        return Err(format!(
            "ferros stopped in {entered} calls of emit; the program made {}",
            truth.len()
        ));
    }
    Ok(comparison)
}

/// The function of a stop's location or of a frame.
fn name(place: &Value) -> String
{
    place["function"].as_str().unwrap_or_default().to_owned()
}

/// The program printed what the truth build did, apart from the hidden variables. A difference
/// is a miscompiled program or a broken generator, not something ferros read.
fn check_output(output: &str, program: &Program, truth: &[Record]) -> Result<(), String>
{
    let printed = records(output)?;
    if printed.len() != truth.len() {
        return Err(format!(
            "the program printed {} lines, the truth build {}",
            printed.len(),
            truth.len()
        ));
    }
    for (printed, truth) in printed.iter().zip(truth) {
        let stage = program.stages.iter().find(|stage| stage.tag == truth.tag);
        let hidden = stage.map_or(&[][..], |stage| &stage.hidden);
        let mut expected = truth.clone();
        expected.values.retain(|name, _| !hidden.contains(name));
        if *printed != expected {
            return Err(format!("the program printed {printed:?}, the truth build {expected:?}"));
        }
    }
    Ok(())
}

fn compare_frame(comparison: &mut Comparison, variables: &[Value], record: &Record, function: &str, stop: Stop)
{
    for (name, truth) in &record.values {
        let mut entries = variables
            .iter()
            .filter(|variable| variable["name"] == name.as_str())
            .peekable();
        if entries.peek().is_none() {
            comparison.counts.missing += 1;
            continue;
        }
        let mut read = false;
        for entry in entries.filter(|entry| entry["available"] == true) {
            read = true;
            let shown = entry["value"].as_str().unwrap_or_default();
            if !same_value(shown, truth) {
                comparison.wrong.push(Wrong {
                    function: function.to_owned(),
                    tag: record.tag,
                    variable: name.clone(),
                    shown: shorten(shown),
                    truth: truth.clone(),
                    stop,
                });
            }
        }
        if read {
            comparison.counts.read += 1;
        } else {
            comparison.counts.unavailable += 1;
        }
    }
}

/// Whether `shown`, as `ferros` prints a value, is `truth`, the `Debug` text of the same
/// value. They differ in the path before a struct's name and in the length and capacity
/// after a vector.
fn same_value(shown: &str, truth: &str) -> bool
{
    let shown = shown.replace("generated::", "");
    if shown == truth {
        return true;
    }
    let Some((elements, sizes)) = shown.rsplit_once(" (len: ") else {
        return false;
    };
    let length = sizes.split(',').next().and_then(|length| length.parse::<usize>().ok());
    let items = truth.trim_matches(['[', ']']);
    let expected = if items.is_empty() { 0 } else { items.split(", ").count() };
    elements == truth && truth.starts_with('[') && length == Some(expected)
}
