//! Keeping a report small: fixed limits for each list and text, then a limit for the whole.
//!
//! # Limits that always hold
//!
//! - The output: its last [`MAX_OUTPUT_TAIL_BYTES`].
//! - The error chain: [`MAX_CHAIN_FRAMES`] frames. The first one, where the error is from, and the
//!   last ones stay. The frame after the gap says how many are missing.
//! - Every other list: its first entries ([`Lists`]). [`Omitted`](super::Omitted) has the rest.
//! - Every text: [`FULL`]. A longer one loses its middle, and `[<n> bytes cut]` stands there: a
//!   path keeps its file and line, and a function its name.
//!
//! # The whole
//!
//! Every limit at once is too much, so [`STEPS`] take more out, in that order, until
//! [`MAX_REPORT_TOKENS`] holds: what says least about the failure first. The last step leaves a
//! report that always fits.
//!
//! Every choice depends on the report alone, and nothing happens to one that is within the
//! limits. So the same report gives the same bytes, and doing it twice changes nothing more.

use ferros_controller::NoticeCode;
use serde::Serialize;

use super::{ErrorFrame, FailureReport, estimated_tokens};
use crate::agent::{AgentFrame, AgentStop, AgentValue};
use crate::async_task::AsyncTaskState;
use crate::notice::Notice;
use crate::payloads::DeltaFallback;
use crate::stop::{FaultCause, FaultKind, StopReason};
use crate::variable::VariableScope;

/// Most tokens in the line of a report, with its newline, as [`estimated_tokens`] counts them.
pub const MAX_REPORT_TOKENS: usize = 2000;

/// Most bytes of `output_tail`.
pub const MAX_OUTPUT_TAIL_BYTES: usize = 4096;

/// Most frames in `error_chain`, over all its entries.
pub const MAX_CHAIN_FRAMES: usize = 8;

/// Tokens of output that stay while other things go.
const OUTPUT_FLOOR: usize = 500;

/// Most entries of each list.
struct Lists;

impl Lists
{
    const CHAIN_LOCALS: usize = 16;
    const NOTICES: usize = 8;
    const STOP_FRAMES: usize = 12;
    const STOP_VALUES: usize = 24;
    const TASKS: usize = 16;
    const TASK_GROUPS: usize = 12;
    const THREADS: usize = 16;
    const THREAD_FRAMES: usize = 8;
}

/// Threads, frames of a thread and groups of tasks that stay while there is output to take.
const FEW: usize = 3;

/// What a text is, and so how much of it is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Text
{
    /// The test's name.
    Test,
    /// What failed: the error at the start of the chain, or the message of the stop.
    Origin,
    /// The message of a notice of the report.
    Notice,
    /// An error further up the chain, or a notice of the stop.
    Detail,
    /// A function, a variable, a thread.
    Name,
    /// A file and line.
    Place,
    Type,
    Value,
    /// A handle, or a name from a list of the contract. None that ferros writes is this long.
    Word,
}

/// Most tokens of each kind of text. At least [`TINY`], so that the mark of a cut fits.
type Limits = fn(Text) -> usize;

/// The limits that always hold.
const FULL: Limits = |text| match text {
    Text::Test => 150,
    Text::Origin | Text::Detail => 300,
    Text::Notice => 200,
    Text::Name | Text::Place => 100,
    Text::Type => 80,
    Text::Value => 120,
    Text::Word => 30,
};

/// The limits while there is too much.
const COMPACT: Limits = |text| match text {
    Text::Test | Text::Origin | Text::Notice | Text::Word => FULL(text),
    Text::Detail => 120,
    Text::Name | Text::Place => 45,
    Text::Type => 25,
    Text::Value => 40,
};

/// The limit that lets everything fit.
const TINY: usize = 24;

const TINY_DETAILS: Limits = |text| match text {
    Text::Test | Text::Origin | Text::Notice => FULL(text),
    _ => TINY,
};
const TINY_NOTICES: Limits = |text| match text {
    Text::Test | Text::Origin => FULL(text),
    _ => TINY,
};
const TINY_ORIGIN: Limits = |text| if text == Text::Test { FULL(text) } else { TINY };
const TINY_TEST: Limits = |_| TINY;

/// What a step answers when it cannot say how much it freed: count again.
const UNKNOWN: usize = usize::MAX;

/// Signs around an entry, and the name of its list, that can go with it.
const AROUND_AN_ENTRY: usize = 8;

/// What goes when the report is too long, in this order. Each step is repeated until the report
/// fits or the step has nothing more to take. It answers with the tokens it may have freed, so that
/// the whole need not be counted after each entry, or `None` when it took nothing.
static STEPS: [fn(&mut FailureReport) -> Option<usize>; 17] = [
    // The start of the output, and the middle of long texts.
    |report| report.cut_output(OUTPUT_FLOOR),
    |report| report.shorten(COMPACT).then_some(UNKNOWN),
    // Variables, the last ones first: those on the stopped line come first.
    FailureReport::drop_stop_value,
    FailureReport::drop_chain_local,
    // Callers, tasks and threads, but not all.
    |report| report.drop_thread_frame(FEW),
    |report| report.drop_task_group(FEW),
    |report| report.drop_thread(FEW),
    // The rest of the output, then of those.
    |report| report.cut_output(0),
    |report| report.drop_thread_frame(1),
    |report| report.drop_task_group(0),
    |report| report.drop_thread(0),
    FailureReport::drop_stop_frame,
    // The way of the error between its ends, and what is said about the stop.
    |report| report.thin_error_chain(2).then_some(UNKNOWN),
    |report| (report.shorten(TINY_DETAILS) | report.drop_stop_notices(0)).then_some(UNKNOWN),
    // What goes last: notices, the error and the stop's message, the test's name. The outcome stays.
    |report| report.shorten(TINY_NOTICES).then_some(UNKNOWN),
    |report| report.shorten(TINY_ORIGIN).then_some(UNKNOWN),
    |report| report.shorten(TINY_TEST).then_some(UNKNOWN),
];

impl FailureReport
{
    /// Cut the report to its limits (see the [module](super)): every list and text to its own,
    /// then the whole to [`MAX_REPORT_TOKENS`].
    ///
    /// Sets `truncated` and counts in `omitted` if it takes anything, and never clears either.
    /// What goes first is the output, then long texts, variables, outer frames, tasks and threads.
    /// The notices, then the error at the start of the chain and the stop's message, then the
    /// test's name go last.
    pub fn truncate(&mut self)
    {
        // So that a gap in the chain always has a frame that says so.
        for entry in &mut self.error_chain {
            if entry.frames.is_empty() {
                entry.frames.push(ErrorFrame::default());
            }
        }
        self.cap_output();
        self.cap_lists();
        let shortened = self.shorten(FULL);
        self.truncated |= shortened;
        for step in STEPS {
            let mut excess = self.excess();
            while excess > 0 {
                let Some(freed) = step(self) else {
                    break;
                };
                self.truncated = true;
                excess = excess.saturating_sub(freed.saturating_add(AROUND_AN_ENTRY));
                if excess == 0 {
                    excess = self.excess();
                }
            }
        }
    }

    /// How many tokens the line, with its newline, has too many.
    fn excess(&self) -> usize
    {
        let tokens = serde_json::to_string(self).map_or(0, |line| estimated_tokens(&line) + 1);
        tokens.saturating_sub(MAX_REPORT_TOKENS)
    }

    // ---- Output ----

    /// Keep the last [`MAX_OUTPUT_TAIL_BYTES`].
    pub(super) fn cap_output(&mut self)
    {
        if self.output_tail.len() > MAX_OUTPUT_TAIL_BYTES {
            self.drop_output_before(self.output_tail.len() - MAX_OUTPUT_TAIL_BYTES);
        }
    }

    /// Drop the output before byte `start`, or before the character after it.
    fn drop_output_before(&mut self, start: usize)
    {
        let start = self.output_tail.ceil_char_boundary(start);
        self.output_tail.drain(..start);
        self.omitted.output = true;
        self.truncated = true;
    }

    /// Drop as much of the start of the output as makes the report fit, but keep an end of `floor`
    /// tokens.
    fn cut_output(&mut self, floor: usize) -> Option<usize>
    {
        let tokens = json_tokens(&self.output_tail);
        if self.output_tail.is_empty() || tokens <= floor {
            return None;
        }
        // At least one character goes, so that the step makes progress.
        let most = tokens.saturating_sub(self.excess() + AROUND_AN_ENTRY).max(floor);
        let (mut low, mut high) = (1, self.output_tail.len());
        while low < high {
            let middle = low.midpoint(high);
            let rest = self.output_tail.get(self.output_tail.ceil_char_boundary(middle)..);
            if json_tokens(rest.unwrap_or_default()) <= most {
                high = middle;
            } else {
                low = middle + 1;
            }
        }
        self.drop_output_before(low);
        Some(UNKNOWN)
    }

    // ---- Lists ----

    /// Cut every list to its own limit.
    fn cap_lists(&mut self)
    {
        let mut is_cut = self.thin_error_chain(MAX_CHAIN_FRAMES);
        for entry in &mut self.error_chain {
            is_cut |= cap(&mut entry.locals, Lists::CHAIN_LOCALS, &mut self.omitted.chain_locals);
        }
        is_cut |= cap(&mut self.threads, Lists::THREADS, &mut self.omitted.threads);
        for frames in self.threads.iter_mut().filter_map(|thread| thread.frames.as_mut()) {
            is_cut |= cap(frames, Lists::THREAD_FRAMES, &mut self.omitted.thread_frames);
        }
        while self.drop_task_group(Lists::TASK_GROUPS).is_some() {
            is_cut = true;
        }
        for group in self.task_chains.iter_mut().flat_map(|chains| &mut chains.groups) {
            is_cut |= cap(&mut group.ids, Lists::TASKS, &mut self.omitted.tasks);
        }
        is_cut |= cap(&mut self.notices, Lists::NOTICES, &mut self.omitted.notices);
        is_cut |= self.drop_stop_notices(Lists::NOTICES);
        if let Some(stop) = self.stop.as_deref_mut() {
            let omitted = &mut self.omitted;
            if let Some(frames) = &mut stop.frames {
                is_cut |= cap(frames, Lists::STOP_FRAMES, &mut omitted.stop_frames);
            }
            let (most, omitted) = (Lists::STOP_VALUES, &mut omitted.stop_values);
            for values in [&mut stop.locals, &mut stop.new].into_iter().flatten() {
                is_cut |= cap(values, most, omitted);
            }
            for names in [&mut stop.hidden, &mut stop.gone, &mut stop.same].into_iter().flatten() {
                is_cut |= cap(names, most, omitted);
            }
            if let Some(operands) = &mut stop.operands {
                is_cut |= cap(&mut operands.0, most, omitted);
            }
            if let Some(changes) = &mut stop.changed {
                is_cut |= cap(&mut changes.0, most, omitted);
            }
            if let Some(pins) = &mut stop.pins {
                is_cut |= cap(pins, most, omitted);
            }
        }
        self.truncated |= is_cut;
    }

    /// Keep `most` frames of the error chain: the first and the last ones.
    fn thin_error_chain(&mut self, most: usize) -> bool
    {
        let count: usize = self.error_chain.iter().map(|entry| entry.frames.len()).sum();
        if count <= most {
            return false;
        }
        let gap = 1..=count - most;
        let (mut index, mut missing) = (0, 0_usize);
        for entry in &mut self.error_chain {
            entry.frames.retain_mut(|frame| {
                let is_kept = !gap.contains(&index);
                index += 1;
                if is_kept {
                    frame.omitted_before = frame.omitted_before.saturating_add(std::mem::take(&mut missing));
                } else {
                    missing = frame.omitted_before.saturating_add(missing).saturating_add(1);
                }
                is_kept
            });
        }
        let omitted = &mut self.omitted;
        self.error_chain.retain(|entry| {
            if entry.frames.is_empty() {
                omitted.chain_locals = omitted.chain_locals.saturating_add(entry.locals.len());
            }
            !entry.frames.is_empty()
        });
        true
    }

    fn drop_chain_local(&mut self) -> Option<usize>
    {
        let last = self.error_chain.iter_mut().rev().find(|entry| !entry.locals.is_empty());
        pop(&mut last?.locals, 0, &mut self.omitted.chain_locals)
    }

    /// Drop the outermost frame of the last of the threads with the most, if it has more than
    /// `most`.
    fn drop_thread_frame(&mut self, most: usize) -> Option<usize>
    {
        let frames = self.threads.iter_mut().filter_map(|thread| thread.frames.as_mut());
        let longest = frames.max_by_key(|frames| frames.len());
        pop(longest?, most, &mut self.omitted.thread_frames)
    }

    fn drop_thread(&mut self, most: usize) -> Option<usize>
    {
        pop(&mut self.threads, most, &mut self.omitted.threads)
    }

    fn drop_task_group(&mut self, most: usize) -> Option<usize>
    {
        let groups = &mut self.task_chains.as_mut()?.groups;
        let tasks = groups.last()?.ids.len();
        let freed = pop(groups, most, &mut self.omitted.task_groups)?;
        self.omitted.tasks = self.omitted.tasks.saturating_add(tasks);
        Some(freed)
    }

    /// Drop the outermost frame of the stop.
    fn drop_stop_frame(&mut self) -> Option<usize>
    {
        let omitted = &mut self.omitted.stop_frames;
        pop_within(&mut self.stop.as_deref_mut()?.frames, omitted)
    }

    /// Drop one of the stop's variables and names: bare names first, operands last.
    fn drop_stop_value(&mut self) -> Option<usize>
    {
        let stop = self.stop.as_deref_mut()?;
        let omitted = &mut self.omitted.stop_values;
        if let Some(freed) = pop_within(&mut stop.hidden, omitted)
            .or_else(|| pop_within(&mut stop.same, omitted))
            .or_else(|| pop_within(&mut stop.gone, omitted))
            .or_else(|| pop_within(&mut stop.new, omitted))
        {
            return Some(freed);
        }
        if let Some(changes) = &mut stop.changed
            && changes.0.pop().is_some()
        {
            *omitted = omitted.saturating_add(1);
            stop.changed.take_if(|changes| changes.is_empty());
            return Some(UNKNOWN);
        }
        if let Some(freed) = pop_within(&mut stop.pins, omitted).or_else(|| pop_within(&mut stop.locals, omitted)) {
            return Some(freed);
        }
        let freed = pop(&mut stop.operands.as_mut()?.0, 0, omitted);
        stop.operands.take_if(|operands| operands.0.is_empty());
        freed
    }

    fn drop_stop_notices(&mut self, most: usize) -> bool
    {
        let notices = self.stop.as_deref_mut().map(|stop| &mut stop.notices);
        notices.is_some_and(|notices| cap(notices, most, &mut self.omitted.notices))
    }

    // ---- Texts ----

    /// Cut every text to its limit in `limits`.
    fn shorten(&mut self, limits: Limits) -> bool
    {
        let mut is_cut = false;
        self.for_each_text(&mut |kind, text| is_cut |= shorten(text, limits(kind)));
        is_cut
    }

    /// Every text of the report but its output.
    fn for_each_text(&mut self, cut: &mut dyn FnMut(Text, &mut String))
    {
        cut(Text::Test, &mut self.test);
        if let super::TestOutcome::Unrecognized(name) = &mut self.outcome {
            cut(Text::Word, name);
        }
        if let Some(stop) = self.stop.as_deref_mut() {
            for_each_text_of_stop(stop, cut);
        }
        for (index, entry) in self.error_chain.iter_mut().enumerate() {
            cut(if index == 0 { Text::Origin } else { Text::Detail }, &mut entry.error);
            optional(Text::Type, &mut entry.type_name, cut);
            for frame in &mut entry.frames {
                optional(Text::Name, &mut frame.function, cut);
                optional(Text::Place, &mut frame.at, cut);
            }
            texts_of_values(&mut entry.locals, cut);
        }
        for thread in &mut self.threads {
            optional(Text::Name, &mut thread.name, cut);
            texts_of_frames(thread.frames.as_deref_mut().unwrap_or_default(), cut);
        }
        if let Some(chains) = &mut self.task_chains {
            optional(Text::Word, &mut chains.runtime, cut);
            optional(Text::Value, &mut chains.diagnostic, cut);
            for group in &mut chains.groups {
                if let AsyncTaskState::Unrecognized(name) = &mut group.state {
                    cut(Text::Word, name);
                }
                optional(Text::Name, &mut group.function, cut);
                optional(Text::Place, &mut group.at, cut);
                optional(Text::Name, &mut group.root, cut);
            }
        }
        texts_of_notices(&mut self.notices, Text::Notice, cut);
    }
}

fn for_each_text_of_stop(stop: &mut AgentStop, cut: &mut dyn FnMut(Text, &mut String))
{
    if let StopReason::Unrecognized(name) = &mut stop.reason {
        cut(Text::Word, name);
    }
    if let Some(FaultKind::Unrecognized(name)) = &mut stop.fault_kind {
        cut(Text::Word, name);
    }
    if let Some(FaultCause::Unrecognized(name)) = &mut stop.fault_cause {
        cut(Text::Word, name);
    }
    if let Some(DeltaFallback::Unrecognized(name)) = &mut stop.delta_fallback {
        cut(Text::Word, name);
    }
    optional(Text::Word, &mut stop.signal_name, cut);
    optional(Text::Origin, &mut stop.detail, cut);
    optional(Text::Name, &mut stop.function, cut);
    optional(Text::Place, &mut stop.at, cut);
    optional(Text::Value, &mut stop.source_line, cut);
    if let Some(hit) = &mut stop.watchpoint {
        cut(Text::Name, &mut hit.expression);
        cut(Text::Value, &mut hit.old);
        cut(Text::Value, &mut hit.new);
    }
    texts_of_notices(&mut stop.notices, Text::Detail, cut);
    for (path, value) in stop.operands.iter_mut().flat_map(|operands| &mut operands.0) {
        cut(Text::Name, path);
        cut(Text::Value, value);
    }
    texts_of_frames(stop.frames.as_deref_mut().unwrap_or_default(), cut);
    texts_of_values(stop.locals.as_deref_mut().unwrap_or_default(), cut);
    texts_of_values(stop.new.as_deref_mut().unwrap_or_default(), cut);
    for change in stop.changed.iter_mut().flat_map(|changes| &mut changes.0) {
        cut(Text::Name, &mut change.path);
        cut(Text::Value, &mut change.old);
        cut(Text::Value, &mut change.new);
        optional(Text::Word, &mut change.h, cut);
    }
    for pin in stop.pins.iter_mut().flatten() {
        cut(Text::Name, &mut pin.path);
        cut(Text::Value, &mut pin.value);
        optional(Text::Word, &mut pin.h, cut);
    }
    let names = [&mut stop.hidden, &mut stop.gone, &mut stop.same];
    for name in names.into_iter().flatten().flatten() {
        cut(Text::Name, name);
    }
}

fn optional(kind: Text, text: &mut Option<String>, cut: &mut dyn FnMut(Text, &mut String))
{
    if let Some(text) = text {
        cut(kind, text);
    }
}

fn texts_of_frames(frames: &mut [AgentFrame], cut: &mut dyn FnMut(Text, &mut String))
{
    for frame in frames {
        optional(Text::Name, &mut frame.function, cut);
        optional(Text::Place, &mut frame.at, cut);
    }
}

fn texts_of_values(values: &mut [AgentValue], cut: &mut dyn FnMut(Text, &mut String))
{
    for value in values {
        cut(Text::Name, &mut value.name);
        cut(Text::Value, &mut value.value);
        optional(Text::Type, &mut value.type_name, cut);
        optional(Text::Word, &mut value.h, cut);
        if let Some(VariableScope::Unrecognized(name)) = &mut value.scope {
            cut(Text::Word, name);
        }
    }
}

fn texts_of_notices(notices: &mut [Notice], kind: Text, cut: &mut dyn FnMut(Text, &mut String))
{
    for notice in notices {
        if let NoticeCode::Unrecognized(name) = &mut notice.code {
            cut(Text::Word, name);
        }
        cut(kind, &mut notice.message);
    }
}

/// Drop the last entry of a list of a stop, and the list with its last one: an empty list would
/// say that there are none.
fn pop_within<T: Serialize>(list: &mut Option<Vec<T>>, omitted: &mut usize) -> Option<usize>
{
    let freed = pop(list.as_mut()?, 0, omitted);
    list.take_if(|list| list.is_empty());
    freed
}

/// Keep the first `most` entries of `list`.
fn cap<T>(list: &mut Vec<T>, most: usize, omitted: &mut usize) -> bool
{
    let extra = list.len().saturating_sub(most);
    list.truncate(most);
    *omitted = omitted.saturating_add(extra);
    extra > 0
}

/// Drop the last entry of `list` if it has more than `most`. The answer is its size in tokens.
fn pop<T: Serialize>(list: &mut Vec<T>, most: usize, omitted: &mut usize) -> Option<usize>
{
    if list.len() <= most {
        return None;
    }
    let entry = list.pop()?;
    *omitted = omitted.saturating_add(1);
    Some(json_tokens(&entry))
}

/// The tokens of `value` as JSON.
fn json_tokens<T: Serialize + ?Sized>(value: &T) -> usize
{
    serde_json::to_string(value).map_or(usize::MAX, |json| estimated_tokens(&json))
}

/// Cut the middle out of `text` if it costs more than `most` tokens as JSON.
fn shorten(text: &mut String, most: usize) -> bool
{
    if json_tokens(text) <= most {
        return false;
    }
    let keep = |kept: usize| {
        let head = text.floor_char_boundary(kept * 2 / 3);
        let tail = text.ceil_char_boundary(text.len() - kept / 3).max(head);
        let (head_text, tail_text) = (text.get(..head), text.get(tail..));
        format!(
            "{} [{} bytes cut] {}",
            head_text.unwrap_or_default(),
            tail - head,
            tail_text.unwrap_or_default()
        )
    };
    // No token has more than three digits, and nothing is cheaper.
    let (mut low, mut high) = (0, text.len().min(3 * most));
    while low < high {
        let middle = (low + high).div_ceil(2);
        if json_tokens(&keep(middle)) <= most {
            low = middle;
        } else {
            high = middle - 1;
        }
    }
    *text = keep(low);
    true
}
