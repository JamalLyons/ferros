//! Judging a breakpoint hit: hit conditions, value conditions and logpoints.
//!
//! A breakpoint stop at an address is judged against every enabled logical breakpoint
//! with a site there, in id order, while the process is stopped inside
//! [`Session::wait`]:
//!
//! 1. Its [`HitCondition`] is checked against the hit count the hit makes (every trap
//!    counts, whatever the conditions decide). A hit that fails it is passed over.
//! 2. Its [`ValueCondition`], if any, is evaluated in the frame the site's position
//!    names (the inlined frame of a site in inlined code). A comparison that is false
//!    passes the hit over. One that cannot be evaluated (an optimized-out variable, an
//!    unsupported type) stops the program, and [`BreakpointHit::condition_error`] says why,
//!    as lldb does.
//! 3. A breakpoint with a [`LogMessage`] renders it, queues it for
//!    [`Session::take_logpoint_messages`], and does not stop. Any other breakpoint stops.
//!
//! When no breakpoint at the address stops, the hit is swallowed: hits are counted and
//! execution resumes without the caller seeing a stop (see `stepping.rs`,
//! `finish_breakpoint_condition`, and `line_stepping.rs`).

use std::collections::HashSet;

#[cfg(doc)]
use super::breakpoints::HitCondition;
use super::breakpoints::LogicalBreakpointId;
use super::error_returns::ErrorVerdict;
use super::{Session, SessionState, frames};
use crate::backend::StopEvent;
use crate::error::{DebuggerError, Result};
use crate::types::{Address, ThreadId};
use crate::values::condition::LogPiece;
use crate::values::format::FormatOptions;
use crate::values::{LogMessage, Path, PathError, ValueCondition, Variable};

/// Most logpoint messages kept for [`Session::take_logpoint_messages`]; later ones are
/// counted in [`LogpointMessage::dropped_before`] of the next one kept.
const MAX_QUEUED_LOGS: usize = 4096;

/// Most distinct values tracked per `{path}` series in a `collect` logpoint.
pub const MAX_COLLECT_DISTINCT: usize = 32;

/// Most consecutive-value runs kept per `{path}` series in a `collect` logpoint.
pub const MAX_COLLECT_RUNS: usize = 32;

/// Most `where`-matching hit samples kept per `collect` logpoint report.
pub const MAX_COLLECT_SAMPLES: usize = 32;

/// Frames read to find the frame a site's position names (its inline chain).
const CONDITION_FRAMES: usize = 16;

/// A logpoint's rendered message for one hit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogpointMessage
{
    /// The logical breakpoint that logged it.
    pub id: LogicalBreakpointId,
    /// The thread that hit it.
    pub thread: ThreadId,
    /// The message with each `{path}` replaced by the value's text, or by
    /// `<error: ...>` when the path cannot be evaluated.
    pub text: String,
    /// Messages dropped just before this one because the queue was full.
    pub dropped_before: u64,
}

/// How a logpoint aggregates hits instead of streaming one [`LogpointMessage`] per hit.
///
/// Each `{path}` in the breakpoint's [`LogMessage`] keeps a run-length series with first
/// and last values (distinct values capped at [`MAX_COLLECT_DISTINCT`]), plus an optional
/// `where` filter that records matching hit samples. The aggregated [`LogpointReport`] is
/// flushed at the next stop or exit.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LogCollect
{
    /// Optional value condition for recording matching hit samples alongside the summary.
    pub where_condition: Option<ValueCondition>,
}

/// One run of consecutive identical values in a [`LogSeries`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRun
{
    /// The rendered value.
    pub value: String,
    /// Consecutive hits with this value.
    pub count: u64,
}

/// Aggregated values for one `{path}` hole in a collected logpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSeries
{
    /// The path expression as written.
    pub path: String,
    /// The value on the first hit.
    pub first: String,
    /// The value on the most recent hit.
    pub last: String,
    /// Distinct values observed, capped at [`MAX_COLLECT_DISTINCT`] (`distinct_capped` is
    /// `true` when more were seen).
    pub distinct: usize,
    /// `true` when more than [`MAX_COLLECT_DISTINCT`] distinct values were observed.
    pub distinct_capped: bool,
    /// Run-length encoded values when the run list stayed within [`MAX_COLLECT_RUNS`];
    /// empty when the series changed too often to list compactly.
    pub runs: Vec<LogRun>,
}

/// One hit recorded by a collected logpoint's `where` filter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogSample
{
    /// 1-based hit index within this report.
    pub hit: u64,
    /// The thread that hit it.
    pub thread: ThreadId,
    /// The rendered log message at this hit.
    pub text: String,
}

/// Aggregated summary of a `collect` logpoint, flushed at the next stop or exit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogpointReport
{
    /// The logical breakpoint that collected it.
    pub id: LogicalBreakpointId,
    /// Total hits aggregated since the previous stop (or launch).
    pub hits: u64,
    /// Per-`{path}` aggregated series, in template order.
    pub series: Vec<LogSeries>,
    /// Hits matching the optional `where` condition (capped at [`MAX_COLLECT_SAMPLES`]).
    pub samples: Vec<LogSample>,
    /// Matching `where` hits omitted because the sample list reached [`MAX_COLLECT_SAMPLES`].
    pub samples_dropped: u64,
}

#[derive(Debug, Clone)]
struct SeriesAccumulator
{
    path: String,
    first: Option<String>,
    last: String,
    distinct: HashSet<String>,
    distinct_capped: bool,
    runs: Vec<LogRun>,
    runs_capped: bool,
}

impl SeriesAccumulator
{
    fn new(path: String) -> Self
    {
        Self {
            path,
            first: None,
            last: String::new(),
            distinct: HashSet::new(),
            distinct_capped: false,
            runs: Vec::new(),
            runs_capped: false,
        }
    }

    fn record(&mut self, value: String)
    {
        if self.first.is_none() {
            self.first = Some(value.clone());
        }
        self.last = value.clone();
        if !self.distinct_capped && !self.distinct.contains(&value) {
            if self.distinct.len() < MAX_COLLECT_DISTINCT {
                self.distinct.insert(value.clone());
            } else {
                self.distinct_capped = true;
            }
        }
        if !self.runs_capped {
            if let Some(last_run) = self.runs.last_mut()
                && last_run.value == value
            {
                last_run.count = last_run.count.saturating_add(1);
            } else if self.runs.len() < MAX_COLLECT_RUNS {
                self.runs.push(LogRun { value, count: 1 });
            } else {
                self.runs_capped = true;
                self.runs.clear();
            }
        }
    }

    fn finish(self) -> LogSeries
    {
        LogSeries {
            path: self.path,
            first: self.first.unwrap_or_default(),
            last: self.last,
            distinct: self.distinct.len(),
            distinct_capped: self.distinct_capped,
            runs: if self.runs_capped { Vec::new() } else { self.runs },
        }
    }
}

/// In-flight aggregator for one `collect` logpoint between stops.
#[derive(Debug, Default)]
pub(super) struct LogCollector
{
    hits: u64,
    series: Vec<SeriesAccumulator>,
    samples: Vec<LogSample>,
    samples_dropped: u64,
}

impl LogCollector
{
    fn record(&mut self, thread: ThreadId, values: &[(String, String)], sample_text: Option<String>)
    {
        self.hits = self.hits.saturating_add(1);
        if self.series.is_empty() && !values.is_empty() {
            for (path, _) in values {
                if !self.series.iter().any(|existing| existing.path == *path) {
                    self.series.push(SeriesAccumulator::new(path.clone()));
                }
            }
        }
        for (path, value) in values {
            if let Some(acc) = self.series.iter_mut().find(|existing| existing.path == *path) {
                acc.record(value.clone());
            }
        }
        if let Some(text) = sample_text {
            if self.samples.len() < MAX_COLLECT_SAMPLES {
                self.samples.push(LogSample {
                    hit: self.hits,
                    thread,
                    text,
                });
            } else {
                self.samples_dropped = self.samples_dropped.saturating_add(1);
            }
        }
    }

    fn finish(self, id: LogicalBreakpointId) -> LogpointReport
    {
        LogpointReport {
            id,
            hits: self.hits,
            series: self.series.into_iter().map(SeriesAccumulator::finish).collect(),
            samples: self.samples,
            samples_dropped: self.samples_dropped,
        }
    }
}

/// The breakpoint a stop was judged to belong to, kept for [`Session::breakpoint_hit`].
#[derive(Debug, Clone)]
pub(super) struct Judged
{
    generation: u64,
    thread: ThreadId,
    address: Address,
    id: LogicalBreakpointId,
    error: Option<String>,
}

/// What one logical breakpoint decided for a hit.
enum Verdict
{
    Pass,
    Stop(Option<String>),
    Log(String),
    Collect
    {
        values: Vec<(String, String)>,
        sample: Option<String>,
    },
}

impl Session
{
    /// Whether any enabled logical breakpoint can let a hit pass without stopping.
    pub(super) fn has_conditional_breakpoints(&self) -> bool
    {
        self.logical.iter().any(|breakpoint| {
            breakpoint.enabled
                && (breakpoint.hit_condition.is_some() || breakpoint.condition.is_some() || breakpoint.log_message.is_some())
        })
    }

    /// Judge a breakpoint stop of `thread` at `address` (already mapped with
    /// `Arch::pc_after_trap`) against every enabled logical breakpoint there (see the
    /// module docs).
    ///
    /// Returns `true` when the stop is swallowed: it is not a panic trap, at least one
    /// enabled logical breakpoint or a trap of `catch err` is at `address`, and none of them
    /// stops. Swallowed hits are counted here because `handle_stop` will not run; other hits
    /// are counted by `handle_stop`, and the breakpoint that stopped is kept for
    /// [`Session::breakpoint_hit`].
    pub(super) fn swallow_breakpoint_hit(&mut self, thread: ThreadId, address: Address) -> bool
    {
        // A queued stop judged when a step started and then deferred comes back through
        // `wait` at the same `stop_generation`: keep the earlier stop verdict without
        // re-evaluating conditions or logging a co-located logpoint twice.
        if self.judged_hit(thread, address).0.is_some() {
            return false;
        }
        // The same for one that does not stop, until the thread has left the breakpoint.
        if self.arrivals.is_counted(thread, address) {
            return true;
        }
        // The same for an error that is stopped at, once the breakpoints there have had their say.
        if self.is_counted_error_stop(thread, address) {
            return false;
        }
        if self.panic_trap_enabled_at(address) {
            return false;
        }
        // The user's breakpoints at the same address still judge, log and count the hit.
        let error = self.judge_error_hit(thread, address);
        let candidates: Vec<usize> = (0..self.logical.len())
            .filter(|&index| self.logical[index].enabled && self.logical[index].site_at(address).is_some())
            .collect();
        if candidates.is_empty() {
            let passed = error == Some(ErrorVerdict::Pass);
            if passed {
                self.arrivals.count(thread, address);
            }
            return passed;
        }
        let mut stopped = None;
        for index in candidates {
            match self.verdict(index, thread, address) {
                Verdict::Pass => {}
                Verdict::Log(text) => self.queue_log(self.logical[index].id, thread, text),
                Verdict::Collect { values, sample } => {
                    self.record_collect(self.logical[index].id, thread, &values, sample);
                }
                Verdict::Stop(error) => {
                    if stopped.is_none() {
                        stopped = Some((self.logical[index].id, error));
                    }
                }
            }
        }
        if let Some((id, error)) = stopped {
            self.judged = Some(Judged {
                generation: self.stop_generation,
                thread,
                address,
                id,
                error,
            });
            return false;
        }
        self.breakpoints.record_hit(address);
        self.record_logical_hit(address);
        if error == Some(ErrorVerdict::Stop) {
            self.note_error_stop_counted(thread, address);
            return false;
        }
        self.arrivals.count(thread, address);
        true
    }

    /// Judge a queued breakpoint stop when starting or continuing a step: if it is purely
    /// an internal image-load hook or a conditional breakpoint / logpoint whose conditions
    /// do not stop, consume it (counting the hit and queueing any logpoint message) and
    /// return `Ok(true)` so the step proceeds instead of deferring a stop that `wait`
    /// would auto-resume without a step plan (#926).
    ///
    /// The thread stays suspended at the trap address until a later continue or step lets
    /// it run, which steps it over the trap via `start_continue` / `step_thread`.
    pub(super) fn swallow_queued_breakpoint(&mut self, event: &StopEvent) -> Result<bool>
    {
        let StopEvent::Breakpoint { thread, pc } = *event else {
            return Ok(false);
        };
        let address = self.arch()?.pc_after_trap(pc);
        if self
            .handler_return
            .as_ref()
            .is_some_and(|pending| pending.matches(thread, address))
        {
            return Ok(false);
        }
        if self.swallow_image_load_hit(thread, address) || self.swallow_breakpoint_hit(thread, address) {
            tracing::debug!(
                thread = thread.raw(),
                %address,
                "swallowed a queued breakpoint stop instead of deferring a step"
            );
            if !self.threads.contains(&thread) {
                let threads = self.backend.threads()?;
                self.update_threads(threads);
            }
            return Ok(true);
        }
        Ok(false)
    }

    /// The breakpoint the judgement of the last stop chose, and why its condition could
    /// not be evaluated, when the last stop was judged at `address` on `thread`.
    pub(super) fn judged_hit(&self, thread: ThreadId, address: Address) -> (Option<LogicalBreakpointId>, Option<String>)
    {
        match &self.judged {
            Some(judged)
                if judged.generation == self.stop_generation && judged.thread == thread && judged.address == address =>
            {
                (Some(judged.id), judged.error.clone())
            }
            _ => (None, None),
        }
    }

    /// Rendered logpoint messages queued since the last call, oldest first. Logpoint hits
    /// do not stop the program, so a front end takes these while it waits.
    pub fn take_logpoint_messages(&mut self) -> Vec<LogpointMessage>
    {
        self.dropped_logs = 0;
        std::mem::take(&mut self.logpoint_messages)
    }

    /// Aggregated `collect` logpoint reports flushed at the last stop or exit, in
    /// breakpoint id order.
    pub fn take_logpoint_reports(&mut self) -> Vec<LogpointReport>
    {
        std::mem::take(&mut self.logpoint_reports)
    }

    /// Flush every non-empty `collect` logpoint aggregator into [`Self::take_logpoint_reports`].
    pub(super) fn flush_logpoint_reports(&mut self)
    {
        let collectors = std::mem::take(&mut self.logpoint_collectors);
        for (id, collector) in collectors {
            if collector.hits > 0 {
                self.logpoint_reports.push(collector.finish(id));
            }
        }
    }

    /// Set or clear the [`ValueCondition`] of an existing logical breakpoint. Its hit
    /// count is kept.
    ///
    /// # Errors
    ///
    /// [`DebuggerError::NotStopped`] while running, or
    /// [`DebuggerError::BreakpointIdNotFound`] for an unknown id.
    pub fn set_breakpoint_condition(&mut self, id: LogicalBreakpointId, condition: Option<ValueCondition>) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        self.logical[index].condition = condition;
        Ok(())
    }

    /// Make an existing logical breakpoint a logpoint that prints `message` and does not
    /// stop, or with `None`, a breakpoint that stops again (clearing any `collect` mode).
    ///
    /// # Errors
    ///
    /// As for [`Self::set_breakpoint_condition`].
    pub fn set_breakpoint_log_message(&mut self, id: LogicalBreakpointId, message: Option<LogMessage>) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        if message.is_none() {
            self.logical[index].log_collect = None;
            self.logpoint_collectors.remove(&id);
        }
        self.logical[index].log_message = message;
        Ok(())
    }

    /// Enable or clear `collect` aggregation on an existing logpoint.
    ///
    /// # Errors
    ///
    /// As for [`Self::set_breakpoint_condition`], or [`DebuggerError::InvalidArgument`]
    /// when `collect` is `Some` on a breakpoint with no log message.
    pub fn set_breakpoint_log_collect(&mut self, id: LogicalBreakpointId, collect: Option<LogCollect>) -> Result<()>
    {
        self.require_not_running()?;
        let index = self.logical_index(id)?;
        if collect.is_some() && self.logical[index].log_message.is_none() {
            return Err(DebuggerError::InvalidArgument("'collect' requires a log message".to_owned()));
        }
        self.logical[index].log_collect = collect;
        self.logpoint_collectors.remove(&id);
        Ok(())
    }

    fn verdict(&mut self, index: usize, thread: ThreadId, address: Address) -> Verdict
    {
        let breakpoint = &self.logical[index];
        let next_count = breakpoint.hit_count.saturating_add(1);
        if breakpoint
            .hit_condition
            .is_some_and(|condition| !condition.matches(next_count))
        {
            return Verdict::Pass;
        }
        let condition = breakpoint.condition.clone();
        let message = breakpoint.log_message.clone();
        let collect = breakpoint.log_collect.clone();
        let position = breakpoint.site_at(address).map(|site| site.position.clone());
        if condition.is_none() && message.is_none() {
            return Verdict::Stop(None);
        }
        self.with_stopped_process(|session| {
            let frame = position.map_or(0, |position| session.frame_for(thread, &position));
            if let Some(condition) = &condition {
                match session.condition_holds(thread, frame, condition) {
                    Ok(true) => {}
                    Ok(false) => return Verdict::Pass,
                    Err(reason) => {
                        return Verdict::Stop(Some(format!("could not evaluate condition `{condition}`: {reason}")));
                    }
                }
            }
            match (&message, &collect) {
                (Some(message), Some(collect)) => {
                    let matched = match &collect.where_condition {
                        Some(where_cond) => match session.condition_holds(thread, frame, where_cond) {
                            Ok(holds) => holds,
                            Err(reason) => {
                                return Verdict::Stop(Some(format!(
                                    "could not evaluate where condition `{where_cond}`: {reason}"
                                )));
                            }
                        },
                        None => false,
                    };
                    let (values, sample) = session.evaluate_collect(thread, frame, message, matched);
                    Verdict::Collect { values, sample }
                }
                (Some(message), None) => Verdict::Log(session.render_log(thread, frame, message)),
                (None, _) => Verdict::Stop(None),
            }
        })
    }

    /// Run `f` with the session stopped: the process is stopped while `wait` judges a
    /// hit, but the session is still running until the stop is reported.
    pub(super) fn with_stopped_process<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R
    {
        let state = self.state;
        self.state = SessionState::Stopped;
        let result = f(self);
        self.state = state;
        // Nothing read for the judgement outlives the stop the caller may resume from.
        self.invalidate_stack_cache();
        result
    }

    /// The frame of `thread` that a site's `position` names, as a stop report selects it.
    fn frame_for(&mut self, thread: ThreadId, position: &super::SourcePosition) -> usize
    {
        match self.stack_trace_for(thread, CONDITION_FRAMES) {
            Ok(frames) => frames::frame_at(&frames, position).unwrap_or(0),
            Err(_) => 0,
        }
    }

    /// The variable `path` starts from: a local of `frame` of `thread`, else a static.
    fn path_root(&mut self, thread: ThreadId, frame: usize, path: &Path) -> std::result::Result<Variable, String>
    {
        let root = path.root();
        let variables = self.frame_variables_for(thread, frame).map_err(|error| error.to_string())?;
        if let Some(variable) = variables.into_iter().rfind(|variable| variable.name == root) {
            return Ok(variable);
        }
        match self.static_variable(root) {
            Ok(Some(found)) => Ok(found.variable),
            Ok(None) => {
                let missing = self.no_variable_info(thread, frame).ok().flatten();
                Err(super::variables::not_found(root, missing.as_ref()))
            }
            Err(error) => Err(error.to_string()),
        }
    }

    fn condition_holds(
        &mut self,
        thread: ThreadId,
        frame: usize,
        condition: &ValueCondition,
    ) -> std::result::Result<bool, String>
    {
        let root = self.path_root(thread, frame, condition.path())?;
        let (image, place) = self.evaluate_path(&root, condition.path()).map_err(path_reason)?;
        let types = image.types().map_err(|error| error.to_string())?;
        let mut read = |address, len| self.read_memory(address, len);
        condition.holds(&place, types, image.endian(), &mut read)
    }

    fn render_log(&mut self, thread: ThreadId, frame: usize, message: &LogMessage) -> String
    {
        let mut text = String::new();
        for piece in message.pieces() {
            match piece {
                LogPiece::Text(literal) => text.push_str(literal),
                LogPiece::Value(path) => {
                    let rendered = self.path_root(thread, frame, path).and_then(|root| {
                        self.format_path(&root, path, FormatOptions::default())
                            .map(|value| value.text)
                            .map_err(path_reason)
                    });
                    match rendered {
                        Ok(value) => text.push_str(&value),
                        Err(reason) => {
                            text.push_str("<error: ");
                            text.push_str(&reason);
                            text.push('>');
                        }
                    }
                }
            }
        }
        text
    }

    fn evaluate_collect(
        &mut self,
        thread: ThreadId,
        frame: usize,
        message: &LogMessage,
        render_sample: bool,
    ) -> (Vec<(String, String)>, Option<String>)
    {
        let mut values: Vec<(String, String)> = Vec::new();
        let mut sample = render_sample.then(String::new);
        for piece in message.pieces() {
            match piece {
                LogPiece::Text(literal) => {
                    if let Some(text) = &mut sample {
                        text.push_str(literal);
                    }
                }
                LogPiece::Value(path) => {
                    let key = path.to_string();
                    let rendered = if let Some((_, existing)) = values.iter().find(|(existing_key, _)| *existing_key == key)
                    {
                        existing.clone()
                    } else {
                        let value_text = match self.path_root(thread, frame, path).and_then(|root| {
                            self.format_path(&root, path, FormatOptions::default())
                                .map(|value| value.text)
                                .map_err(path_reason)
                        }) {
                            Ok(value) => value,
                            Err(reason) => format!("<error: {reason}>"),
                        };
                        values.push((key, value_text.clone()));
                        value_text
                    };
                    if let Some(text) = &mut sample {
                        text.push_str(&rendered);
                    }
                }
            }
        }
        (values, sample)
    }

    fn record_collect(
        &mut self,
        id: LogicalBreakpointId,
        thread: ThreadId,
        values: &[(String, String)],
        sample: Option<String>,
    )
    {
        self.logpoint_collectors.entry(id).or_default().record(thread, values, sample);
    }

    fn queue_log(&mut self, id: LogicalBreakpointId, thread: ThreadId, text: String)
    {
        if self.logpoint_messages.len() >= MAX_QUEUED_LOGS {
            self.dropped_logs = self.dropped_logs.saturating_add(1);
            return;
        }
        self.logpoint_messages.push(LogpointMessage {
            id,
            thread,
            text,
            dropped_before: std::mem::take(&mut self.dropped_logs),
        });
    }
}

/// A path error as one line: `optimized out`, or `` `a.b`: no field `b` ``.
fn path_reason(error: PathError) -> String
{
    error.to_string()
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn collector_tracks_first_last_distinct_runs_and_where_samples()
    {
        let mut collector = LogCollector::default();
        let thread = ThreadId::new(1);
        for i in 1..=5000_u64 {
            let qty = if i == 3142 { "0" } else { "10" };
            let values = vec![("i".to_owned(), i.to_string()), ("it.qty".to_owned(), qty.to_owned())];
            let sample = (i == 3142).then(|| format!("{i} {qty}"));
            collector.record(thread, &values, sample);
        }
        let report = collector.finish(LogicalBreakpointId::new(1));
        assert_eq!(report.id, LogicalBreakpointId::new(1));
        assert_eq!(report.hits, 5000);
        assert_eq!(report.series.len(), 2);

        let i_series = &report.series[0];
        assert_eq!(i_series.path, "i");
        assert_eq!(i_series.first, "1");
        assert_eq!(i_series.last, "5000");
        assert_eq!(i_series.distinct, MAX_COLLECT_DISTINCT);
        assert!(i_series.distinct_capped);
        assert!(i_series.runs.is_empty(), "high-cardinality runs omitted");

        let qty_series = &report.series[1];
        assert_eq!(qty_series.path, "it.qty");
        assert_eq!(qty_series.first, "10");
        assert_eq!(qty_series.last, "10");
        assert_eq!(qty_series.distinct, 2);
        assert!(!qty_series.distinct_capped);
        assert_eq!(
            qty_series.runs,
            vec![
                LogRun {
                    value: "10".to_owned(),
                    count: 3141,
                },
                LogRun {
                    value: "0".to_owned(),
                    count: 1,
                },
                LogRun {
                    value: "10".to_owned(),
                    count: 1858,
                },
            ]
        );

        assert_eq!(
            report.samples,
            vec![LogSample {
                hit: 3142,
                thread,
                text: "3142 0".to_owned(),
            }]
        );
        assert_eq!(report.samples_dropped, 0);
    }

    #[test]
    fn collector_caps_samples_and_counts_dropped()
    {
        let mut collector = LogCollector::default();
        let thread = ThreadId::new(7);
        for i in 1..=50_u64 {
            collector.record(thread, &[("x".to_owned(), "1".to_owned())], Some(format!("x={i}")));
        }
        let report = collector.finish(LogicalBreakpointId::new(2));
        assert_eq!(report.hits, 50);
        assert_eq!(report.samples.len(), MAX_COLLECT_SAMPLES);
        assert_eq!(report.samples_dropped, 50 - MAX_COLLECT_SAMPLES as u64);
        assert_eq!(report.samples[0].hit, 1);
        assert_eq!(report.samples[MAX_COLLECT_SAMPLES - 1].hit, MAX_COLLECT_SAMPLES as u64);
    }

    #[test]
    fn collector_caps_oscillating_runs_without_capping_distinct()
    {
        let mut collector = LogCollector::default();
        let thread = ThreadId::new(1);
        for i in 0..100_u64 {
            let val = if i % 2 == 0 { "true" } else { "false" };
            collector.record(thread, &[("flag".to_owned(), val.to_owned())], None);
        }
        let report = collector.finish(LogicalBreakpointId::new(3));
        assert_eq!(report.series[0].distinct, 2);
        assert!(!report.series[0].distinct_capped);
        assert!(report.series[0].runs.is_empty());
        assert_eq!(report.series[0].first, "true");
        assert_eq!(report.series[0].last, "false");
    }

    #[test]
    fn collect_interacts_cleanly_with_max_queued_logs_and_dropped_before()
    {
        use std::sync::Arc;

        use crate::backend::mock::MockBackend;
        use crate::objfile::mock::MockObjectFormat;

        let mut session = Session::new(Box::new(MockBackend::new()), Arc::new(MockObjectFormat));
        let thread = ThreadId::new(1);
        let plain_id = LogicalBreakpointId::new(1);
        let collect_id = LogicalBreakpointId::new(2);

        // Overflow plain log queue past MAX_QUEUED_LOGS while collecting 5,000 hits.
        for i in 1..=5000_u64 {
            session.queue_log(plain_id, thread, format!("plain={i}"));
            session.record_collect(collect_id, thread, &[("i".to_owned(), i.to_string())], None);
        }

        // Plain queue is capped at MAX_QUEUED_LOGS; dropped_logs tracks the excess.
        assert_eq!(session.logpoint_messages.len(), MAX_QUEUED_LOGS);
        assert_eq!(session.dropped_logs, (5000 - MAX_QUEUED_LOGS) as u64);

        // Taking plain logs does not disturb the in-flight collector.
        let taken = session.take_logpoint_messages();
        assert_eq!(taken.len(), MAX_QUEUED_LOGS);
        assert_eq!(session.dropped_logs, 0);
        assert!(session.take_logpoint_reports().is_empty());

        // Flushing at stop/exit emits the full 5,000-hit collect report intact.
        session.flush_logpoint_reports();
        let reports = session.take_logpoint_reports();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].id, collect_id);
        assert_eq!(reports[0].hits, 5000);
        assert_eq!(reports[0].series[0].first, "1");
        assert_eq!(reports[0].series[0].last, "5000");

        // Collect hits alone never increment dropped_logs or enqueue plain messages.
        for i in 1..=5000_u64 {
            session.record_collect(collect_id, thread, &[("i".to_owned(), i.to_string())], None);
        }
        assert!(session.logpoint_messages.is_empty());
        assert_eq!(session.dropped_logs, 0);
    }
}
