//! The plain-text renderer: every command's [`ResponseData`] payload as the lines the
//! REPL prints.
//!
//! Commands only execute and return their payload ([`commands`](super::commands)); [`Text`]
//! turns it into text. Every line is plain text without colour or timestamps, so batch
//! output is deterministic and greppable. Addresses print as `0x` followed by lowercase
//! hex without padding, except in the register list, the backtrace, `globals` and the
//! hexdump, which pad to 16 digits.
//!
//! ## Map of this file
//!
//! In source order:
//!
//! - `---- Renderer ----`: `AsyncRenderContext`, `Text`.
//! - `---- Process and breakpoints ----`: `line`, `catch`, `error_chains`, `released`, `started`, `relaunched`, `requested`,
//!   `condition_updated`, `conditions_suffix`, `added`, `breakpoints`, `format_log_report`,
//!   `site_line`, `describe_position`, `describe_stop`, `watchpoints`, `signal_text`, `fault_head`,
//!   `with_position`, `source_text`.
//! - `---- Registers, memory and disassembly ----`: `format_registers`, `hexdump_memory`,
//!   `disassembly`, `hexdump`.
//! - `---- Threads, async tasks and frames ----`: `threads`, `thread`,
//!   `async_task_state_name`, `async_tasks`, `async_task_chains`, `async_backtrace`, `format_async_frame`,
//!   `format_frame`, `images`, `help`.
//! - `---- Values ----`: `stop_bundle`, `variable_line`, `push_handle`, `locals`, `print`, `globals`,
//!   `query`, `query_footer`.

use std::collections::HashMap;
use std::fmt::Write as _;

use ferros_controller::Notice;
use ferros_protocol::payloads::{
    Backtrace, BreakpointToggled, Catch, ErrorCatch, ErrorChains, ErrorRecording, Globals, Help, HiddenFrames, ImagesList,
    Locals, Memory, Ownership, Print, QueryAnswer, QueryResult, Quit, QuitAction, RegisterSet, SignalAction, Signals,
    Started, State, Status, StepFilter, StepFilterLevel, ThreadSelected, ThreadsList,
};
use ferros_protocol::stop::{describe_fault, describe_signal};
use ferros_protocol::{
    AsyncBacktrace, AsyncFrame, AsyncTaskChains, AsyncTaskState, AsyncTasksList, Breakpoint, BreakpointLocation,
    BreakpointSite, CoroutineState, Disassembly, Frame, FrameKind, HexAddress, ResponseData, SourcePosition, Stop,
    StopReason, Variable, Watchpoint,
};

use crate::notices;

/// Bytes shown by `memory` when no length is given.
pub const DEFAULT_MEMORY_LEN: usize = 64;

/// Bytes per hexdump row.
pub const HEXDUMP_ROW: usize = 16;

// ---- Renderer ----

/// Extra REPL-local context for rendering async task payloads (`tasks`, `task`,
/// `backtrace`, `frame`).
#[derive(Debug, Default, Clone, Copy)]
pub struct AsyncRenderContext<'a>
{
    /// The selected async `(task_id, frame_index)` for the current stop, if any.
    pub selected_async_frame: Option<(u64, usize)>,
    /// Innermost async frame per task id from the latest `tasks` call, used to show each
    /// task's current await point.
    pub task_await_points: Option<&'a HashMap<u64, AsyncFrame>>,
}

/// Renders command payloads as the REPL's plain text.
#[derive(Debug, Clone, Copy)]
pub struct Text<'a>
{
    /// Signals the program gets when it uses the terminal from its background process
    /// group; a stop for one adds a hint on how to relaunch.
    pub background_io: &'a [i32],
}

impl Text<'_>
{
    /// The text `command` (its canonical name) printed for `data`, given the `args` it
    /// ran with. Every line ends with a newline; a payload with nothing to say is empty.
    #[must_use]
    pub fn render(&self, command: &str, args: &str, data: &ResponseData) -> String
    {
        self.render_with_async(command, args, data, &AsyncRenderContext::default())
    }

    /// Like [`render`](Self::render), with REPL-local async selection and await-point
    /// context for rendering `tasks`, `task`, and async backtraces.
    #[must_use]
    pub fn render_with_async(
        &self,
        command: &str,
        args: &str,
        data: &ResponseData,
        async_ctx: &AsyncRenderContext<'_>,
    ) -> String
    {
        let mut text = String::new();
        match data {
            ResponseData::Stop(stop) => self.stop_lines(&mut text, stop),
            ResponseData::Launched(started) => relaunched(&mut text, started),
            // `interrupt` at the prompt answers with the state it found.
            ResponseData::Status(_) if command == "interrupt" => text.push_str("the process is already stopped\n"),
            ResponseData::Status(status) => self.status(&mut text, status),
            ResponseData::Quit(quit) => {
                if let Some(released) = released(quit) {
                    line(&mut text, format_args!("{released}"));
                }
            }
            ResponseData::Breakpoint(breakpoint) if command == "condition" => {
                condition_updated(&mut text, breakpoint);
            }
            ResponseData::Breakpoint(breakpoint) => added(&mut text, breakpoint),
            ResponseData::BreakpointDeleted(deleted) => line(&mut text, format_args!("deleted breakpoint {}", deleted.id)),
            ResponseData::BreakpointToggled(BreakpointToggled { id, enabled }) => {
                let verb = if *enabled { "enabled" } else { "disabled" };
                line(&mut text, format_args!("{verb} breakpoint {id}"));
            }
            ResponseData::BreakpointsList(list) => breakpoints(&mut text, &list.breakpoints),
            ResponseData::Watchpoint(watchpoint) => {
                let head = format!("watchpoint {}: {}", watchpoint.id, watchpoint.expression);
                let place = format!("{} bytes at {}", watchpoint.len, watchpoint.address);
                line(&mut text, format_args!("{head} ({place}, {})", watchpoint.access));
            }
            ResponseData::WatchpointDeleted(deleted) => line(&mut text, format_args!("deleted watchpoint {}", deleted.id)),
            ResponseData::WatchpointsList(list) => watchpoints(&mut text, &list.watchpoints),
            ResponseData::Catch(settings) => catch(&mut text, args, settings),
            ResponseData::ErrorChains(recorded) => error_chains(&mut text, recorded),
            ResponseData::StepFilter(StepFilter { step_filter }) => {
                let level = match step_filter {
                    StepFilterLevel::Unrecognized(level) => level.clone(),
                    known => ferros_core::StepFilter::try_from(known).map_or_default(|level| level.to_string()),
                };
                line(&mut text, format_args!("step filter: {level}"));
            }
            ResponseData::Signals(list) => text.push_str(&signals(list)),
            ResponseData::Registers(registers) => text.push_str(&format_registers(registers)),
            ResponseData::Memory(memory) => text.push_str(&hexdump_memory(memory)),
            ResponseData::Disassembly(disassembly) => self::disassembly(&mut text, disassembly),
            ResponseData::ThreadsList(list) => threads(&mut text, list),
            ResponseData::ThreadSelected(selected) => thread(&mut text, args.is_empty(), selected),
            ResponseData::Backtrace(Backtrace { frames, hidden, .. }) => {
                for frame in frames {
                    line(&mut text, format_args!("{}", format_frame(frame)));
                }
                if let Some(hidden) = hidden.filter(|hidden| hidden.total() > 0) {
                    line(&mut text, format_args!("{}", hidden_frames(&hidden)));
                }
            }
            ResponseData::FrameSelected(selected) => line(&mut text, format_args!("{}", format_frame(&selected.frame))),
            ResponseData::ImagesList(list) => images(&mut text, list),
            ResponseData::Help(help) => self::help(&mut text, help),
            ResponseData::Locals(locals) => self::locals(&mut text, locals),
            ResponseData::Print(print) => self::print(&mut text, print),
            ResponseData::Globals(globals) => self::globals(&mut text, globals),
            ResponseData::Query(result) => self::query(&mut text, result),
            ResponseData::ValueChildren(page) => {
                for child in &page.children {
                    variable_line(&mut text, &child.name, child);
                }
            }
            ResponseData::AsyncTasksList(list) => async_tasks(&mut text, list, async_ctx),
            ResponseData::AsyncTaskChains(chains) => async_task_chains(&mut text, chains),
            ResponseData::AsyncBacktrace(bt) => async_backtrace(&mut text, command, args, bt, async_ctx),
            ResponseData::Pin(pin) => line(&mut text, format_args!("pin {}: {}", pin.id, pin.path)),
            ResponseData::PinDeleted(deleted) => line(&mut text, format_args!("unpinned {}: {}", deleted.id, deleted.path)),
            ResponseData::PinsList(list) => {
                if list.pins.is_empty() {
                    text.push_str("no pins\n");
                }
                for pin in &list.pins {
                    line(&mut text, format_args!("{} {}", pin.id, pin.path));
                }
            }
            // `ResponseData` is `#[non_exhaustive]`; a payload this build cannot render
            // prints nothing.
            _ => {}
        }
        text
    }

    /// The lines of a stop, its notices and its bundle, then a hint when it is a signal for
    /// using the terminal from the background.
    fn stop_lines(&self, text: &mut String, stop: &Stop)
    {
        line(text, format_args!("{}", describe_stop(stop)));
        text.push_str(&notices::lines(&stop.notices));
        stop_bundle(text, stop);
        if stop.reason == StopReason::Signal && stop.signal.is_some_and(|signal| self.background_io.contains(&signal)) {
            text.push_str(
                "  the program used the terminal from its background process group; relaunch with `--stdin FILE`, or with \
                 `--terminal` to type its input\n",
            );
        }
    }

    /// `status: <state>`, then the last stop indented and its notices.
    #[allow(clippy::unused_self, reason = "a method like its siblings in the renderer")]
    fn status(&self, text: &mut String, status: &Status)
    {
        let (head, detail) = match &status.state {
            State::Stopped => {
                let pid = status.pid.unwrap_or(0);
                let head = match status.selected_thread {
                    Some(thread) => format!("status: stopped (pid {pid}, thread {thread})"),
                    None => format!("status: stopped (pid {pid})"),
                };
                let detail = match &status.last_stop {
                    Some(stop) => describe_stop(stop),
                    None if status.at_entry => "at entry".to_owned(),
                    None if status.ownership == Some(Ownership::Attached) => "stopped by attach".to_owned(),
                    None => "no stop event".to_owned(),
                };
                (head, Some(detail))
            }
            State::Running => ("status: running".to_owned(), None),
            State::Exited => ("status: exited".to_owned(), status.last_stop.as_ref().map(describe_stop)),
            State::NotStarted => ("status: no process".to_owned(), None),
            State::Unrecognized(state) => (format!("status: {state}"), None),
        };
        line(text, format_args!("{head}"));
        if let Some(detail) = detail {
            line(text, format_args!("  {detail}"));
        }
        if let Some(stop) = &status.last_stop {
            text.push_str(&notices::lines(&stop.notices));
        }
    }
}

// ---- Process and breakpoints ----

/// Append `args` and a newline.
fn line(text: &mut String, args: std::fmt::Arguments<'_>)
{
    let _ = text.write_fmt(args);
    text.push('\n');
}

/// `catch`: both settings, or the one that `args` names, and what `catch err` does not see.
fn catch(text: &mut String, args: &str, settings: &Catch)
{
    let named = args.split_whitespace().next();
    if named != Some("err") {
        line(
            text,
            format_args!("catch panic: {}", if settings.panic { "on" } else { "off" }),
        );
    }
    if named != Some("panic")
        && let Some(err) = &settings.err
    {
        let state = match err {
            ErrorCatch::Off => "off",
            ErrorCatch::On => "on",
            ErrorCatch::Record => "record",
            ErrorCatch::Unrecognized(state) => state,
        };
        line(text, format_args!("catch err: {state}"));
    }
    if let Some(count) = settings.discarded_chains {
        let (chains, were) = if count == 1 { ("chain", "was") } else { ("chains", "were") };
        line(
            text,
            format_args!("a new recording begins: {count} recorded error {chains} {were} discarded"),
        );
    }
    text.push_str(&notices::lines(&settings.notices));
}

/// `catch err chains`: a head, then each chain with its errors and the functions each went
/// through, and the variables of the first one; then the notices.
fn error_chains(text: &mut String, recorded: &ErrorChains)
{
    if let Some(reason) = &recorded.empty_reason {
        line(text, format_args!("no error chains: {reason}"));
    } else {
        let (shown, total) = (recorded.chains.len(), recorded.total);
        let which = if shown < total {
            format!("the last {shown} of {total}")
        } else {
            total.to_string()
        };
        let state = match &recorded.recording {
            ErrorRecording::Off => " (recording is off)",
            ErrorRecording::Ended => " (the recording has ended)",
            _ => "",
        };
        line(text, format_args!("error chains: {which}, the newest last{state}"));
    }
    for chain in &recorded.chains {
        line(text, format_args!("chain {} (thread {})", chain.number, chain.thread_id));
        for entry in &chain.error_chain {
            let type_name = entry.type_name.as_ref().map_or_else(String::new, |name| format!(" ({name})"));
            line(text, format_args!("  error: {}{type_name}", entry.error));
            for (index, frame) in entry.frames.iter().enumerate() {
                let omitted = frame.omitted_before;
                if omitted > 0 {
                    let plural = if omitted == 1 { "" } else { "s" };
                    line(
                        text,
                        format_args!("    ({omitted} function{plural} before this one not shown)"),
                    );
                }
                let function = frame.function.as_deref().unwrap_or("<unknown function>");
                match &frame.at {
                    Some(at) => line(text, format_args!("    {function} at {at}")),
                    None => line(text, format_args!("    {function}")),
                }
                // They are of the first function only.
                for local in entry.locals.iter().filter(|_| index == 0) {
                    let type_name = local.type_name.as_ref().map_or_else(String::new, |name| format!(": {name}"));
                    line(text, format_args!("      {}{type_name} = {}", local.name, local.value));
                }
            }
        }
        if let Some(omitted) = chain.omitted_locals {
            let plural = if omitted == 1 { "" } else { "s" };
            line(
                text,
                format_args!("  ({omitted} more variable{plural} of its first function not shown)"),
            );
        }
    }
    text.push_str(&notices::lines(&recorded.notices));
}

/// What `handle` prints: `<name> (<number>): stop|pass` per signal.
#[must_use]
pub fn signals(list: &Signals) -> String
{
    let mut text = String::new();
    for rule in &list.signals {
        let action = match &rule.action {
            SignalAction::Stop => "stop",
            SignalAction::Pass => "pass",
            SignalAction::Unrecognized(action) => action,
        };
        match &rule.name {
            Some(name) => line(&mut text, format_args!("{name} ({}): {action}", rule.signal)),
            None => line(&mut text, format_args!("signal {}: {action}", rule.signal)),
        }
    }
    if list.signals.is_empty() {
        text.push_str("every signal stops the program\n");
    }
    text
}

/// The line for a released process: `killed process <pid>` or `detached from process
/// <pid>` (with a note when it was left stopped); `None` when there was none.
#[must_use]
pub fn released(quit: &Quit) -> Option<String>
{
    let pid = quit.pid?;
    match &quit.action {
        QuitAction::Killed => Some(format!("killed process {pid}")),
        QuitAction::Detached => Some(format!("detached from process {pid}")),
        QuitAction::DetachedSuspended => {
            Some(format!("detached from process {pid}; it stays stopped until it gets SIGCONT"))
        }
        QuitAction::Unrecognized(action) => Some(format!("released process {pid}: {action}")),
        QuitAction::None => None,
    }
}

/// The first lines of a session: `started` (`launched process <pid>`), then the notices about
/// the process.
#[must_use]
pub fn started(started: &str, notices: &[Notice]) -> String
{
    format!("{started}\n{}", notices::lines(notices))
}

/// `run` after an exit: the new process and the notices about it, then each breakpoint left
/// pending in it.
fn relaunched(text: &mut String, started: &Started)
{
    line(
        text,
        format_args!(
            "launched process {} (stopped at entry; address breakpoints were cleared)",
            started.pid
        ),
    );
    text.push_str(&notices::lines(&started.notices));
    // A breakpoint that did not resolve in the new process would never stop it.
    for breakpoint in &started.pending_breakpoints {
        if let Some(reason) = &breakpoint.pending {
            let location = requested(&breakpoint.location);
            line(
                text,
                format_args!("breakpoint {} at {location} is pending: {reason}", breakpoint.id),
            );
        }
    }
}

/// The location as the user wrote it: `<file>:<line>`, `<function>` or `*<address>`.
fn requested(location: &BreakpointLocation) -> String
{
    match location {
        BreakpointLocation::Unrecognized { kind, .. } => kind.clone(),
        known => ferros_core::BreakpointLocation::try_from(known).map_or_default(|location| location.to_string()),
    }
}

/// `condition`: the conditions a breakpoint now has.
fn condition_updated(text: &mut String, breakpoint: &Breakpoint)
{
    let id = breakpoint.id;
    match &breakpoint.hit_condition {
        Some(condition) => line(text, format_args!("breakpoint {id} hit condition: {condition}")),
        None => line(text, format_args!("breakpoint {id} hit condition cleared")),
    }
    if let Some(condition) = &breakpoint.condition {
        line(text, format_args!("breakpoint {id} condition: {condition}"));
    }
    if let Some(message) = &breakpoint.log_message {
        if breakpoint.collect {
            match &breakpoint.collect_where {
                Some(cond) => line(text, format_args!("breakpoint {id} logs: {message} (collect where {cond})")),
                None => line(text, format_args!("breakpoint {id} logs: {message} (collect)")),
            }
        } else {
            line(text, format_args!("breakpoint {id} logs: {message}"));
        }
    }
}

/// The ` (hardware) (if hits == 5) (if i == 7) (log "i={i}")` suffix naming a breakpoint's
/// kind and conditions.
fn conditions_suffix(breakpoint: &Breakpoint) -> String
{
    let mut suffix = String::new();
    if breakpoint.hardware {
        suffix.push_str(" (hardware)");
    }
    if let Some(condition) = &breakpoint.hit_condition {
        let _ = write!(suffix, " (if hits {condition})");
    }
    if let Some(condition) = &breakpoint.condition {
        let _ = write!(suffix, " (if {condition})");
    }
    if let Some(message) = &breakpoint.log_message {
        if breakpoint.collect {
            match &breakpoint.collect_where {
                Some(cond) => {
                    let _ = write!(suffix, " (log {message:?} collect where {cond})");
                }
                None => {
                    let _ = write!(suffix, " (log {message:?} collect)");
                }
            }
        } else {
            let _ = write!(suffix, " (log {message:?})");
        }
    }
    suffix
}

/// `break`: the new breakpoint and its sites, or why it is pending.
fn added(text: &mut String, breakpoint: &Breakpoint)
{
    let id = breakpoint.id;
    let cond = conditions_suffix(breakpoint);
    if let Some(reason) = &breakpoint.pending {
        let location = requested(&breakpoint.location);
        let _ = write!(text, "breakpoint {id} at {location}");
        text.push_str(&cond);
        line(text, format_args!(" (pending: {reason})"));
        return;
    }
    let note = match (&breakpoint.location, breakpoint.sites.first().and_then(|site| site.line)) {
        (BreakpointLocation::Line { line, .. }, Some(used)) if used != *line => format!(" (line {line} has no code)"),
        _ => String::new(),
    };
    match breakpoint.sites.as_slice() {
        [site] => {
            let _ = write!(text, "breakpoint {id} at {}", site_line(site));
            text.push_str(&cond);
            line(text, format_args!("{note}"));
        }
        sites => {
            let _ = write!(text, "breakpoint {id}: {} locations", sites.len());
            text.push_str(&cond);
            line(text, format_args!("{note}"));
            for site in sites {
                line(text, format_args!("  {}", site_line(site)));
            }
        }
    }
}

/// `breakpoints`: one line per breakpoint, then its sites or why it is pending.
fn breakpoints(text: &mut String, breakpoints: &[Breakpoint])
{
    if breakpoints.is_empty() {
        text.push_str("no breakpoints\n");
    }
    for breakpoint in breakpoints {
        let state = if breakpoint.enabled { "enabled" } else { "disabled" };
        let head = format!("{} {}", breakpoint.id, requested(&breakpoint.location));
        let _ = write!(text, "{head} {state} hits={}", breakpoint.hit_count);
        if breakpoint.hardware {
            text.push_str(" hardware");
        }
        if let Some(condition) = &breakpoint.hit_condition {
            let _ = write!(text, " if hits {condition}");
        }
        if let Some(condition) = &breakpoint.condition {
            let _ = write!(text, " if {condition}");
        }
        if let Some(message) = &breakpoint.log_message {
            let _ = write!(text, " log {message:?}");
            if breakpoint.collect {
                text.push_str(" collect");
                if let Some(cond) = &breakpoint.collect_where {
                    let _ = write!(text, " where {cond}");
                }
            }
        }
        text.push('\n');
        if let Some(reason) = &breakpoint.pending {
            line(text, format_args!("  pending: {reason}"));
            continue;
        }
        // A single address location is already its own description.
        if matches!(breakpoint.location, BreakpointLocation::Address { .. }) && breakpoint.sites.len() == 1 {
            continue;
        }
        for site in &breakpoint.sites {
            line(text, format_args!("  {}", site_line(site)));
        }
    }
}

/// Format an aggregated `collect` logpoint report as plain text for the REPL.
#[must_use]
pub fn format_log_report(report: &ferros_controller::LogpointReport) -> String
{
    let mut text = String::new();
    let _ = write!(text, "log {} summary: hits={}", report.id.raw(), report.hits);
    for series in &report.series {
        let cap = if series.distinct_capped { "+" } else { "" };
        let _ = write!(text, " {}=[{}..{}", series.path, series.first, series.last);
        let _ = write!(text, ", distinct={}{cap}", series.distinct);
        if !series.runs.is_empty() {
            text.push_str(", runs:");
            for (idx, run) in series.runs.iter().enumerate() {
                let sep = if idx == 0 { " " } else { ", " };
                let _ = write!(text, "{sep}{}x{}", run.value, run.count);
            }
        }
        text.push(']');
    }
    text.push('\n');
    for sample in &report.samples {
        let _ = writeln!(text, "  sample #{}: {}", sample.hit, sample.text);
    }
    if report.samples_dropped > 0 {
        let _ = writeln!(text, "  [{} matching samples omitted]", report.samples_dropped);
    }
    text
}

/// One line for a site: `<address>` followed by `: <position>` when that is known, and
/// ` in <library file name>` for a site outside the main executable.
fn site_line(site: &BreakpointSite) -> String
{
    let position = SourcePosition {
        function: site.function.clone(),
        file: site.file.clone(),
        line: site.line,
    };
    let described = describe_position(&position);
    let mut text = if described.is_empty() {
        site.address.to_string()
    } else {
        format!("{}: {described}", site.address)
    };
    if let Some(image) = &site.image {
        let name = std::path::Path::new(image)
            .file_name()
            .map_or_else(|| image.clone(), |name| name.to_string_lossy().into_owned());
        text.push_str(" in ");
        text.push_str(&name);
    }
    text
}

/// `<function> at <file>:<line>`, or the parts of it that are known; empty when none is.
#[must_use]
pub fn describe_position(position: &SourcePosition) -> String
{
    let mut text = String::new();
    if let Some(function) = &position.function {
        text.push_str(function);
    }
    if let Some(file) = &position.file {
        if !text.is_empty() {
            text.push_str(" at ");
        }
        text.push_str(file);
        if let Some(line) = position.line {
            let _ = write!(text, ":{line}");
        }
    }
    text
}

/// The lines describing `stop`.
///
/// A breakpoint stop names the logical breakpoint, then, when known, the function and
/// `file:line` of the stop on a second line and that source line's text on a third (when
/// the file is readable). A single-step stop (`stepi`, `next`, `step`, `finish`) shows the
/// stepped thread's pc and adds the same function, `file:line` and source text when known.
#[must_use]
pub fn describe_stop(stop: &Stop) -> String
{
    let on_thread = |head: String| match stop.thread_id {
        Some(thread) => format!("{head} (thread {thread})"),
        None => head,
    };
    match stop.reason {
        StopReason::Breakpoint => {
            let pc = stop.pc.unwrap_or(HexAddress(0));
            let head = match stop.breakpoint_id {
                Some(id) => on_thread(format!("stopped: breakpoint {id} at {pc}")),
                None => on_thread(format!("stopped: trap at {pc}")),
            };
            let head = match stop.detail.as_deref() {
                // The breakpoint's condition could not be evaluated.
                Some(reason) => format!("{head}\n  {reason}"),
                None => head,
            };
            with_position(head, stop)
        }
        StopReason::Panic => {
            let mut head = match stop.detail.as_deref().filter(|msg| !msg.is_empty()) {
                Some(message) => format!("stopped: panic: {message}"),
                None => "stopped: panic".to_owned(),
            };
            if let Some(position) = &stop.location
                && let Some(file) = &position.file
            {
                head.push_str(" at ");
                head.push_str(file);
                if let Some(line) = position.line {
                    let _ = write!(head, ":{line}");
                }
            }
            let mut text = on_thread(head);
            if let Some(position) = &stop.location
                && let (Some(line), Some(source)) = (position.line, &stop.source_line)
            {
                let _ = write!(text, "\n  {line}  {source}");
            }
            text
        }
        StopReason::ErrorPropagated => {
            let error = stop.detail.as_deref().unwrap_or("<unavailable>");
            with_position(on_thread(format!("stopped: error passed up with ?: {error}")), stop)
        }
        // After a source-level step, show where it landed, as a breakpoint stop does.
        StopReason::SingleStep => match stop.pc {
            Some(pc) => with_position(on_thread(format!("stopped: step at {pc}")), stop),
            None => on_thread("stopped: step".to_owned()),
        },
        // After the access, with the value before and after it.
        StopReason::Watchpoint => {
            let head = match &stop.watchpoint {
                Some(hit) => format!(
                    "{}\n  old = {}\n  new = {}",
                    on_thread(format!("stopped: watchpoint {}: {}", hit.id, hit.expression)),
                    hit.old,
                    hit.new
                ),
                None => on_thread("stopped: watchpoint".to_owned()),
            };
            with_position(head, stop)
        }
        StopReason::Signal => on_thread(format!("stopped: {}", signal_text(stop))),
        StopReason::Fault => with_retry_hint(with_position(on_thread(fault_head(stop)), stop), stop),
        StopReason::Interrupted => match stop.pc {
            Some(pc) => with_position(on_thread(format!("stopped: interrupted at {pc}")), stop),
            None => with_position(on_thread("stopped: interrupted".to_owned()), stop),
        },
        StopReason::Exec => on_thread(match stop.detail.as_deref() {
            Some(program) => format!("stopped: exec: new program {program}"),
            None => "stopped: exec: new program".to_owned(),
        }),
        StopReason::Exited => format!("process exited with status {}", stop.exit_code.unwrap_or(0)),
        StopReason::Killed => {
            let head = format!("process killed by {}", signal_text(stop));
            match stop.detail.as_deref() {
                Some(why) => format!("{head}: {why}"),
                None => head,
            }
        }
        // `Other`, and any reason a later contract adds (`StopReason` is `#[non_exhaustive]`).
        _ => on_thread(format!("stopped: {}", stop.detail.as_deref().unwrap_or("unknown"))),
    }
}

/// `watchpoints`: one line per watchpoint, or `no watchpoints`.
fn watchpoints(text: &mut String, watchpoints: &[Watchpoint])
{
    if watchpoints.is_empty() {
        text.push_str("no watchpoints\n");
    }
    for watchpoint in watchpoints {
        let head = format!("{} {} {}", watchpoint.id, watchpoint.expression, watchpoint.access);
        let place = format!("{} bytes at {}", watchpoint.len, watchpoint.address);
        line(text, format_args!("{head} {place} hits={}", watchpoint.hit_count));
    }
}

/// `signal 11 (SIGSEGV)` for the signal of `stop`.
fn signal_text(stop: &Stop) -> String
{
    describe_signal(stop.signal.unwrap_or(0), stop.signal_name.as_deref())
}

/// The first line of a fault: what went wrong, with the address the program tried to use, if
/// known, told apart from the address of the code that used it.
fn fault_head(stop: &Stop) -> String
{
    let fault = describe_fault(stop);
    match (stop.pc, stop.fault_address) {
        _ if stop.ran_outside_code() => format!("stopped: {fault}"),
        (Some(pc), None) => format!("stopped: {fault} in the code at {pc}"),
        (Some(pc), Some(_)) => format!("stopped: {fault}, from the code at {pc}"),
        (None, _) => format!("stopped: {fault}"),
    }
}

/// `text`, then what to do about the fault of `stop`: resuming repeats it, which fails
/// again unless another thread changed the memory.
fn with_retry_hint(mut text: String, stop: &Stop) -> String
{
    if stop.stack_overflow {
        text.push_str("\n  the usual cause is a function that keeps calling itself; 'bt 20' shows the latest calls");
    }
    text.push_str("\n  'continue' tries the same instruction again and usually stops here again");
    text
}

/// `head`, then the stop's position and its source line on their own lines when known.
fn with_position(mut text: String, stop: &Stop) -> String
{
    let Some(position) = &stop.location else {
        return text;
    };
    let described = describe_position(position);
    if !described.is_empty() {
        let _ = write!(text, "\n  {described}");
    }
    if let (Some(line), Some(source)) = (position.line, &stop.source_line) {
        let _ = write!(text, "\n  {line}  {source}");
    }
    text
}

/// The text of the source line of `position`, trailing whitespace dropped, when its file
/// is an absolute path that can be read and has that line.
///
/// A relative path in debug info (std's `library/...`, a relative compilation directory)
/// is relative to the build, not to ferros's current directory, so reading it here could
/// show a line of an unrelated file; no source text is read for it.
#[must_use]
pub fn source_text(position: &ferros_core::SourcePosition) -> Option<String>
{
    let (file, line) = (position.file.as_ref()?, position.line?);
    if !std::path::Path::new(file).is_absolute() {
        return None;
    }
    let text = std::fs::read_to_string(file).ok()?;
    let source = text.lines().nth(usize::try_from(line).ok()?.checked_sub(1)?)?;
    Some(source.trim_end().to_owned())
}

// ---- Registers, memory and disassembly ----

/// The registers of one thread, one per line: `pc`, `sp`, `fp`, `lr` (arm64), the status
/// register (`cpsr` or `flags`), then the general registers (`x0`..`x28` on arm64, `r0`..
/// otherwise).
#[must_use]
pub fn format_registers(registers: &RegisterSet) -> String
{
    let mut text = String::new();
    let mut line = |name: &str, value: HexAddress| {
        let _ = writeln!(text, "{name:<4} {:#018x}", value.0);
    };
    line("pc", registers.pc);
    line("sp", registers.sp);
    line("fp", registers.fp);
    if let Some(lr) = registers.lr {
        line("lr", lr);
    }
    line(&registers.status_name, registers.status);
    for register in &registers.general {
        line(&register.name, register.value);
    }
    text
}

/// The hexdump of the bytes of `memory`.
fn hexdump_memory(memory: &Memory) -> String
{
    let bytes: Vec<u8> = memory
        .hex
        .as_bytes()
        .chunks(2)
        .filter_map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect();
    hexdump(memory.address.0, &bytes)
}

/// A `disassemble` listing: one line per instruction, `=>` at the pc, and a `file:line`
/// line before each run of instructions from one source line.
///
/// ```text
/// /src/main.rs:12
/// => 0x100000be4 <app::level_b+0>: stp x29, x30, [sp, #-0x10]!
///    0x100000be8 <app::level_b+4>: mov x29, sp
/// ```
fn disassembly(text: &mut String, disassembly: &Disassembly)
{
    let mut source = None;
    for instruction in &disassembly.instructions {
        let location = instruction
            .location
            .as_ref()
            .map(|location| (location.file.as_str(), location.line));
        if location != source
            && let Some((file, line_number)) = location
        {
            match line_number {
                Some(number) => line(text, format_args!("{file}:{number}")),
                None => line(text, format_args!("{file}")),
            }
        }
        source = location;
        let marker = if disassembly.pc == Some(instruction.address) {
            "=>"
        } else {
            "  "
        };
        let _ = write!(text, "{marker} {}", instruction.address);
        match (&instruction.symbol, instruction.symbol_offset) {
            (Some(symbol), Some(offset)) => {
                let _ = write!(text, " <{symbol}+{offset}>");
            }
            (Some(symbol), None) => {
                let _ = write!(text, " <{symbol}>");
            }
            (None, _) => {}
        }
        let _ = write!(text, ": {}", instruction.mnemonic);
        if !instruction.operands.is_empty() {
            let _ = write!(text, " {}", instruction.operands);
        }
        text.push('\n');
    }
}

/// A hexdump of `bytes` read at `start`: 16 bytes per row, the row address, the bytes
/// in hex and the printable ASCII characters (others as `.`).
///
/// ```text
/// 0x0000000000001000  48 65 6c 6c 6f 00 01 02 03 04 05 06 07 08 09 0a  |Hello...........|
/// ```
#[must_use]
pub fn hexdump(start: u64, bytes: &[u8]) -> String
{
    let mut text = String::new();
    for (row, chunk) in bytes.chunks(HEXDUMP_ROW).enumerate() {
        let address = start.wrapping_add((row * HEXDUMP_ROW) as u64);
        let _ = write!(text, "{address:#018x} ");
        for column in 0..HEXDUMP_ROW {
            match chunk.get(column) {
                Some(byte) => {
                    let _ = write!(text, " {byte:02x}");
                }
                None => text.push_str("   "),
            }
        }
        text.push_str("  |");
        text.extend(chunk.iter().map(|&byte| {
            if byte.is_ascii_graphic() || byte == b' ' {
                char::from(byte)
            } else {
                '.'
            }
        }));
        text.push_str("|\n");
    }
    text
}

// ---- Threads, async tasks and frames ----

/// `threads`: `<marker> <index> thread <tid>[ "<name>"]`, the marker `*` for the
/// selected thread, the name quoted as a Rust string literal when the thread has one.
fn threads(text: &mut String, list: &ThreadsList)
{
    for thread in &list.threads {
        let marker = if thread.selected { '*' } else { ' ' };
        let mut row = format!("{marker} {} thread {}", thread.index, thread.thread_id);
        if let Some(name) = &thread.name {
            let _ = write!(row, " {name:?}");
        }
        line(text, format_args!("{row}"));
    }
}

/// `thread`: the selected thread (`shown`, without an index), or the one just selected.
fn thread(text: &mut String, shown: bool, selected: &ThreadSelected)
{
    match (selected.index, selected.thread_id) {
        (Some(index), Some(thread)) if shown => line(text, format_args!("thread {index} (thread {thread})")),
        (Some(index), Some(thread)) => line(text, format_args!("selected thread {index} (thread {thread})")),
        _ => text.push_str("no thread is selected\n"),
    }
}

/// Display name of an [`AsyncTaskState`].
fn async_task_state_name(state: &AsyncTaskState) -> &'static str
{
    match state {
        AsyncTaskState::Running => "running",
        AsyncTaskState::Scheduled => "scheduled",
        AsyncTaskState::Idle => "idle",
        AsyncTaskState::Complete => "complete",
        _ => "other",
    }
}

/// `tasks`: `<marker> task <id> <state>[ (thread <tid>)][ "<name>"][ <function>[ at <file>:<line>]][ (spawned at <file>[:<line>[:<column>]])]`.
fn async_tasks(text: &mut String, list: &AsyncTasksList, async_ctx: &AsyncRenderContext<'_>)
{
    if list.tasks.is_empty() {
        match &list.diagnostic {
            Some(diagnostic) => line(text, format_args!("{diagnostic}")),
            None => text.push_str("no async tasks\n"),
        }
        return;
    }
    let selected_task = async_ctx.selected_async_frame.map(|(task_id, _)| task_id);
    for task in &list.tasks {
        let marker = if selected_task == Some(task.id) { '*' } else { ' ' };
        let state = async_task_state_name(&task.state);
        let _ = write!(text, "{marker} task {} {state}", task.id);
        if let Some(tid) = task.thread_id {
            let _ = write!(text, " (thread {tid})");
        }
        if let Some(name) = task.name.as_deref().filter(|name| !name.is_empty()) {
            let _ = write!(text, " {name:?}");
        }
        if let Some(frame) = async_ctx.task_await_points.and_then(|map| map.get(&task.id)) {
            let _ = write!(text, " {}", frame.function);
            if let Some(location) = &frame.await_location {
                let _ = write!(text, " at {}", location.file);
                if let Some(number) = location.line {
                    let _ = write!(text, ":{number}");
                }
            }
        } else if let Some(future) = &task.future {
            let _ = write!(text, " {}", future.function);
        }
        if let Some(spawn) = &task.spawn_location {
            let _ = write!(text, " (spawned at {}", spawn.file);
            if let Some(number) = spawn.line {
                let _ = write!(text, ":{number}");
                if let Some(column) = spawn.column {
                    let _ = write!(text, ":{column}");
                }
            }
            text.push(')');
        }
        text.push('\n');
    }
    if let Some(diagnostic) = &list.diagnostic {
        line(text, format_args!("note: {diagnostic}"));
    }
}

/// `tasks --chains`: `<state>: task[s] <id>, …[ <function>[ at <file>:<line>]][ (in <root>)]`.
fn async_task_chains(text: &mut String, chains: &AsyncTaskChains)
{
    if chains.groups.is_empty() {
        match &chains.diagnostic {
            Some(diagnostic) => line(text, format_args!("{diagnostic}")),
            None => text.push_str("no async tasks\n"),
        }
        return;
    }
    for group in &chains.groups {
        let plural = if group.ids.len() == 1 { "" } else { "s" };
        let ids = group.ids.iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
        let _ = write!(text, "{}: task{plural} {ids}", async_task_state_name(&group.state));
        if let Some(function) = &group.function {
            let _ = write!(text, " {function}");
        }
        if let Some(at) = &group.at {
            let _ = write!(text, " at {at}");
        }
        if let Some(root) = &group.root {
            let _ = write!(text, " (in {root})");
        }
        text.push('\n');
    }
    if let Some(diagnostic) = &chains.diagnostic {
        line(text, format_args!("note: {diagnostic}"));
    }
}

/// `task`, `backtrace`, `frame`, `up`, `down`, or `async_backtrace` for an async task.
fn async_backtrace(text: &mut String, command: &str, args: &str, bt: &AsyncBacktrace, async_ctx: &AsyncRenderContext<'_>)
{
    if command == "task" {
        if args.is_empty() {
            if let Some((_, frame_index)) = async_ctx.selected_async_frame {
                line(text, format_args!("task {}", bt.task_id));
                if let Some(frame) = bt.frames.get(frame_index) {
                    line(text, format_args!("{}", format_async_frame(frame, true)));
                }
            } else {
                text.push_str("no async task is selected\n");
            }
            return;
        }
        line(text, format_args!("selected task {}", bt.task_id));
        if let Some(frame) = bt.frames.first() {
            line(text, format_args!("{}", format_async_frame(frame, true)));
        }
        return;
    }
    if bt.frames.is_empty() {
        line(text, format_args!("no async frames for task {}", bt.task_id));
        return;
    }
    for frame in &bt.frames {
        let selected = async_ctx.selected_async_frame == Some((bt.task_id, frame.index));
        line(text, format_args!("{}", format_async_frame(frame, selected)));
    }
}

/// `#<index>[ *] in <function>[ at <file>:<line>][ [<state>]]`.
///
/// A frame a thread is polling on its first poll reads `[running]`, not `[unresumed]`.
#[must_use]
pub fn format_async_frame(frame: &AsyncFrame, selected: bool) -> String
{
    let mut line = format!("#{}", frame.index);
    if selected {
        line.push_str(" *");
    }
    line.push_str(" in ");
    line.push_str(&frame.function);
    if let Some(location) = &frame.await_location {
        line.push_str(" at ");
        line.push_str(&location.file);
        if let Some(number) = location.line {
            let _ = write!(line, ":{number}");
        }
    }
    match frame.state {
        CoroutineState::Suspended { index } => {
            let _ = write!(line, " [suspended #{index}]");
        }
        CoroutineState::Unresumed if frame.polling => line.push_str(" [running]"),
        CoroutineState::Unresumed => line.push_str(" [unresumed]"),
        CoroutineState::Returned => line.push_str(" [returned]"),
        CoroutineState::Panicked => line.push_str(" [panicked]"),
        _ => {}
    }
    line
}

/// `hidden: 6 std, 1 unknown`: the frames an origin filter left out, by origin.
fn hidden_frames(hidden: &HiddenFrames) -> String
{
    let mut text = String::from("hidden:");
    let mut push = |count: u64, origin: &str| {
        if count > 0 {
            let separator = if text.len() > "hidden:".len() { ", " } else { " " };
            let _ = write!(text, "{separator}{count} {origin}");
        }
    };
    push(hidden.user, "user");
    push(hidden.std, "std");
    push(hidden.dependency, "dependency");
    push(hidden.unknown, "unknown");
    text
}

/// `#<index> <pc>[ *] in <function> at <file>:<line>[ [inlined]]`.
///
/// `*` after the address marks the selected frame.
#[must_use]
pub fn format_frame(frame: &Frame) -> String
{
    // Built in pieces: one `format!` with the name as well trips `large_stack_arrays`.
    let mut line = format!("#{} {:#018x}", frame.index, frame.pc.0);
    if frame.selected {
        line.push_str(" *");
    }
    line.push_str(" in ");
    line.push_str(frame.function.as_deref().unwrap_or("??"));
    if let Some(location) = &frame.location {
        line.push_str(" at ");
        line.push_str(&location.file);
        if let Some(number) = location.line {
            line.push(':');
            line.push_str(&number.to_string());
        }
    }
    if frame.kind == FrameKind::Inlined {
        line.push_str(" [inlined]");
    }
    line
}

/// `images`: `<load address> <path>`.
fn images(text: &mut String, list: &ImagesList)
{
    for image in &list.images {
        line(text, format_args!("{} {}", image.load_address, image.path));
    }
}

/// `help`: one command's details, or every command with its summary.
fn help(text: &mut String, help: &Help)
{
    if let [entry] = help.commands.as_slice()
        && let Some(details) = &entry.help
    {
        line(text, format_args!("{details}"));
        return;
    }
    let width = help.commands.iter().map(|entry| entry.name.len()).max().unwrap_or(0);
    for entry in &help.commands {
        line(text, format_args!("{:<width$}  {}", entry.name, entry.summary));
    }
}

// ---- Values ----

/// A resume's `--show` bundle under its stop: `operands:`, the user frames and what they
/// hid, then `locals:`, each value as [`variable_line`] prints it, indented.
fn stop_bundle(text: &mut String, stop: &Stop)
{
    let Some(bundle) = stop.bundle.as_deref() else { return };
    let values = |text: &mut String, title: &str, variables: &[Variable]| {
        line(text, format_args!("{title}:"));
        for variable in variables {
            text.push_str("  ");
            variable_line(text, &variable.name, variable);
        }
    };
    if let Some(operands) = &bundle.operands {
        values(text, "operands", operands);
    }
    if let Some(frames) = &bundle.frames {
        line(text, format_args!("frames:"));
        for frame in frames {
            line(text, format_args!("  {}", format_frame(frame)));
        }
        if let Some(hidden) = bundle.bt_hidden.filter(|hidden| hidden.total() > 0) {
            line(text, format_args!("  {}", hidden_frames(&hidden)));
        }
    }
    if let Some(reason) = &bundle.delta_fallback {
        line(text, format_args!("delta: full ({reason})"));
    }
    if let Some(delta) = &bundle.delta {
        line(text, format_args!("delta (base #{}):", delta.base));
        for change in &delta.changed {
            let _ = write!(text, "  {}: {} -> {}", change.path, change.old, change.new);
            if let Some(handle) = change.children_handle {
                let _ = write!(text, " #{handle}");
            }
            text.push('\n');
        }
        for variable in &delta.new {
            text.push_str("  new ");
            variable_line(text, &variable.name, variable);
        }
        if !delta.gone.is_empty() {
            line(text, format_args!("  gone: {}", delta.gone.join(", ")));
        }
        if !delta.same.is_empty() {
            line(text, format_args!("  same: {}", delta.same.join(", ")));
        }
    }
    if let Some(locals) = &bundle.locals {
        values(text, "locals", locals);
    }
    if let Some(pins) = &bundle.pins
        && !pins.is_empty()
    {
        line(text, format_args!("pins:"));
        for pin in pins {
            let _ = write!(text, "  {} = {}", pin.path, pin.value);
            if let Some(handle) = pin.children_handle {
                let _ = write!(text, " #{handle}");
            }
            text.push('\n');
        }
    }
}

/// `<name>: <type> = <value>`, `?` for an unknown type, then ` #<handle>` when the value
/// has children `expand_value <handle>` can page through.
fn variable_line(text: &mut String, name: &str, variable: &Variable)
{
    let _ = write!(text, "{name}: {}", variable.type_name.as_deref().unwrap_or("?"));
    let _ = write!(text, " = {}", variable.value);
    push_handle(text, variable);
    text.push('\n');
}

/// ` #<handle>` for a value with an `expand_value` handle; nothing for a leaf.
fn push_handle(text: &mut String, variable: &Variable)
{
    if let Some(handle) = variable.children_handle {
        let _ = write!(text, " #{handle}");
    }
}

/// `locals`: one line per variable, then the notices about them.
fn locals(text: &mut String, locals: &Locals)
{
    if locals.variables.is_empty() {
        text.push_str("No variables in scope.\n");
    }
    for variable in &locals.variables {
        variable_line(text, &variable.name, variable);
    }
    text.push_str(&notices::lines(&locals.notices));
}

/// `print`: `<path>: <type> = <value>`, naming the static the root resolved to.
fn print(text: &mut String, print: &Print)
{
    let variable = &print.variable;
    // Name the static the root resolved to, so a short name that matched a static of
    // another module or crate shows which one.
    let name = match &print.static_name {
        Some(name) => format!("{} (static {name})", print.path),
        None => print.path.clone(),
    };
    variable_line(text, &name, variable);
}

/// `globals`: `<name>: <type> = <value> @ <address>`, the address padded to 16 digits,
/// then ` #<handle>` as [`variable_line`] adds it.
fn globals(text: &mut String, globals: &Globals)
{
    if globals.statics.is_empty() {
        match &globals.filter {
            Some(filter) => line(text, format_args!("No statics matching '{filter}'.")),
            None => text.push_str("No statics.\n"),
        }
    }
    for found in &globals.statics {
        let variable = &found.variable;
        // Written in pieces: one `format!` with every argument trips `large_stack_arrays`.
        let _ = write!(text, "{}: {}", variable.name, variable.type_name.as_deref().unwrap_or("?"));
        let _ = write!(text, " = {}", variable.value);
        if let Some(address) = found.address {
            let _ = write!(text, " @ {:#018x}", address.0);
        }
        push_handle(text, variable);
        text.push('\n');
    }
}

/// `query`: the answer's lines, then a footer for a partial, skipped or incomplete walk.
fn query(text: &mut String, result: &QueryResult)
{
    match &result.answer {
        QueryAnswer::Node { variable } => variable_line(text, &result.query, variable),
        QueryAnswer::Count { count } => line(text, format_args!("{count}")),
        QueryAnswer::Keys { keys } => {
            for key in keys {
                line(text, format_args!("{key}"));
            }
        }
        QueryAnswer::Nodes { nodes } => {
            if nodes.is_empty() {
                text.push_str("no matches\n");
            }
            for node in nodes {
                variable_line(text, &node.name, node);
            }
            if let Some(total) = result.total {
                line(
                    text,
                    format_args!("({} matched, {} of {total} visited)", nodes.len(), result.visited),
                );
            }
        }
        QueryAnswer::Extreme {
            variable: Some(variable),
        } => variable_line(text, &variable.name, variable),
        QueryAnswer::Extreme { variable: None } => text.push_str("none\n"),
        QueryAnswer::Unrecognized { kind, .. } => line(text, format_args!("unknown answer: {kind}")),
        QueryAnswer::Variants { counts, other } => {
            for count in counts {
                line(text, format_args!("{}: {}", count.name, count.count));
            }
            if *other > 0 {
                line(text, format_args!("other: {other}"));
            }
        }
    }
    query_footer(text, result);
}

/// The lines after a query's answer that say what it skipped or could not reach.
fn query_footer(text: &mut String, result: &QueryResult)
{
    if let Some(exceeded) = &result.budget_exceeded {
        line(
            text,
            format_args!(
                "partial: stopped at the {} budget; resume with --start {}",
                exceeded.limit, exceeded.cursor
            ),
        );
    }
    if result.skipped > 0 {
        let reason = result.first_error.as_deref().unwrap_or("unreadable");
        line(text, format_args!("skipped {}: {reason}", result.skipped));
    }
    if let Some(reason) = &result.incomplete {
        line(text, format_args!("incomplete: {reason}"));
    }
}

#[cfg(test)]
mod tests
{
    use ferros_core::{Address, Architecture, FrameId, SourceLocation, StackFrame, SymbolLanguage, SymbolName, ThreadId};

    use super::*;

    fn position(file: String, line: u32) -> ferros_core::SourcePosition
    {
        ferros_core::SourcePosition {
            function: None,
            file: Some(file),
            line: Some(line),
        }
    }

    /// Issue #109: an absolute path is read; the same file named by a path relative to
    /// the current directory is not, so a relative debug-info path never shows text.
    #[test]
    fn source_text_only_for_absolute_paths()
    {
        let manifest = env!("CARGO_MANIFEST_DIR");
        let absolute = format!("{manifest}/Cargo.toml");
        assert_eq!(source_text(&position(absolute, 1)).as_deref(), Some("[package]"));
        // The test runs in the crate directory, where this relative path exists.
        assert!(std::path::Path::new("Cargo.toml").exists());
        assert_eq!(source_text(&position("Cargo.toml".into(), 1)), None);
        assert_eq!(source_text(&position("library/core/src/num/mod.rs".into(), 1)), None);
    }

    #[test]
    fn hexdump_formats_full_and_partial_rows()
    {
        let mut bytes = b"Hello".to_vec();
        bytes.extend(0u8..14);
        let text = hexdump(0x1000, &bytes);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                "0x0000000000001000  48 65 6c 6c 6f 00 01 02 03 04 05 06 07 08 09 0a  |Hello...........|",
                "0x0000000000001010  0b 0c 0d                                         |...|",
            ]
        );
        // The `memory` payload carries the same bytes as hex.
        let memory = Memory::new(Address::new(0x1000), &bytes);
        assert_eq!(hexdump_memory(&memory), text);
    }

    #[test]
    fn hexdump_of_nothing_is_empty()
    {
        assert_eq!(hexdump(0x10, &[]), "");
    }

    #[test]
    fn registers_list_arm64_names()
    {
        let mut registers = ferros_core::Registers::new().with_arch(Architecture::Arm64);
        registers.general = (0..31).collect();
        registers.pc = Address::new(0x1234);
        let text = format_registers(&RegisterSet::new(ThreadId::new(1), &registers));
        assert!(text.starts_with("pc   0x0000000000001234\n"), "{text}");
        assert!(text.contains("\nlr   0x000000000000001e\ncpsr "), "{text}");
        assert!(text.contains("\nx28  0x000000000000001c\n"), "{text}");
        assert!(!text.contains("x29"), "{text}");
    }

    #[test]
    fn positions_describe_what_is_known()
    {
        let full = SourcePosition {
            function: Some("app::main".into()),
            file: Some("/w/src/main.rs".into()),
            line: Some(3),
        };
        assert_eq!(describe_position(&full), "app::main at /w/src/main.rs:3");
        let name_only = SourcePosition {
            function: Some("app::main".into()),
            ..SourcePosition::default()
        };
        assert_eq!(describe_position(&name_only), "app::main");
        assert_eq!(describe_position(&SourcePosition::default()), "");
    }

    fn frame(kind: ferros_core::FrameKind, name: Option<&str>, line: Option<u32>) -> StackFrame
    {
        let thread = ThreadId::from(1);
        StackFrame {
            id: FrameId::from_parts(thread, 0, 0, Address::new(0x1000), Address::new(0x2000)),
            thread,
            index: 3,
            kind,
            pc: Address::new(0x1000),
            sp: Address::new(0x2000),
            fp: Address::ZERO,
            return_address: None,
            symbol: name.map(|name| SymbolName::from_debug_info(name.to_owned(), None, SymbolLanguage::Rust)),
            location: line.map(|line| SourceLocation {
                file: "src/main.rs".to_owned(),
                line: Some(line),
                column: None,
            }),
            parameters: Vec::new(),
            status: ferros_core::FrameStatus::Complete,
        }
    }

    fn show(frame: &StackFrame, selected: bool) -> String
    {
        format_frame(&Frame::new(frame, selected))
    }

    #[test]
    fn frames_format_with_location_and_inlined_marker()
    {
        use ferros_core::FrameKind as Kind;
        let main = frame(Kind::Physical, Some("app::main"), Some(7));
        assert_eq!(show(&main, false), "#3 0x0000000000001000 in app::main at src/main.rs:7");
        assert_eq!(show(&main, true), "#3 0x0000000000001000 * in app::main at src/main.rs:7");
        let physical = FrameId::from_parts(ThreadId::from(1), 0, 0, Address::new(0x1000), Address::new(0x2000));
        assert_eq!(
            show(&frame(Kind::Inlined { physical, depth: 0 }, Some("app::f"), Some(2)), false),
            "#3 0x0000000000001000 in app::f at src/main.rs:2 [inlined]"
        );
        assert_eq!(show(&frame(Kind::Physical, None, None), false), "#3 0x0000000000001000 in ??");
        // A name from the symbol table only has no location to print.
        assert_eq!(
            show(&frame(Kind::Physical, Some("_pthread_start"), None), false),
            "#3 0x0000000000001000 in _pthread_start"
        );
    }

    /// A breakpoint stop names the breakpoint, then its position and source line; a
    /// background-terminal signal adds the relaunch hint.
    #[test]
    fn stops_render_as_before()
    {
        let mut stop = Stop::new(StopReason::Breakpoint);
        stop.thread_id = Some(7);
        stop.pc = Some(HexAddress(0x10));
        stop.breakpoint_id = Some(2);
        stop.location = Some(SourcePosition {
            function: Some("app::main".into()),
            file: Some("/w/main.rs".into()),
            line: Some(4),
        });
        stop.source_line = Some("let x = 1;".into());
        assert_eq!(
            describe_stop(&stop),
            "stopped: breakpoint 2 at 0x10 (thread 7)\n  app::main at /w/main.rs:4\n  4  let x = 1;"
        );
        let text = Text { background_io: &[22] };
        let mut signal = Stop::new(StopReason::Signal);
        signal.thread_id = Some(7);
        signal.signal = Some(22);
        let rendered = text.render("continue", "", &ResponseData::Stop(signal));
        assert!(
            rendered.starts_with("stopped: signal 22 (thread 7)\n  the program used the terminal"),
            "{rendered}"
        );
    }

    /// A crash says which address it could not access and why, apart from where the code is,
    /// and what resuming does.
    #[test]
    fn faults_tell_the_bad_address_from_the_code_address()
    {
        use ferros_protocol::{FaultCause, FaultKind};
        const HINT: &str = "'continue' tries the same instruction again and usually stops here again";
        type Case = (Option<u64>, Option<u64>, Option<FaultCause>, &'static str);
        const CASES: &[Case] = &[
            (
                Some(0x10),
                Some(0x8),
                Some(FaultCause::Unmapped),
                "cannot access address 0x8, where there is no memory, from the code at 0x10",
            ),
            (
                Some(0x10),
                Some(0x8),
                Some(FaultCause::NotPermitted),
                "the memory at address 0x8 does not allow this access, from the code at 0x10",
            ),
            (
                Some(0x10),
                Some(0x9),
                Some(FaultCause::Misaligned),
                "address 0x9 is not aligned as this instruction needs, from the code at 0x10",
            ),
            (
                Some(0x10),
                Some(0x8),
                None,
                "the access to address 0x8 failed, from the code at 0x10",
            ),
            (None, Some(0x8), None, "the access to address 0x8 failed"),
            (
                Some(0),
                Some(0),
                Some(FaultCause::Unmapped),
                "the program tried to run code at address 0x0, where there is no memory",
            ),
            (
                Some(0x8),
                Some(0x8),
                Some(FaultCause::NotPermitted),
                "the program tried to run code at address 0x8, in memory that does not allow it",
            ),
            (Some(0x8), Some(0x8), None, "the program tried to run code at address 0x8"),
        ];
        let stop = |kind, pc: Option<u64>, address: Option<u64>, cause: Option<&FaultCause>| {
            let mut stop = Stop::new(StopReason::Fault);
            stop.thread_id = Some(7);
            stop.fault_kind = Some(kind);
            stop.pc = pc.map(HexAddress);
            stop.fault_address = address.map(HexAddress);
            stop.fault_cause = cause.cloned();
            stop
        };
        for (pc, address, cause, expected) in CASES {
            assert_eq!(
                describe_stop(&stop(FaultKind::MemoryAccess, *pc, *address, cause.as_ref())),
                format!("stopped: memory access fault: {expected} (thread 7)\n  {HINT}")
            );
        }
        assert_eq!(
            describe_stop(&stop(FaultKind::IllegalInstruction, Some(0x10), None, None)),
            format!("stopped: illegal instruction in the code at 0x10 (thread 7)\n  {HINT}")
        );
        let mut overflow = stop(
            FaultKind::MemoryAccess,
            Some(0x10),
            Some(0x4000),
            Some(&FaultCause::NotPermitted),
        );
        overflow.stack_overflow = true;
        assert_eq!(
            describe_stop(&overflow),
            format!(
                "stopped: stack overflow: the thread used all of its stack and cannot access address 0x4000 past its end, \
                 from the code at 0x10 (thread 7)\n  the usual cause is a function that keeps calling itself; 'bt 20' \
                 shows the latest calls\n  {HINT}"
            )
        );
    }

    #[test]
    fn panic_stops_render_message_location_and_fallback()
    {
        let mut with_all = Stop::new(StopReason::Panic);
        with_all.thread_id = Some(9);
        with_all.pc = Some(HexAddress(0x100));
        with_all.detail = Some("boom 7".into());
        with_all.location = Some(SourcePosition {
            function: Some("app::boom".into()),
            file: Some("/w/panics.rs".into()),
            line: Some(14),
        });
        with_all.source_line = Some("panic!(\"boom {}\", 7);".into());
        assert_eq!(
            describe_stop(&with_all),
            "stopped: panic: boom 7 at /w/panics.rs:14 (thread 9)\n  14  panic!(\"boom {}\", 7);"
        );

        let mut no_message = Stop::new(StopReason::Panic);
        no_message.thread_id = Some(9);
        no_message.location = with_all.location.clone();
        assert_eq!(describe_stop(&no_message), "stopped: panic at /w/panics.rs:14 (thread 9)");

        let mut empty_message = Stop::new(StopReason::Panic);
        empty_message.thread_id = Some(9);
        empty_message.detail = Some(String::new());
        empty_message.location = with_all.location;
        assert_eq!(describe_stop(&empty_message), "stopped: panic at /w/panics.rs:14 (thread 9)");

        let mut bare = Stop::new(StopReason::Panic);
        bare.thread_id = Some(9);
        assert_eq!(describe_stop(&bare), "stopped: panic (thread 9)");
    }

    #[test]
    fn a_stop_at_an_error_shows_it_and_the_line_of_its_question_mark()
    {
        let mut stop = Stop::from(ferros_core::StopEvent::ErrorPropagated {
            thread: ferros_core::ThreadId::new(9),
            pc: ferros_core::Address::new(0x1000),
            error: Some("Low(5)".to_owned()),
        });
        stop.location = Some(SourcePosition {
            function: Some("app::read".into()),
            file: Some("/w/app.rs".into()),
            line: Some(14),
        });
        stop.source_line = Some("    let page = load()?;".into());
        assert_eq!(
            describe_stop(&stop),
            "stopped: error passed up with ?: Low(5) (thread 9)\n  app::read at /w/app.rs:14\n  14      let page = load()?;"
        );
        let unread = Stop::from(ferros_core::StopEvent::ErrorPropagated {
            thread: ferros_core::ThreadId::new(9),
            pc: ferros_core::Address::new(0x1000),
            error: None,
        });
        assert_eq!(
            describe_stop(&unread),
            "stopped: error passed up with ?: <unavailable: the error could not be read> (thread 9)"
        );
    }

    #[test]
    fn async_tasks_render_with_state_marker_and_await_point()
    {
        let text = Text { background_io: &[] };
        let empty = AsyncTasksList {
            runtime: None,
            tasks: Vec::new(),
            diagnostic: Some("no supported async runtime (tokio) found".into()),
            stop: None,
        };
        assert_eq!(
            text.render("tasks", "", &ResponseData::AsyncTasksList(empty)),
            "no supported async runtime (tokio) found\n"
        );

        let empty_plain = AsyncTasksList {
            runtime: Some("tokio".into()),
            tasks: Vec::new(),
            diagnostic: None,
            stop: None,
        };
        assert_eq!(
            text.render("tasks", "", &ResponseData::AsyncTasksList(empty_plain)),
            "no async tasks\n"
        );

        let list = AsyncTasksList {
            runtime: Some("tokio".into()),
            tasks: vec![
                ferros_protocol::AsyncTask {
                    id: 1,
                    state: AsyncTaskState::Idle,
                    thread_id: None,
                    address: HexAddress(0x1000),
                    future: Some(ferros_protocol::TaskFuture {
                        type_name: "app::outer::{async_fn_env#0}".into(),
                        function: "app::outer".into(),
                        address: HexAddress(0x1040),
                    }),
                    name: None,
                    spawn_location: None,
                },
                ferros_protocol::AsyncTask {
                    id: 2,
                    state: AsyncTaskState::Running,
                    thread_id: Some(77),
                    address: HexAddress(0x2000),
                    future: Some(ferros_protocol::TaskFuture {
                        type_name: "app::worker::{async_fn_env#0}".into(),
                        function: "app::worker".into(),
                        address: HexAddress(0x2040),
                    }),
                    name: Some("bg".into()),
                    spawn_location: None,
                },
            ],
            diagnostic: None,
            stop: None,
        };
        let mut await_points = HashMap::new();
        await_points.insert(
            1,
            AsyncFrame {
                index: 0,
                function: "app::leaf".into(),
                coroutine_type: "app::leaf::{async_fn_env#0}".into(),
                state: CoroutineState::Suspended { index: 0 },
                await_location: Some(ferros_protocol::FrameLocation {
                    file: "/w/src/main.rs".into(),
                    line: Some(69),
                    column: None,
                }),
                address: Some(HexAddress(0x1080)),
                polling: false,
            },
        );
        let ctx = AsyncRenderContext {
            selected_async_frame: Some((1, 0)),
            task_await_points: Some(&await_points),
        };
        let rendered = text.render_with_async("tasks", "", &ResponseData::AsyncTasksList(list), &ctx);
        assert_eq!(
            rendered,
            "* task 1 idle app::leaf at /w/src/main.rs:69\n  task 2 running (thread 77) \"bg\" app::worker\n"
        );
    }

    /// The setting that was asked for, or both, and what is not known is not shown as off.
    #[test]
    fn catch_shows_the_setting_it_was_asked_for()
    {
        let text = Text { background_io: &[] };
        let data = |json: &str| ResponseData::Catch(serde_json::from_str(json).expect("settings"));
        let both = data(r#"{"panic":true,"err":"record","notices":[{"code":"c","message":"m"}]}"#);
        assert_eq!(
            text.render("catch", "", &both),
            "catch panic: on\ncatch err: record\nnote: m\n"
        );
        assert_eq!(text.render("catch", "panic on", &both), "catch panic: on\nnote: m\n");
        assert_eq!(text.render("catch", "err record", &both), "catch err: record\nnote: m\n");
        let discarded = data(r#"{"panic":false,"err":"record","discarded_chains":2}"#);
        let expected = "catch err: record\na new recording begins: 2 recorded error chains were discarded\n";
        assert_eq!(text.render("catch", "err record", &discarded), expected);
        let old = data(r#"{"panic":false}"#);
        assert_eq!(text.render("catch", "", &old), "catch panic: off\n");
    }

    #[test]
    fn error_chains_render_what_is_missing()
    {
        let text = Text { background_io: &[] };
        let render = |json: serde_json::Value| {
            let list = serde_json::from_value(json).expect("chains");
            text.render("catch", "err chains", &ResponseData::ErrorChains(list))
        };
        let cut = serde_json::json!({
            "recording": "ended", "total": 2, "notices": [{"code": "error_capture_capped", "message": "m"}],
            "chains": [{
                "number": 2, "thread_id": 7, "omitted_locals": 1,
                "error_chain": [{"error": "<unavailable: optimized>", "frames": [
                    {"omitted_before": 1, "function": "app::f", "at": "src/main.rs:4"}, {},
                ]}],
            }],
        });
        assert_eq!(
            render(cut),
            "error chains: the last 1 of 2, the newest last (the recording has ended)\nchain 2 (thread 7)\n  error: \
             <unavailable: optimized>\n    (1 function before this one not shown)\n    app::f at src/main.rs:4\n    \
             <unknown function>\n  (1 more variable of its first function not shown)\nnote: m\n"
        );
        let empty = serde_json::json!({"recording": "never", "total": 0, "chains": [], "empty_reason": "why"});
        assert_eq!(render(empty), "no error chains: why\n");
    }

    #[test]
    fn async_task_chains_render_one_line_per_group()
    {
        let text = Text { background_io: &[] };
        let chains = AsyncTaskChains {
            runtime: Some("tokio".into()),
            groups: vec![ferros_protocol::AsyncTaskGroup {
                ids: vec![1, 2],
                state: AsyncTaskState::Idle,
                function: Some("app::leaf".into()),
                at: Some("src/main.rs:4".into()),
                root: Some("app::outer".into()),
            }],
            diagnostic: None,
            stop: None,
        };
        assert_eq!(
            text.render("tasks", "--chains", &ResponseData::AsyncTaskChains(chains)),
            "idle: tasks 1, 2 app::leaf at src/main.rs:4 (in app::outer)\n"
        );
    }

    #[test]
    fn async_tasks_render_spawn_location_when_present()
    {
        let text = Text { background_io: &[] };
        let list = AsyncTasksList {
            runtime: Some("tokio".into()),
            tasks: vec![
                ferros_protocol::AsyncTask {
                    id: 1,
                    state: AsyncTaskState::Idle,
                    thread_id: None,
                    address: HexAddress(0x1000),
                    future: Some(ferros_protocol::TaskFuture {
                        type_name: "app::parked::{async_fn_env#0}".into(),
                        function: "app::parked".into(),
                        address: HexAddress(0x1040),
                    }),
                    name: None,
                    spawn_location: Some(ferros_protocol::FrameLocation {
                        file: "src/main.rs".into(),
                        line: Some(75),
                        column: Some(21),
                    }),
                },
                ferros_protocol::AsyncTask {
                    id: 2,
                    state: AsyncTaskState::Running,
                    thread_id: Some(77),
                    address: HexAddress(0x2000),
                    future: Some(ferros_protocol::TaskFuture {
                        type_name: "app::running::{async_fn_env#0}".into(),
                        function: "app::running".into(),
                        address: HexAddress(0x2040),
                    }),
                    name: None,
                    spawn_location: Some(ferros_protocol::FrameLocation {
                        file: "src/main.rs".into(),
                        line: Some(82),
                        column: None,
                    }),
                },
                ferros_protocol::AsyncTask {
                    id: 3,
                    state: AsyncTaskState::Scheduled,
                    thread_id: None,
                    address: HexAddress(0x3000),
                    future: Some(ferros_protocol::TaskFuture {
                        type_name: "app::plain::{async_fn_env#0}".into(),
                        function: "app::plain".into(),
                        address: HexAddress(0x3040),
                    }),
                    name: None,
                    spawn_location: None,
                },
            ],
            diagnostic: None,
            stop: None,
        };
        let mut await_points = HashMap::new();
        await_points.insert(
            1,
            AsyncFrame {
                index: 0,
                function: "app::parked".into(),
                coroutine_type: "app::parked::{async_fn_env#0}".into(),
                state: CoroutineState::Suspended { index: 0 },
                await_location: Some(ferros_protocol::FrameLocation {
                    file: "/w/src/main.rs".into(),
                    line: Some(20),
                    column: None,
                }),
                address: Some(HexAddress(0x1080)),
                polling: false,
            },
        );
        let ctx = AsyncRenderContext {
            selected_async_frame: None,
            task_await_points: Some(&await_points),
        };
        let rendered = text.render_with_async("tasks", "", &ResponseData::AsyncTasksList(list), &ctx);
        assert_eq!(
            rendered,
            "  task 1 idle app::parked at /w/src/main.rs:20 (spawned at src/main.rs:75:21)\n  task 2 running (thread 77) \
             app::running (spawned at src/main.rs:82)\n  task 3 scheduled app::plain\n"
        );
    }

    #[test]
    fn async_backtrace_and_task_render_frames_and_selection()
    {
        let text = Text { background_io: &[] };
        let bt = AsyncBacktrace {
            task_id: 3,
            frames: vec![
                AsyncFrame {
                    index: 0,
                    function: "app::leaf".into(),
                    coroutine_type: "app::leaf::{async_fn_env#0}".into(),
                    state: CoroutineState::Suspended { index: 0 },
                    await_location: Some(ferros_protocol::FrameLocation {
                        file: "/w/main.rs".into(),
                        line: Some(10),
                        column: None,
                    }),
                    address: Some(HexAddress(0x1000)),
                    polling: false,
                },
                AsyncFrame {
                    index: 1,
                    function: "app::outer".into(),
                    coroutine_type: "app::outer::{async_fn_env#0}".into(),
                    state: CoroutineState::Suspended { index: 1 },
                    await_location: Some(ferros_protocol::FrameLocation {
                        file: "/w/main.rs".into(),
                        line: Some(20),
                        column: None,
                    }),
                    address: Some(HexAddress(0x2000)),
                    polling: false,
                },
            ],
        };

        // `task` with no selection.
        assert_eq!(
            text.render(
                "task",
                "",
                &ResponseData::AsyncBacktrace(AsyncBacktrace {
                    task_id: 0,
                    frames: Vec::new(),
                })
            ),
            "no async task is selected\n"
        );

        // `task 3` prints confirmation and frame 0.
        let selected_ctx = AsyncRenderContext {
            selected_async_frame: Some((3, 0)),
            task_await_points: None,
        };
        assert_eq!(
            text.render_with_async("task", "3", &ResponseData::AsyncBacktrace(bt.clone()), &selected_ctx),
            "selected task 3\n#0 * in app::leaf at /w/main.rs:10 [suspended #0]\n"
        );

        // `backtrace` marks frame 1 when selected.
        let frame1_ctx = AsyncRenderContext {
            selected_async_frame: Some((3, 1)),
            task_await_points: None,
        };
        assert_eq!(
            text.render_with_async("backtrace", "", &ResponseData::AsyncBacktrace(bt), &frame1_ctx),
            "#0 in app::leaf at /w/main.rs:10 [suspended #0]\n#1 * in app::outer at /w/main.rs:20 [suspended #1]\n"
        );
    }

    #[test]
    fn a_frame_polled_on_its_first_poll_reads_running()
    {
        let mut frame = AsyncFrame {
            index: 0,
            function: "app::running".into(),
            coroutine_type: "app::running::{async_fn_env#0}".into(),
            state: CoroutineState::Unresumed,
            await_location: None,
            address: None,
            polling: true,
        };
        assert_eq!(format_async_frame(&frame, false), "#0 in app::running [running]");
        frame.polling = false;
        assert_eq!(format_async_frame(&frame, false), "#0 in app::running [unresumed]");
    }
}
