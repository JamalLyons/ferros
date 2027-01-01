//! Breakpoint requests: `setBreakpoints`, `setFunctionBreakpoints` and
//! `setExceptionBreakpoints`, and the `breakpoint` events that report a breakpoint
//! changing on its own.
//!
//! ## The table
//!
//! DAP sends the complete list of one source's breakpoints (or of the function
//! breakpoints) each time; the engine keeps logical breakpoints one by one. [`Table`]
//! holds one [`Entry`] per breakpoint the client asked for: its DAP id, what was asked
//! (a source line, a function), the controller's logical breakpoint once one exists, and
//! the [`Breakpoint`] last reported for it. A request diffs its list against the entries
//! of the same kind: an entry asked for again with the same options and in force (set,
//! or waiting for the start) is kept with its id and its traps; any other is deleted and
//! the location set anew, keeping its DAP id, so a changed condition takes effect and a
//! set that failed is tried again. The deletions and additions of one request are one
//! controller edit ([`Requester::edit_breakpoints`](ferros_controller::Requester::edit_breakpoints)).
//!
//! Before `launch` or `attach` there is no controller: entries are kept unverified, and
//! [`install_before_start`] adds them to the controller before the process starts,
//! then [`finish_install`] reports each one that resolved with a `breakpoint` event
//! (`reason: "changed"`).
//! While the program runs, that edit interrupts it once, applies every change and
//! resumes it without a stop the client sees (`docs/design/interface-layer.md`).
//! While a step (`next`, `stepIn`, `stepOut`) is still outstanding the controller
//! refuses the edit instead ([`StepEditPolicy::Reject`](ferros_controller::StepEditPolicy::Reject)):
//! holding it until the step stops would leave the server thread waiting for that reply.
//!
//! A deletion that fails leaves its entry and its trap. The response still lists only
//! the breakpoints asked for, so each such entry is announced with a `breakpoint` event
//! (`reason: "new"`) under its DAP id, and the failure is written to the Debug Console.
//!
//! Breakpoints may carry a value `condition` (`<path> <op> <literal>`), a
//! `hitCondition` (`<n>`, `== <n>`, `>= <n>`, or `% <n>`), and (on source breakpoints) a
//! `logMessage` (`text {path} text`, emitted as a console `output` event). A breakpoint
//! whose condition, hit condition or log message fails to parse is reported unverified
//! with the parser's message and never set.
//!
//! ## Exception filters
//!
//! The one filter offered is [`RUST_PANIC_FILTER`] ("Rust panic"): while it is on, the
//! controller's break-on-panic stops the program when a panic begins, caught or not, and
//! the stop is a `stopped` event with reason `exception` and the panic message in its
//! `text`. Like the breakpoints, the choice is kept in the [`Table`] across launches and
//! applied to each new controller by [`install_before_start`]. `exceptionInfo` describes the current
//! stop's panic, signal or fault.

use ferros_controller::{BreakpointEdits, BreakpointSpec, Controller};
use ferros_core::values::{LogMessage, ValueCondition};
use ferros_core::{BreakpointLocation, DebuggerError, HitCondition, LogicalBreakpoint, LogicalBreakpointId, StopEvent};
use ferros_protocol::dap::events::core_thread;
use ferros_protocol::dap::{
    Breakpoint, BreakpointEventBody, BreakpointEventReason, ExceptionBreakMode, ExceptionInfoArguments,
    ExceptionInfoResponseBody, HARDWARE_BREAKPOINT_MODE, OutputCategory, OutputEventBody, RUST_PANIC_FILTER, Request,
    SetBreakpointsArguments, SetBreakpointsResponseBody, SetExceptionBreakpointsArguments, SetFunctionBreakpointsArguments,
    Source, StoppedEventBody,
};

use super::lifecycle::arguments;
use super::{Handler, Reply, Server, to_value};
use crate::platform;

/// Why an entry has no logical breakpoint before the program starts.
const NOT_STARTED: &str = "the program has not started";

/// The handler of `command`, if it is a breakpoint request.
pub(super) fn handler(command: &str) -> Option<Handler>
{
    Some(match command {
        "setBreakpoints" => set_breakpoints,
        "setFunctionBreakpoints" => set_function_breakpoints,
        "setExceptionBreakpoints" => set_exception_breakpoints,
        "exceptionInfo" => exception_info,
        _ => return None,
    })
}

/// What a breakpoint was asked for at.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Key
{
    /// A line of the source at this path, as the client named it.
    Line
    {
        path: String, line: u32
    },
    /// A function.
    Function(String),
}

impl Key
{
    fn location(&self) -> BreakpointLocation
    {
        match self {
            Self::Line { path, line } => BreakpointLocation::Line {
                file: path.clone(),
                line: *line,
            },
            Self::Function(name) => BreakpointLocation::Function(name.clone()),
        }
    }
}

/// Parsed conditions for a breakpoint (all `None` for an unconditional breakpoint).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Conditions
{
    hit_condition: Option<HitCondition>,
    condition: Option<ValueCondition>,
    log_message: Option<LogMessage>,
    /// Its `mode` is [`HARDWARE_BREAKPOINT_MODE`].
    hardware: bool,
}

impl Conditions
{
    fn spec(&self, key: &Key) -> BreakpointSpec
    {
        BreakpointSpec {
            location: key.location(),
            hit_condition: self.hit_condition,
            condition: self.condition.clone(),
            log_message: self.log_message.clone(),
            log_collect: None,
            hardware: self.hardware,
        }
    }
}

/// The parsed options of a requested breakpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Options
{
    /// Valid (possibly empty) conditions: the breakpoint can be set.
    Valid(Conditions),
    /// An unparsable condition, hit condition or log message: reported unverified with
    /// this message and never set.
    Invalid(String),
}

impl Options
{
    fn is_invalid(&self) -> bool
    {
        matches!(self, Self::Invalid(_))
    }

    fn invalid_reason(&self) -> Option<&str>
    {
        match self {
            Self::Valid(_) => None,
            Self::Invalid(reason) => Some(reason),
        }
    }
}

/// One breakpoint the client asked for.
#[derive(Debug)]
struct Entry
{
    /// Its DAP id.
    id: i64,
    key: Key,
    /// Its logical breakpoint in the controller, once one was set.
    logical: Option<LogicalBreakpointId>,
    /// Parsed conditions, or why the breakpoint cannot be set.
    options: Options,
    /// What was last reported for it.
    reported: Breakpoint,
}

/// The client's breakpoints. See the [module documentation](self).
#[derive(Debug)]
pub(super) struct Table
{
    entries: Vec<Entry>,
    next_id: i64,
    /// The [`RUST_PANIC_FILTER`] exception filter is on.
    break_on_panic: bool,
}

impl Default for Table
{
    fn default() -> Self
    {
        Self {
            entries: Vec::new(),
            next_id: 1,
            break_on_panic: false,
        }
    }
}

impl Table
{
    /// Drop every logical breakpoint id (used when a start fails before the controller is
    /// kept).
    pub(super) fn clear_logical(&mut self)
    {
        for entry in &mut self.entries {
            entry.logical = None;
        }
    }

    /// The DAP id of the entry whose logical breakpoint is `logical`.
    pub(super) fn dap_id(&self, logical: LogicalBreakpointId) -> Option<i64>
    {
        self.entries
            .iter()
            .find(|entry| entry.logical == Some(logical))
            .map(|entry| entry.id)
    }

    /// Make the entries matching `same_kind` exactly `wanted` (in order; identical
    /// duplicates share one entry), and return the reported breakpoint of each wanted
    /// one. See [`plan`] for which entries are kept. While a process exists, every
    /// deletion and addition goes to the controller as one edit, so a moved breakpoint
    /// never leaves a moment with neither trap.
    fn replace(
        &mut self,
        command: &str,
        controller: Option<&Controller>,
        same_kind: impl Fn(&Key) -> bool,
        wanted: &[(Key, Options)],
    ) -> Result<Edited, String>
    {
        let plan = plan(&self.entries, controller.is_some(), &same_kind, wanted);
        let BreakpointEdits { deleted, added } = apply_edit(controller, &self.entries, &plan)
            .map_err(|error| edit_error(command, &error, "cannot change breakpoints"))?;

        // An entry whose deletion failed stays, so its trap keeps its DAP id. The
        // other deletions and the additions have already been applied.
        let mut notes = Vec::new();
        let mut undeleted = Vec::new();
        let mut deleted = deleted.into_iter();
        for &index in &plan.delete {
            let entry = &self.entries[index];
            if entry.logical.is_some()
                && let Some(Some(error)) = deleted.next()
            {
                notes.push(format!("cannot remove breakpoint {}: {error}; it stays set", entry.id));
                undeleted.push(index);
            }
        }
        let undeleted_ids: Vec<i64> = undeleted.iter().map(|&index| self.entries[index].id).collect();

        // A replaced entry's DAP id passes to the new entry for the same location.
        let mut free_ids: Vec<(Key, i64)> = plan
            .delete
            .iter()
            .filter(|index| !undeleted.contains(index))
            .map(|&index| (self.entries[index].key.clone(), self.entries[index].id))
            .collect();
        let mut added = added.into_iter();
        let mut new_entries = Vec::with_capacity(plan.new.len());
        for (key, options) in plan.new {
            let id = if let Some(position) = free_ids.iter().position(|(free, _)| *free == key) {
                free_ids.remove(position).1
            } else {
                let id = self.next_id;
                self.next_id += 1;
                id
            };
            let reported = unverified(id, &key, options.invalid_reason().unwrap_or(NOT_STARTED));
            let invalid = options.is_invalid();
            let mut entry = Entry {
                id,
                reported,
                key,
                logical: None,
                options,
            };
            if controller.is_some() && !invalid {
                match added.next() {
                    Some(Ok(logical)) => {
                        entry.logical = Some(logical.id);
                        entry.reported = resolved(entry.id, &entry.key, &logical);
                    }
                    Some(Err(error)) => entry.reported = unverified(entry.id, &entry.key, &error.to_string()),
                    None => {}
                }
            }
            new_entries.push(entry);
        }

        // Rebuild: other kinds and undeleted entries, then the kept ones, then the new.
        let mut old: Vec<Option<Entry>> = std::mem::take(&mut self.entries).into_iter().map(Some).collect();
        for (index, slot) in old.iter_mut().enumerate() {
            let stays = slot.as_ref().is_some_and(|entry| !same_kind(&entry.key)) || undeleted.contains(&index);
            if stays && let Some(entry) = slot.take() {
                self.entries.push(entry);
            }
        }
        let mut positions = vec![usize::MAX; old.len()];
        for &index in &plan.keep {
            if let Some(entry) = old[index].take() {
                positions[index] = self.entries.len();
                self.entries.push(entry);
            }
        }
        let first_new = self.entries.len();
        self.entries.extend(new_entries);

        let current = read_back(controller, &mut notes);
        // Each requested breakpoint, as it stands (`verified` and `message`). A
        // failed removal is not a failed request: the table and the debuggee already
        // reflect the deletions that succeeded and the breakpoints the client asked for.
        let reported = plan
            .slots
            .into_iter()
            .map(|slot| {
                let position = match slot {
                    Slot::Kept(index) => positions[index],
                    Slot::New(index) => first_new + index,
                };
                self.entries[position].refresh(&current)
            })
            .collect();
        // The entries left behind are reported apart, so the client learns their ids.
        let kept = self
            .entries
            .iter_mut()
            .filter(|entry| undeleted_ids.contains(&entry.id))
            .map(|entry| entry.refresh(&current))
            .collect();
        Ok(Edited { reported, kept, notes })
    }
}

/// Apply `plan`'s deletions and additions to `controller` as one edit.
fn apply_edit(controller: Option<&Controller>, entries: &[Entry], plan: &Plan) -> ferros_core::Result<BreakpointEdits>
{
    let Some(controller) = controller.filter(|_| !plan.delete.is_empty() || !plan.set.is_empty()) else {
        return Ok(BreakpointEdits {
            deleted: Vec::new(),
            added: Vec::new(),
        });
    };
    let delete = plan.delete.iter().filter_map(|&index| entries[index].logical).collect();
    let add = plan
        .set
        .iter()
        .map(|&slot| match &plan.new[slot] {
            (key, Options::Valid(conditions)) => conditions.spec(key),
            (_, Options::Invalid(_)) => unreachable!("only valid entries are scheduled in plan.set"),
        })
        .collect();
    // A failed edit changed nothing: the table stays as it was.
    controller.edit_conditional_breakpoints(delete, add)
}

/// The message for request `command`'s failed edit: `prefix: error`, or, for an edit the
/// controller refused because a step runs ([`StepEditPolicy::Reject`]), what to do.
///
/// [`StepEditPolicy::Reject`]: ferros_controller::StepEditPolicy::Reject
fn edit_error(command: &str, error: &DebuggerError, prefix: &str) -> String
{
    if matches!(error, DebuggerError::EditDuringStep) {
        format!("cannot '{command}' while a step runs; wait for its stop or send 'pause' first")
    } else {
        format!("{prefix}: {error}")
    }
}

/// The controller's breakpoints after an edit. The edit is applied, so a failed read
/// falls back to what the edit reported (an empty list here), noted in `notes`, rather
/// than failing a request whose changes took effect.
fn read_back(controller: Option<&Controller>, notes: &mut Vec<String>) -> Vec<LogicalBreakpoint>
{
    match controller.map(|c| c.breakpoints()) {
        Some(Ok(current)) => current,
        Some(Err(error)) => {
            notes.push(format!("cannot read the breakpoints after the edit: {error}"));
            Vec::new()
        }
        None => Vec::new(),
    }
}

impl Entry
{
    /// Update the report from `current` (the controller's breakpoints), if its logical
    /// breakpoint is there, and return it.
    fn refresh(&mut self, current: &[LogicalBreakpoint]) -> Breakpoint
    {
        if let Some(logical) = self
            .logical
            .and_then(|id| current.iter().find(|breakpoint| breakpoint.id == id))
        {
            self.reported = resolved(self.id, &self.key, logical);
        }
        self.reported.clone()
    }
}

/// What [`Table::replace`] did.
#[derive(Debug)]
struct Edited
{
    /// Each requested breakpoint, in the order asked: the response body.
    reported: Vec<Breakpoint>,
    /// Breakpoints the client dropped whose removal failed: their traps stay, so each is
    /// announced with a `breakpoint` event (`reason: "new"`) under its DAP id.
    kept: Vec<Breakpoint>,
    /// Debug Console lines: each failed removal, a failed read after the edit.
    notes: Vec<String>,
}

/// Queue what `edited` must tell the client besides the response, and return the
/// response body.
fn report(server: &mut Server, edited: Edited) -> SetBreakpointsResponseBody
{
    for note in edited.notes {
        server.queue_event(
            "output",
            Some(OutputEventBody {
                category: OutputCategory::Console,
                output: format!("ferros dap: {note}\n"),
            }),
        );
    }
    for breakpoint in edited.kept {
        server.queue_event(
            "breakpoint",
            Some(BreakpointEventBody {
                reason: BreakpointEventReason::New,
                breakpoint,
            }),
        );
    }
    SetBreakpointsResponseBody {
        breakpoints: edited.reported,
    }
}

/// Where a wanted breakpoint's entry comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot
{
    /// The existing entry at this index.
    Kept(usize),
    /// The new entry at this index of [`Plan::new`].
    New(usize),
}

/// What one request changes in the table.
#[derive(Debug, Default)]
struct Plan
{
    /// Indexes of existing entries kept as they are.
    keep: Vec<usize>,
    /// Indexes of existing entries of the request's kind that go.
    delete: Vec<usize>,
    /// New entries: what was asked and its parsed options (or parse error).
    new: Vec<(Key, Options)>,
    /// Indexes into `new` of entries to set in the controller.
    set: Vec<usize>,
    /// Per wanted breakpoint, its entry.
    slots: Vec<Slot>,
}

/// Which entries of the kind `same_kind` stay for `wanted`. An entry is kept only when it
/// is asked for again with the same options and is in force: set in the controller, never
/// to be set (invalid options), or waiting for the start (`started` false). Any other
/// entry for that location is replaced, so a changed condition takes effect and a failed
/// set is tried again. Duplicates share an entry only when their options match too.
fn plan(entries: &[Entry], started: bool, same_kind: &impl Fn(&Key) -> bool, wanted: &[(Key, Options)]) -> Plan
{
    let mut plan = Plan::default();
    for (key, options) in wanted {
        let same = |other: &Key, other_options: &Options| other == key && other_options == options;
        let earlier = plan.slots.iter().copied().find(|slot| match *slot {
            Slot::Kept(index) => same(&entries[index].key, &entries[index].options),
            Slot::New(index) => same(&plan.new[index].0, &plan.new[index].1),
        });
        if let Some(slot) = earlier {
            plan.slots.push(slot);
            continue;
        }
        let in_force = |entry: &Entry| entry.logical.is_some() || entry.options.is_invalid() || !started;
        let existing = entries.iter().enumerate().position(|(index, entry)| {
            same_kind(&entry.key) && same(&entry.key, &entry.options) && in_force(entry) && !plan.keep.contains(&index)
        });
        if let Some(index) = existing {
            plan.keep.push(index);
            plan.slots.push(Slot::Kept(index));
        } else {
            if !options.is_invalid() {
                plan.set.push(plan.new.len());
            }
            plan.slots.push(Slot::New(plan.new.len()));
            plan.new.push((key.clone(), options.clone()));
        }
    }
    plan.delete = (0..entries.len())
        .filter(|index| same_kind(&entries[*index].key) && !plan.keep.contains(index))
        .collect();
    plan
}

/// The report of a breakpoint that has no logical breakpoint, for `reason`.
fn unverified(id: i64, key: &Key, reason: &str) -> Breakpoint
{
    let (source, line) = match key {
        Key::Line { path, line } => (Some(Source::from_path(path.clone())), Some(i64::from(*line))),
        Key::Function(_) => (None, None),
    };
    Breakpoint {
        id: Some(id),
        verified: false,
        message: Some(reason.to_owned()),
        source,
        line,
    }
}

/// The report of `logical`: verified once it resolved, at the line of its first site (a
/// source breakpoint keeps the client's path, so the client finds its own file).
fn resolved(id: i64, key: &Key, logical: &LogicalBreakpoint) -> Breakpoint
{
    let site = logical.sites.first().map(|site| &site.position);
    let verified = logical.pending.is_none() && site.is_some();
    let line = site.and_then(|position| position.line).map(i64::from);
    let (source, line) = match key {
        Key::Line { path, line: asked } => (
            Some(Source::from_path(path.clone())),
            line.or_else(|| Some(i64::from(*asked))),
        ),
        Key::Function(_) => (site.and_then(|position| position.file.clone()).map(Source::from_path), line),
    };
    Breakpoint {
        id: Some(id),
        verified,
        message: if verified {
            None
        } else {
            Some(
                logical
                    .pending
                    .clone()
                    .unwrap_or_else(|| "no code at this location".to_owned()),
            )
        },
        source,
        line,
    }
}

/// Parse a DAP `hitCondition`: `<n>`, `== <n>`, `>= <n>`, or `% <n>`.
fn parse_hit_condition(text: &str) -> Result<HitCondition, String>
{
    let text = text.trim();
    let (op, rest) = if let Some(rest) = text.strip_prefix("==") {
        ("==", rest)
    } else if let Some(rest) = text.strip_prefix(">=") {
        (">=", rest)
    } else if let Some(rest) = text.strip_prefix('%') {
        ("%", rest)
    } else {
        ("==", text)
    };
    let count = rest
        .trim()
        .parse::<u64>()
        .map_err(|_| format!("invalid hit condition `{text}`: expected <n>, == <n>, >= <n>, or % <n>"))?;
    match op {
        "==" => Ok(HitCondition::Equal(count)),
        ">=" => Ok(HitCondition::GreaterOrEqual(count)),
        "%" => {
            if count == 0 {
                return Err("hit condition modulo must be at least 1".to_owned());
            }
            Ok(HitCondition::Multiple(count))
        }
        _ => unreachable!(),
    }
}

/// Parse a breakpoint's optional `condition`, `hitCondition`, `logMessage` and `mode`.
fn parse_options(
    condition: Option<&str>,
    hit_condition: Option<&str>,
    log_message: Option<&str>,
    mode: Option<&str>,
) -> Options
{
    let hardware = match mode {
        None => false,
        Some(HARDWARE_BREAKPOINT_MODE) => true,
        Some(other) => return Options::Invalid(format!("unknown breakpoint mode '{other}'")),
    };
    let condition = match condition.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => match ValueCondition::parse(text) {
            Ok(parsed) => Some(parsed),
            Err(error) => return Options::Invalid(error),
        },
        None => None,
    };
    let hit_condition = match hit_condition.map(str::trim).filter(|text| !text.is_empty()) {
        Some(text) => match parse_hit_condition(text) {
            Ok(parsed) => Some(parsed),
            Err(error) => return Options::Invalid(error),
        },
        None => None,
    };
    let log_message = match log_message.filter(|text| !text.is_empty()) {
        Some(text) => match LogMessage::parse(text) {
            Ok(parsed) => Some(parsed),
            Err(error) => return Options::Invalid(error),
        },
        None => None,
    };
    Options::Valid(Conditions {
        hit_condition,
        condition,
        log_message,
        hardware,
    })
}

fn set_breakpoints(server: &mut Server, request: &Request) -> Reply
{
    let arguments: SetBreakpointsArguments = arguments(request)?;
    let path = arguments
        .source
        .path
        .ok_or_else(|| "setBreakpoints needs a source with a path".to_owned())?;
    let mut wanted = Vec::with_capacity(arguments.breakpoints.len());
    for breakpoint in &arguments.breakpoints {
        let line = u32::try_from(breakpoint.line)
            .ok()
            .filter(|line| *line > 0)
            .ok_or_else(|| format!("invalid line {}", breakpoint.line))?;
        let key = Key::Line {
            path: path.clone(),
            line,
        };
        let options = parse_options(
            breakpoint.condition.as_deref(),
            breakpoint.hit_condition.as_deref(),
            breakpoint.log_message.as_deref(),
            breakpoint.mode.as_deref(),
        );
        wanted.push((key, options));
    }
    let controller = server.debuggee.as_ref().map(|debuggee| &debuggee.controller);
    let edited = server.breakpoints.replace(
        "setBreakpoints",
        controller,
        |key| matches!(key, Key::Line { path: same, .. } if *same == path),
        &wanted,
    )?;
    Ok(Some(to_value(report(server, edited))))
}

fn set_function_breakpoints(server: &mut Server, request: &Request) -> Reply
{
    let arguments: SetFunctionBreakpointsArguments = arguments(request)?;
    let wanted: Vec<_> = arguments
        .breakpoints
        .iter()
        .map(|breakpoint| {
            let options = parse_options(
                breakpoint.condition.as_deref(),
                breakpoint.hit_condition.as_deref(),
                None,
                breakpoint.mode.as_deref(),
            );
            (Key::Function(breakpoint.name.clone()), options)
        })
        .collect();
    let controller = server.debuggee.as_ref().map(|debuggee| &debuggee.controller);
    let edited = server.breakpoints.replace(
        "setFunctionBreakpoints",
        controller,
        |key| matches!(key, Key::Function(_)),
        &wanted,
    )?;
    Ok(Some(to_value(report(server, edited))))
}

/// Turn the [`RUST_PANIC_FILTER`] exception filter on or off: on when `filters` names
/// it, off for an empty list (editors send one at every startup). Any other filter is
/// refused and changes nothing. With a process, the controller's break-on-panic is set
/// at once (under an interrupt and resume while it runs); before one, [`install_before_start`] sets
/// it.
fn set_exception_breakpoints(server: &mut Server, request: &Request) -> Reply
{
    let arguments: SetExceptionBreakpointsArguments = arguments(request)?;
    if let Some(filter) = arguments.filters.iter().find(|filter| *filter != RUST_PANIC_FILTER) {
        return Err(format!("unknown exception filter: {filter}"));
    }
    let enabled = !arguments.filters.is_empty();
    if let Some(debuggee) = &server.debuggee {
        debuggee.controller.set_break_on_panic(enabled).map_err(|error| {
            let prefix = format!("cannot turn break-on-panic {}", if enabled { "on" } else { "off" });
            edit_error("setExceptionBreakpoints", &error, &prefix)
        })?;
    }
    server.breakpoints.break_on_panic = enabled;
    Ok(None)
}

/// Describe the exception the program stopped at on `threadId`: a panic (with its
/// message), a signal, a fault or an error passed up with `?`. Fails when the current stop is not one of those on that
/// thread.
fn exception_info(server: &mut Server, request: &Request) -> Reply
{
    let arguments: ExceptionInfoArguments = arguments(request)?;
    let debuggee = server.debuggee.as_ref().ok_or("there is no process")?;
    let status = debuggee.controller.status().map_err(|error| error.to_string())?;
    let stop = status
        .last_stop
        .filter(|_| !status.running)
        .filter(|stop| stop.thread() == Some(core_thread(arguments.thread_id)));
    let (exception_id, break_mode) = match &stop {
        Some(StopEvent::Panic { .. }) => (RUST_PANIC_FILTER, ExceptionBreakMode::Always),
        Some(StopEvent::Signal { .. }) => ("signal", ExceptionBreakMode::Unhandled),
        Some(StopEvent::Fault { .. }) => ("fault", ExceptionBreakMode::Unhandled),
        Some(StopEvent::ErrorPropagated { .. }) => ("error_propagated", ExceptionBreakMode::Always),
        _ => return Err(format!("thread {} is not stopped at an exception", arguments.thread_id)),
    };
    let description = stop
        .and_then(|stop| {
            let pc = debuggee
                .controller
                .stop_details(stop.clone())
                .ok()
                .and_then(|details| details.pc);
            StoppedEventBody::from_stop(&stop, platform::signal_name, pc)
        })
        .and_then(|body| body.text);
    Ok(Some(to_value(ExceptionInfoResponseBody {
        exception_id: exception_id.to_owned(),
        description,
        break_mode,
    })))
}

/// Set every pre-launch entry in `controller` before `controller.start` runs, so locations
/// that cannot resolve at launch (for example in a library loaded later with `dlopen`)
/// stay pending in the session and keep their logical ids. Also applies the
/// [`RUST_PANIC_FILTER`] setting.
pub(super) fn install_before_start(table: &mut Table, controller: &Controller) -> Result<(), String>
{
    for entry in &mut table.entries {
        entry.logical = None;
        let Options::Valid(conditions) = &entry.options else {
            if let Options::Invalid(reason) = &entry.options {
                entry.reported = unverified(entry.id, &entry.key, reason);
            }
            continue;
        };
        match controller.set_conditional_breakpoint(
            entry.key.location(),
            conditions.hit_condition,
            conditions.condition.clone(),
            conditions.log_message.clone(),
        ) {
            Ok(logical) => entry.logical = Some(logical.id),
            Err(error) => {
                entry.logical = None;
                entry.reported = unverified(entry.id, &entry.key, &error.to_string());
            }
        }
    }
    if table.break_on_panic {
        controller.set_break_on_panic(true).map_err(|error| error.to_string())
    } else {
        Ok(())
    }
}

/// Queue a `breakpoint` event (`reason: "changed"`) for every entry whose report changed
/// when the process started, and report a failed break-on-panic setup to the Debug Console.
pub(super) fn finish_install(server: &mut Server, panics: Result<(), String>)
{
    for changed in refresh(server) {
        server.queue_event("breakpoint", Some(changed));
    }
    if let Err(error) = panics {
        server.queue_event(
            "output",
            Some(OutputEventBody {
                category: OutputCategory::Console,
                output: format!("ferros dap: cannot stop on panics: {error}\n"),
            }),
        );
    }
}

/// Apply one asynchronous [`LogicalBreakpoint`] update (for example a pending breakpoint
/// that resolved when a shared library loaded) and return a `breakpoint` event if its
/// reported state changed.
pub(super) fn update(table: &mut Table, logical: &LogicalBreakpoint) -> Option<BreakpointEventBody>
{
    let entry = table.entries.iter_mut().find(|entry| entry.logical == Some(logical.id))?;
    let report = resolved(entry.id, &entry.key, logical);
    if report == entry.reported {
        return None;
    }
    entry.reported = report.clone();
    Some(changed_event(report))
}

/// The reports of entries whose logical breakpoint changed since it was last reported (a
/// site lost or found), updated in the table. Called at each stop.
pub(super) fn refresh(server: &mut Server) -> Vec<BreakpointEventBody>
{
    let Some(debuggee) = &server.debuggee else {
        return Vec::new();
    };
    if server.breakpoints.entries.iter().all(|entry| entry.logical.is_none()) {
        return Vec::new();
    }
    let Ok(current) = debuggee.controller.breakpoints() else {
        return Vec::new();
    };
    let mut changed = Vec::new();
    for entry in &mut server.breakpoints.entries {
        let Some(logical) = entry
            .logical
            .and_then(|id| current.iter().find(|breakpoint| breakpoint.id == id))
        else {
            continue;
        };
        let report = resolved(entry.id, &entry.key, logical);
        if report != entry.reported {
            entry.reported = report.clone();
            changed.push(changed_event(report));
        }
    }
    changed
}

fn changed_event(breakpoint: Breakpoint) -> BreakpointEventBody
{
    BreakpointEventBody {
        reason: BreakpointEventReason::Changed,
        breakpoint,
    }
}

#[cfg(test)]
mod tests
{
    use ferros_core::HitCondition;

    use super::{
        Conditions, Entry, Key, LogicalBreakpointId, Options, Slot, parse_hit_condition, parse_options, plan, unverified,
    };

    fn line(line: u32) -> Key
    {
        Key::Line {
            path: "/src/main.rs".to_owned(),
            line,
        }
    }

    fn plain() -> Options
    {
        Options::Valid(Conditions::default())
    }

    fn entry(id: i64, key: Key, logical: Option<u64>, options: Options) -> Entry
    {
        Entry {
            id,
            reported: unverified(id, &key, "x"),
            key,
            logical: logical.map(LogicalBreakpointId::new),
            options,
        }
    }

    /// A planted entry asked for again with the same options is kept.
    #[test]
    fn a_planted_entry_asked_again_is_kept()
    {
        let entries = vec![entry(1, line(10), Some(1), plain())];
        let wanted = vec![(line(10), plain())];
        let plan = plan(&entries, true, &|_: &Key| true, &wanted);
        assert_eq!(plan.keep, [0]);
        assert!(plan.delete.is_empty() && plan.new.is_empty());
    }

    /// A location whose set failed (no logical breakpoint) is set again.
    #[test]
    fn a_failed_set_is_retried()
    {
        let entries = vec![entry(1, line(10), None, plain())];
        let wanted = vec![(line(10), plain())];
        let plan = plan(&entries, true, &|_: &Key| true, &wanted);
        assert_eq!(plan.delete, [0]);
        assert_eq!(plan.set, [0]);
        assert_eq!(plan.slots, [Slot::New(0)]);
    }

    /// A condition added to a planted breakpoint replaces it (its trap is deleted), and
    /// an invalid condition is never scheduled for setting.
    #[test]
    fn changed_options_replace_the_entry()
    {
        let cond = parse_options(Some("x == 1"), None, None, None);
        let invalid = Options::Invalid("bad condition".to_owned());
        let entries = vec![
            entry(1, line(10), Some(1), plain()),
            entry(2, line(20), None, invalid.clone()),
        ];
        let wanted = vec![(line(10), invalid.clone()), (line(20), cond.clone())];
        let plan = plan(&entries, true, &|_: &Key| true, &wanted);
        assert_eq!(plan.delete, [0, 1]);
        assert_eq!(plan.new, vec![(line(10), invalid), (line(20), cond)]);
        assert_eq!(plan.set, [1], "only the valid entry is set");
    }

    /// Before the start an unset entry is in force and kept.
    #[test]
    fn an_entry_waiting_for_the_start_is_kept()
    {
        let entries = vec![entry(1, line(10), None, plain())];
        let wanted = vec![(line(10), plain())];
        let plan = plan(&entries, false, &|_: &Key| true, &wanted);
        assert_eq!(plan.keep, [0]);
        assert_eq!(plan.set, Vec::<usize>::new());
    }

    #[test]
    fn hit_condition_parser_accepts_bare_and_operator_forms()
    {
        assert_eq!(parse_hit_condition("5"), Ok(HitCondition::Equal(5)));
        assert_eq!(parse_hit_condition("== 5"), Ok(HitCondition::Equal(5)));
        assert_eq!(parse_hit_condition("==5"), Ok(HitCondition::Equal(5)));
        assert_eq!(parse_hit_condition(">= 3"), Ok(HitCondition::GreaterOrEqual(3)));
        assert_eq!(parse_hit_condition("% 4"), Ok(HitCondition::Multiple(4)));
        assert!(parse_hit_condition("% 0").is_err());
        assert!(parse_hit_condition("!= 5").is_err());
        assert!(parse_hit_condition("bogus").is_err());
    }
}
