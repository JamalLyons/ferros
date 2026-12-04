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
//! of the same kind: an entry no longer asked for is deleted from the controller, a new
//! one is added, and one asked for again is kept (with its id and its traps).
//!
//! Before `launch` or `attach` there is no controller: entries are kept unverified, and
//! [`install`] adds them to the controller once the process is stopped at its start,
//! reporting each one that resolved with a `breakpoint` event (`reason: "changed"`).
//! While the program runs, the controller's edit interrupts it, applies the change and
//! resumes it without a stop the client sees (`docs/design/interface-layer.md`).
//!
//! Conditions, hit conditions and log messages are not supported (their capabilities are
//! `false`): such a breakpoint is reported unverified and never set, since trapping
//! unconditionally would stop where the client asked not to.

use ferros_core::controller::Controller;
use ferros_core::{BreakpointLocation, LogicalBreakpoint, LogicalBreakpointId};
use ferros_protocol::dap::{
    Breakpoint, BreakpointEventBody, BreakpointEventReason, Request, SetBreakpointsArguments, SetBreakpointsResponseBody,
    SetExceptionBreakpointsArguments, SetFunctionBreakpointsArguments, Source,
};

use super::lifecycle::arguments;
use super::{Handler, Reply, Server, to_value};

/// Why an entry has no logical breakpoint before the program starts.
const NOT_STARTED: &str = "the program has not started";

/// The handler of `command`, if it is a breakpoint request.
pub(super) fn handler(command: &str) -> Option<Handler>
{
    Some(match command {
        "setBreakpoints" => set_breakpoints,
        "setFunctionBreakpoints" => set_function_breakpoints,
        "setExceptionBreakpoints" => set_exception_breakpoints,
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

/// One breakpoint the client asked for.
#[derive(Debug)]
struct Entry
{
    /// Its DAP id.
    id: i64,
    key: Key,
    /// Its logical breakpoint in the controller, once one was set.
    logical: Option<LogicalBreakpointId>,
    /// Why it is not set: an unsupported condition. Such an entry is never set.
    unsupported: Option<&'static str>,
    /// What was last reported for it.
    reported: Breakpoint,
}

/// The client's breakpoints. See the [module documentation](self).
#[derive(Debug)]
pub(super) struct Table
{
    entries: Vec<Entry>,
    next_id: i64,
}

impl Default for Table
{
    fn default() -> Self
    {
        Self {
            entries: Vec::new(),
            next_id: 1,
        }
    }
}

impl Table
{
    /// The DAP id of the entry whose logical breakpoint is `logical`.
    pub(super) fn dap_id(&self, logical: LogicalBreakpointId) -> Option<i64>
    {
        self.entries
            .iter()
            .find(|entry| entry.logical == Some(logical))
            .map(|entry| entry.id)
    }

    /// Make the entries matching `same_kind` exactly `wanted` (in order, duplicates
    /// sharing one entry), and return the reported breakpoint of each wanted key.
    fn replace(
        &mut self,
        controller: Option<&Controller>,
        same_kind: impl Fn(&Key) -> bool,
        wanted: Vec<(Key, Option<&'static str>)>,
    ) -> Result<Vec<Breakpoint>, String>
    {
        // Delete first: a line asked for again keeps its entry.
        let mut index = 0;
        while index < self.entries.len() {
            let entry = &self.entries[index];
            let keep = !same_kind(&entry.key) || wanted.iter().any(|(key, _)| *key == entry.key);
            if keep {
                index += 1;
                continue;
            }
            if let (Some(controller), Some(logical)) = (controller, entry.logical) {
                controller
                    .delete_breakpoint(logical)
                    .map_err(|error| format!("cannot remove breakpoint {}: {error}", entry.id))?;
            }
            self.entries.remove(index);
        }
        let current = match controller {
            Some(controller) => controller.breakpoints().map_err(|error| error.to_string())?,
            None => Vec::new(),
        };
        let mut reported = Vec::with_capacity(wanted.len());
        for (key, unsupported) in wanted {
            let found = self.entries.iter().position(|entry| entry.key == key);
            let position = found.unwrap_or_else(|| self.add(controller, key, unsupported));
            let entry = &mut self.entries[position];
            if let Some(logical) = entry
                .logical
                .and_then(|id| current.iter().find(|breakpoint| breakpoint.id == id))
            {
                entry.reported = resolved(entry.id, &entry.key, logical);
            }
            reported.push(entry.reported.clone());
        }
        Ok(reported)
    }
}

impl Table
{
    /// Add an entry for `key` (set in `controller` when there is one) and return its
    /// index.
    fn add(&mut self, controller: Option<&Controller>, key: Key, unsupported: Option<&'static str>) -> usize
    {
        let id = self.next_id;
        self.next_id += 1;
        self.entries.push(Entry {
            id,
            reported: unverified(id, &key, unsupported.unwrap_or(NOT_STARTED)),
            key,
            logical: None,
            unsupported,
        });
        let position = self.entries.len() - 1;
        if let Some(controller) = controller {
            set(controller, &mut self.entries[position]);
        }
        position
    }
}

/// Set `entry` in `controller`, recording the logical breakpoint or why it failed.
fn set(controller: &Controller, entry: &mut Entry)
{
    if let Some(reason) = entry.unsupported {
        entry.reported = unverified(entry.id, &entry.key, reason);
        return;
    }
    match controller.set_breakpoint(entry.key.location()) {
        Ok(logical) => {
            entry.logical = Some(logical.id);
            entry.reported = resolved(entry.id, &entry.key, &logical);
        }
        Err(error) => {
            entry.logical = None;
            entry.reported = unverified(entry.id, &entry.key, &error.to_string());
        }
    }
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
        Key::Line { path, line: asked } => (Some(Source::from_path(path.clone())), line.or(Some(i64::from(*asked)))),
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

/// Why a breakpoint with these options cannot be set.
fn unsupported(
    condition: Option<&String>,
    hit_condition: Option<&String>,
    log_message: Option<&String>,
) -> Option<&'static str>
{
    if condition.is_some_and(|text| !text.is_empty()) {
        Some("conditional breakpoints are not supported")
    } else if hit_condition.is_some_and(|text| !text.is_empty()) {
        Some("hit count conditions are not supported")
    } else if log_message.is_some_and(|text| !text.is_empty()) {
        Some("logpoints are not supported")
    } else {
        None
    }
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
        let reason = unsupported(
            breakpoint.condition.as_ref(),
            breakpoint.hit_condition.as_ref(),
            breakpoint.log_message.as_ref(),
        );
        wanted.push((key, reason));
    }
    let controller = server.debuggee.as_ref().map(|debuggee| &debuggee.controller);
    let breakpoints = server.breakpoints.replace(
        controller,
        |key| matches!(key, Key::Line { path: same, .. } if *same == path),
        wanted,
    )?;
    Ok(Some(to_value(SetBreakpointsResponseBody { breakpoints })))
}

fn set_function_breakpoints(server: &mut Server, request: &Request) -> Reply
{
    let arguments: SetFunctionBreakpointsArguments = arguments(request)?;
    let wanted = arguments
        .breakpoints
        .iter()
        .map(|breakpoint| {
            let reason = unsupported(breakpoint.condition.as_ref(), breakpoint.hit_condition.as_ref(), None);
            (Key::Function(breakpoint.name.clone()), reason)
        })
        .collect();
    let controller = server.debuggee.as_ref().map(|debuggee| &debuggee.controller);
    let breakpoints = server
        .breakpoints
        .replace(controller, |key| matches!(key, Key::Function(_)), wanted)?;
    Ok(Some(to_value(SetBreakpointsResponseBody { breakpoints })))
}

/// No exception filters are offered: an empty list (editors send it at every startup) is
/// accepted, any filter is refused.
fn set_exception_breakpoints(_server: &mut Server, request: &Request) -> Reply
{
    let arguments: SetExceptionBreakpointsArguments = arguments(request)?;
    if let Some(filter) = arguments.filters.first() {
        return Err(format!("unknown exception filter: {filter}"));
    }
    Ok(None)
}

/// Set every entry in the new process's controller, which is stopped at its start, and
/// queue a `breakpoint` event (`reason: "changed"`) for each whose report changed (a
/// breakpoint asked for before the start that now resolved). Logical ids of an earlier
/// controller are dropped.
pub(super) fn install(server: &mut Server)
{
    let Some(debuggee) = &server.debuggee else {
        return;
    };
    let mut changed = Vec::new();
    for entry in &mut server.breakpoints.entries {
        entry.logical = None;
        let before = entry.reported.clone();
        set(&debuggee.controller, entry);
        if entry.reported != before {
            changed.push(entry.reported.clone());
        }
    }
    for breakpoint in changed {
        server.queue_event("breakpoint", Some(changed_event(breakpoint)));
    }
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
