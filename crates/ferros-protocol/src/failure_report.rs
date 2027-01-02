//! The `failure_report` record: what one run of a test came to, in one bounded JSON line.
//!
//! It is a document of its own and no message of a session: [`Message`](crate::Message) does not
//! read it, and its `kind` is not one of the envelopes' ("JSON Contract v1" in
//! `docs/design/interface-layer.md`, "Failure report").
//!
//! A report says what is known. A value that is not is `null`, absent, or
//! `<unavailable: reason>` as in a [`Variable`](crate::Variable), and never an empty string or a
//! default that reads as an answer.
//!
//! # Size
//!
//! [`FailureReport::to_line`] never writes more than [`MAX_REPORT_TOKENS`] tokens, whatever the
//! values are. [`FailureReport::truncate`] has the limits and the order in which things go.

mod tokens;
mod truncate;

use ferros_core::{ErrorChain, FormattedValue, format_rust_type_names};
use serde::{Deserialize, Serialize};

pub use self::tokens::estimated_tokens;
pub use self::truncate::{MAX_CHAIN_FRAMES, MAX_OUTPUT_TAIL_BYTES, MAX_REPORT_TOKENS};
use crate::PROTOCOL_VERSION;
use crate::agent::{AgentFrame, AgentStop, AgentValue, AgentViewOptions, agent_frame, position};
use crate::async_task::AsyncTaskChains;
use crate::frame::Frame;
use crate::notice::Notice;
use crate::payloads::HiddenFrames;

/// What a test run came to (`outcome`). Only [`Passed`](Self::Passed) means that it passed.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum TestOutcome
{
    /// The test passed. So does a `#[should_panic]` test that panicked as expected.
    Passed,
    /// The test panicked.
    Panicked,
    /// The test failed without a panic: it returned an `Err`.
    ReturnedErr,
    /// The test did not end in the time it had.
    TimedOut,
    /// A signal or a fault ended the test.
    Crashed,
    /// No test has the name, so none ran.
    NoTestMatched,
    /// A value this build does not know, as received ([`open`](crate::open)). Not a pass.
    #[serde(untagged)]
    Unrecognized(String),
}

impl TestOutcome
{
    /// Every outcome this build knows, in contract order.
    pub const ALL: [Self; 6] = [
        Self::Passed,
        Self::Panicked,
        Self::ReturnedErr,
        Self::TimedOut,
        Self::Crashed,
        Self::NoTestMatched,
    ];

    /// Whether the test is known to have passed.
    #[must_use]
    pub const fn is_passed(&self) -> bool
    {
        matches!(self, Self::Passed)
    }
}

/// The `kind` of a [`FailureReport`]. A closed list: another `kind` is another record.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportKind
{
    /// `"failure_report"`.
    #[default]
    FailureReport,
}

/// What one run of a test came to (`failure_report`).
///
/// Make one with [`new`](Self::new) and fill in what is known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct FailureReport
{
    /// Protocol version.
    pub version: u32,
    /// Always `"failure_report"`.
    pub kind: ReportKind,
    /// The test's name; for `no_test_matched`, the filter.
    pub test: String,
    /// What the run came to.
    pub outcome: TestOutcome,
    /// The status the test program exited with. `null` when it did not exit by itself, as after
    /// a signal or a timeout, or when that is not known.
    pub exit_code: Option<i32>,
    /// How long the program ran, in milliseconds; `null` when not measured.
    pub duration_ms: Option<u64>,
    /// How often the test was run. Reserved: nothing sets it yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempts: Option<u32>,
    /// Where the program stopped, for a panic or a crash.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Box<AgentStop>>,
    /// The way of the last error that was passed up with `?`, outwards from the first place that is
    /// proven to have passed on the same one ([`set_error_chain`](Self::set_error_chain)). That need
    /// not be where the error is from: in optimized code every `?` is a chain of its own, and a
    /// `match` starts a new one ([`ErrorChain`]). Empty also when an error was returned without a
    /// `?`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub error_chain: Vec<ErrorPropagation>,
    /// The program's threads, when it was stopped while it hung.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub threads: Vec<BlockedThread>,
    /// The tasks of the program's async runtime, as `tasks --chains` groups them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_chains: Option<AsyncTaskChains>,
    /// The end of what the program wrote ([`set_output`](Self::set_output)); absent when that
    /// was nothing or was not captured. It is the whole output unless `omitted` has `output`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output_tail: String,
    /// Warnings about the report.
    #[serde(default, with = "crate::notice", skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
    /// How much was left out of the lists of this report to keep it small.
    #[serde(default, skip_serializing_if = "Omitted::is_empty")]
    pub omitted: Omitted,
    /// Something is missing or was shortened: here (`omitted`, `omitted_before`, or a text with
    /// `[<n> bytes cut]`), or already when it was recorded (a notice says so). [`truncate`] and
    /// [`to_line`] set it.
    ///
    /// [`truncate`]: Self::truncate
    /// [`to_line`]: Self::to_line
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

/// What was left out of a [`FailureReport`] (`omitted`): a count for each list, absent when it is
/// whole. Frames left out of an error chain are counted where they were
/// ([`ErrorFrame::omitted_before`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct Omitted
{
    /// The start of the output is missing from `output_tail`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub output: bool,
    /// Variables left out of `locals` in `error_chain`, those that were not recorded included
    /// ([`ErrorChain::omitted_locals`]).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub chain_locals: usize,
    /// Entries left out of `threads`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub threads: usize,
    /// Outer frames left out of the threads that are listed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub thread_frames: usize,
    /// Groups left out of `task_chains`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub task_groups: usize,
    /// Tasks whose id is not in `task_chains`, in those groups and in the ones listed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub tasks: usize,
    /// Outer frames left out of `stop`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub stop_frames: usize,
    /// Operands, variables and names left out of `stop`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub stop_values: usize,
    /// Notices left out, of the report and of `stop`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub notices: usize,
}

impl Omitted
{
    /// Whether nothing was left out.
    #[must_use]
    pub fn is_empty(&self) -> bool
    {
        *self == Self::default()
    }
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
fn is_zero(count: &usize) -> bool
{
    *count == 0
}

/// An error on its way up (`error_chain[]`): one value and the functions that passed it on, as far
/// as that is proven. Where a `?` converted the error, the next entry has what it became.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ErrorPropagation
{
    /// The error as text (or `<unavailable: reason>`).
    pub error: String,
    /// Its full type name, when known.
    #[serde(rename = "type", default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// The functions that passed it on, the first one first.
    pub frames: Vec<ErrorFrame>,
    /// The variables of the function in the first frame of the chain, at its `?`. That is where the
    /// error is from only as far as that is proven. On the first entry only, and absent when the
    /// function the recording began in is not shown.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locals: Vec<AgentValue>,
}

impl ErrorPropagation
{
    /// The error `error`, passed on in `frames`.
    #[must_use]
    pub fn new(error: &FormattedValue, frames: Vec<ErrorFrame>) -> Self
    {
        Self {
            error: error.text.clone(),
            type_name: error.type_name.clone(),
            frames,
            locals: Vec::new(),
        }
    }

    /// The entries of a recorded `chain`, and how many of its variables they lack. Frames with the
    /// same error are one entry.
    ///
    /// The engine keeps the last frames of a long chain. Then the first frame here says how many
    /// came before it, and the variables, which are of the function the chain started in, are left
    /// out, because that function is not shown.
    pub(crate) fn from_chain(chain: &ErrorChain, options: &AgentViewOptions) -> (Vec<Self>, usize)
    {
        let mut entries: Vec<Self> = Vec::new();
        let mut last: Option<&FormattedValue> = None;
        for frame in &chain.frames {
            let place = ErrorFrame::new(
                frame.position.function.clone(),
                position(
                    options.base_dir.as_deref(),
                    frame.position.file.as_deref(),
                    frame.position.line,
                ),
            );
            match entries.last_mut() {
                Some(entry) if last == Some(&frame.error) => entry.frames.push(place),
                _ => entries.push(Self::new(&frame.error, vec![place])),
            }
            last = Some(&frame.error);
        }
        let Some(first) = entries.first_mut() else {
            return (entries, chain.omitted_locals);
        };
        if chain.omitted > 0 {
            if let Some(frame) = first.frames.first_mut() {
                frame.omitted_before = chain.omitted;
            }
            return (entries, chain.omitted_locals + chain.locals.len());
        }
        let types: Vec<&str> = chain
            .locals
            .iter()
            .map(|local| local.value.type_name.as_deref().unwrap_or_default())
            .collect();
        first.locals = chain
            .locals
            .iter()
            .zip(format_rust_type_names(&types, None))
            .map(|(local, type_name)| AgentValue {
                name: local.name.clone(),
                value: local.value.text.clone(),
                type_name: Some(type_name).filter(|name| !name.is_empty()),
                h: None,
                address: None,
                scope: None,
            })
            .collect();
        (entries, chain.omitted_locals)
    }
}

/// A function that passed an error on (`error_chain[].frames[]`). One without `function` and `at`
/// is a place that is not known.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct ErrorFrame
{
    /// How many functions between the frame before this one and this one are left out. On the
    /// first frame of the chain: how many came before it, so the error is from further in.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub omitted_before: usize,
    /// The function's name, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub function: Option<String>,
    /// `file:line` of its `?`, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

impl ErrorFrame
{
    /// The place `at` in `function`.
    #[must_use]
    pub const fn new(function: Option<String>, at: Option<String>) -> Self
    {
        Self {
            omitted_before: 0,
            function,
            at,
        }
    }
}

/// A thread of a program that hung (`threads[]`): where it is. What it waits for, or which
/// thread holds a lock, is not known and not guessed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[non_exhaustive]
pub struct BlockedThread
{
    /// The thread's id.
    pub thread_id: u64,
    /// Its name; absent when it has none or it could not be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The program's own frames, innermost first. `null` when its stack could not be read, and
    /// empty when no frame is the program's own.
    pub frames: Option<Vec<AgentFrame>>,
    /// The frames that are not the program's own, by origin.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bt_hidden: Option<HiddenFrames>,
}

impl BlockedThread
{
    /// A thread whose stack is not known. An empty `name` counts as none.
    #[must_use]
    pub fn new(thread_id: u64, name: Option<String>) -> Self
    {
        Self {
            thread_id,
            name: name.filter(|name| !name.is_empty()),
            frames: None,
            bt_hidden: None,
        }
    }

    /// Set the program's own `frames` and the count of the others. Function names stay whole:
    /// threads have no common crate that could be left out of them.
    #[must_use]
    pub fn with_frames(mut self, frames: &[Frame], hidden: HiddenFrames, options: &AgentViewOptions) -> Self
    {
        let base = options.base_dir.as_deref();
        self.frames = Some(frames.iter().map(|frame| agent_frame(frame, None, base)).collect());
        self.bt_hidden = (hidden.total() > 0).then_some(hidden);
        self
    }
}

impl FailureReport
{
    /// A report that says nothing but what the run of `test` came to.
    #[must_use]
    pub fn new(test: impl Into<String>, outcome: TestOutcome) -> Self
    {
        Self {
            version: PROTOCOL_VERSION,
            kind: ReportKind::FailureReport,
            test: test.into(),
            outcome,
            exit_code: None,
            duration_ms: None,
            attempts: None,
            stop: None,
            error_chain: Vec::new(),
            threads: Vec::new(),
            task_chains: None,
            output_tail: String::new(),
            notices: Vec::new(),
            omitted: Omitted::default(),
            truncated: false,
        }
    }

    /// Set `error_chain` from a recorded chain. Frames with the same error are one entry.
    ///
    /// The engine keeps the last frames of a long chain. Then the first frame here says how many
    /// came before it, and the variables, which are of the function the chain started in, are left
    /// out, because that function is not shown.
    ///
    /// Takes the place of a chain that was set before, with its count in `omitted`.
    pub fn set_error_chain(&mut self, chain: &ErrorChain, options: &AgentViewOptions)
    {
        (self.error_chain, self.omitted.chain_locals) = ErrorPropagation::from_chain(chain, options);
    }

    /// Set `output_tail` to the end of `output`: at most [`MAX_OUTPUT_TAIL_BYTES`] of text. A
    /// character is never split, and bytes that are not UTF-8 become U+FFFD. Takes the place of an
    /// output that was set before.
    pub fn set_output(&mut self, output: &[u8])
    {
        // Decode a little more than is kept: the first bytes can be the rest of a character.
        let start = output.len().saturating_sub(MAX_OUTPUT_TAIL_BYTES + 3);
        self.output_tail = String::from_utf8_lossy(output.get(start..).unwrap_or_default()).into_owned();
        self.omitted.output = false;
        self.cap_output();
    }

    /// The report as one compact JSON line, without the trailing newline: a copy is
    /// [truncated](Self::truncate) first, so it is never too long.
    ///
    /// # Panics
    /// Never: every field serializes to JSON.
    #[must_use]
    pub fn to_line(&self) -> String
    {
        let mut report = self.clone();
        report.truncate();
        serde_json::to_string(&report).expect("a report always serializes")
    }
}
