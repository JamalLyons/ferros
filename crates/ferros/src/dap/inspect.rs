//! Inspection of the stopped program: `stackTrace`, `scopes`, `variables` and `evaluate`.
//!
//! Every id these requests hand out is a stop-scoped handle from [`super::handles`]: a
//! `frameId` names a frame of a thread, a `variablesReference` a scope of a frame or the
//! children of a value-tree node. Each request first enters the controller's current
//! stop (`Status::stop_generation`), so ids of an earlier stop fail with `stale_handle`.
//! Every read is a stamped controller request (`Stamped::stop_generation`): the ids made
//! from its answer are filed under the stop it was served in, and a read served in
//! another stop than the ids the request looked up fails with `stale_handle` instead of
//! mixing two stops.
//!
//! - `stackTrace`: the thread's frames from one unwind (the controller's
//!   `StackTrace` request), sliced by `startFrame` and `levels`. The unwind budget
//!   covers `startFrame + levels` (an omitted or zero `levels` is one page of
//!   [`MAX_FRAMES`]), rounded up to a multiple of [`MAX_FRAMES`] so successive pages
//!   reuse the session's cached unwind, and never more than [`MAX_UNWIND`] frames.
//!   `totalFrames` is the length of that unwind when it finished short of its
//!   budget; a full budget may be truncated, so `totalFrames` is omitted and the
//!   client keeps paging. Frames past [`MAX_UNWIND`] are not reachable: a page there
//!   is empty, which ends the client's paging. An inlined frame's name ends in
//!   ` [inlined]`, as in `backtrace`; a frame without a symbol is `??` with
//!   `presentationHint: "subtle"`.
//! - `scopes`: `Locals` (arguments, then locals, as `locals` lists them), `Statics` (the
//!   main executable's statics, as `globals` lists them; `expensive`, with their count in
//!   `namedVariables` so a client can page) and `Registers`.
//!   The innermost frame's registers are the thread's, named as `registers` names them;
//!   a caller's are the ones the unwind recovered, named from their DWARF numbers for the
//!   thread's architecture (`r<N>` for one without names).
//! - `variables`: a scope's values, or a page (`start`, `count`) of a node's children. An
//!   omitted or zero `count` returns every child, as DAP requires, fetched from the engine
//!   [`MAX_PAGE`] at a time. Statics are read only for the page asked for, and kept for
//!   the rest of the stop. A value with children has a `variablesReference` and its
//!   child count in `indexedVariables` (elements, entries) or `namedVariables` (fields, a
//!   pointee). `filter: "indexed"` returns only elements and entries, `"named"` only the
//!   rest.
//! - `evaluate`: a value path in a frame, looked up as `print` looks it up (a local of
//!   the frame, then a static); without a `frameId`, in the selected frame. After a stop
//!   that is the frame of the function the stop's description names, which can come after
//!   inlined callees (#586). `stackTrace` still lists every frame from the innermost, as
//!   DAP has no field for a selected frame; a client that focuses the top frame shows the
//!   innermost inlined callee, and its requests name frames by id.
//!
//! ## Addresses
//!
//! Every address this module writes (`instructionPointerReference`, a register's
//! `value`) goes through [`address`]: `0x` and 16 lowercase hex digits, zero-padded, the
//! fixed width DAP clients show in their disassembly and register views and the form the
//! REPL's register and backtrace text uses. JSON contract v1 does not pad
//! (`ferros_protocol::HexAddress`); one format per surface (#669). A value's own summary
//! (a pointer printed as `0x...`) is the engine's text and is left as it is.

use std::collections::HashSet;
use std::ops::Range;

use ferros_controller::{FrameOrigin, NodeEvaluation, NoticeCode, Stamped, Status};
use ferros_core::types::{Architecture, FrameKind, FrameRegisters, Registers};
use ferros_core::values::{ChildKind, MAX_PAGE, Path, ValueHandle, ValueNode};
use ferros_core::{AsyncTask, AsyncTaskState, DebuggerError, ThreadId};
use ferros_protocol::dap::events::thread_id;
use ferros_protocol::dap::{
    EvaluateArguments, EvaluateResponseBody, Request, Scope, ScopesArguments, ScopesResponseBody, Source, StackFrame,
    StackFramePresentationHint, StackTraceArguments, StackTraceResponseBody, Thread, Variable, VariablesArguments,
    VariablesFilter, VariablesResponseBody,
};
use ferros_protocol::payloads::RegisterSet;

use super::handles::{FrameRef, Reference, ThreadRef};
use super::lifecycle::arguments;
use super::{Handler, Reply, Server, to_value};
use crate::notices;

/// The `stackTrace` page size and unwind granularity, matching `backtrace`'s default.
/// A request for the first page unwinds this many frames, as before paging.
const MAX_FRAMES: usize = 256;

/// Most frames any `stackTrace` unwinds (16 pages). A deep recursion or a stack
/// overflow can be far deeper; its innermost 4096 frames are the ones a client shows,
/// and one unwind this long still answers well within a client's request timeout.
const MAX_UNWIND: usize = 16 * MAX_FRAMES;

/// The unwind budget that covers frames `start .. start + levels` (zero `levels`: one
/// page), rounded up to whole pages and capped at [`MAX_UNWIND`].
fn unwind_budget(start: usize, levels: usize) -> usize
{
    let levels = if levels == 0 { MAX_FRAMES } else { levels };
    start
        .saturating_add(levels)
        .div_ceil(MAX_FRAMES)
        .saturating_mul(MAX_FRAMES)
        .clamp(MAX_FRAMES, MAX_UNWIND)
}

/// The handler of `command`, if it is an inspection request.
pub(super) fn handler(command: &str) -> Option<Handler>
{
    Some(match command {
        "stackTrace" => stack_trace,
        "scopes" => scopes,
        "variables" => variables,
        "evaluate" => evaluate,
        _ => return None,
    })
}

/// Use the handles of the controller's current stop, forgetting those of an earlier one,
/// and return the status that names it.
fn enter_stop(server: &mut Server) -> Result<Status, String>
{
    let status = server.controller()?.status().map_err(|error| error.to_string())?;
    #[cfg(test)]
    if let Some(hook) = server.after_status.take() {
        hook(server.controller()?);
    }
    server.handles.enter_stop(status.stop_generation);
    Ok(status)
}

/// The answer of a stamped read, after entering the stop it was served in. `looked_up` is
/// the stop of the ids the request looked up before the read (`None` when it looked up
/// none).
///
/// # Errors
///
/// The read's error, or `stale_handle` when it was served in another stop than
/// `looked_up`.
fn served<T>(server: &mut Server, looked_up: Option<u64>, read: ferros_core::Result<Stamped<T>>) -> Result<T, String>
{
    let read = read.map_err(|error| error.to_string())?;
    server.handles.served_in(looked_up, read.stop_generation)?;
    Ok(read.value)
}

/// A non-negative request number as an index; a negative one is `0`.
fn index(value: Option<i64>) -> usize
{
    value.and_then(|value| usize::try_from(value).ok()).unwrap_or(0)
}

/// A count as a DAP number.
fn number(value: impl TryInto<i64>) -> i64
{
    value.try_into().unwrap_or(i64::MAX)
}

/// Parked async tasks of the current stop, formatted as DAP [`Thread`] entries with
/// stop-scoped synthetic ids disjoint from `server.threads`.
///
/// Only tasks that are not currently running on an OS thread and not already complete
/// (`Idle` or `Scheduled`) are exposed as separate DAP threads; running tasks appear on
/// their polling OS thread's call stack. Returns an empty list if no supported runtime is
/// linked or the process is not stopped.
pub(super) fn async_task_threads(server: &mut Server) -> Vec<Thread>
{
    let Ok(controller) = server.controller() else {
        return Vec::new();
    };
    let Ok(read) = controller.async_tasks_stamped() else {
        return Vec::new();
    };
    server.handles.enter_stop(read.stop_generation);
    let os_ids: HashSet<i64> = server.threads.iter().map(|(tid, _)| thread_id(*tid)).collect();
    read.value
        .tasks
        .into_iter()
        .filter(|task| matches!(task.state, AsyncTaskState::Idle | AsyncTaskState::Scheduled))
        .map(|task| {
            let id = server.handles.async_thread_id(task.id, &os_ids);
            Thread {
                id,
                name: format_async_task_label(&task),
            }
        })
        .collect()
}

/// Readable DAP thread label for a parked async task.
fn format_async_task_label(task: &AsyncTask) -> String
{
    use std::fmt::Write as _;

    let mut label = format!("task #{}", task.id);
    if let Some(name) = task.name.as_deref().filter(|name| !name.is_empty()) {
        let _ = write!(label, " ({name})");
    }
    if let Some(future) = task.future.as_ref() {
        let _ = write!(label, ": {}", future.function);
    }
    let _ = write!(label, " [{}]", task.state);
    label
}

fn stack_trace(server: &mut Server, request: &Request) -> Reply
{
    let arguments: StackTraceArguments = arguments(request)?;
    let looked_up = enter_stop(server)?.stop_generation;
    match server.handles.thread(arguments.thread_id)? {
        ThreadRef::Os(thread) => os_stack_trace(server, thread, &arguments),
        ThreadRef::AsyncTask(task_id) => async_stack_trace(server, looked_up, task_id, &arguments),
    }
}

fn os_stack_trace(server: &mut Server, thread: ThreadId, arguments: &StackTraceArguments) -> Reply
{
    let budget = unwind_budget(index(arguments.start_frame), index(arguments.levels));
    let read = server.controller()?.stack_trace_stamped(thread, budget);
    let trace = served(server, None, read)?;
    let frames = trace.frames();
    let start = index(arguments.start_frame).min(frames.len());
    let end = match index(arguments.levels) {
        0 => frames.len(),
        levels => start.saturating_add(levels).min(frames.len()),
    };
    let stack_frames = frames[start..end]
        .iter()
        .map(|frame| {
            let id = server.handles.frame_id(FrameRef::Os {
                thread,
                index: frame.index,
            });
            let mut name = frame
                .symbol
                .as_ref()
                .map_or_else(|| "??".to_owned(), |symbol| symbol.display_name().to_owned());
            if matches!(frame.kind, FrameKind::Inlined { .. }) {
                name.push_str(" [inlined]");
            }
            let location = frame.location.as_ref();
            StackFrame {
                id,
                name,
                source: location.map(|location| Source::from_path(location.file.clone())),
                line: location.and_then(|location| location.line).map_or(0, i64::from),
                column: location.and_then(|location| location.column).map_or(0, i64::from),
                instruction_pointer_reference: Some(address(frame.pc.value())),
                presentation_hint: (frame.symbol.is_none() || frame.origin() == FrameOrigin::Std)
                    .then_some(StackFramePresentationHint::Subtle),
            }
        })
        .collect();
    // Shorter than the budget means the unwind finished. A full budget may have
    // more frames past the cap; omitting `totalFrames` tells the client to keep
    // paging until a request returns fewer frames than it asked for.
    let total_frames = (frames.len() < budget).then_some(number(frames.len()));
    Ok(Some(to_value(StackTraceResponseBody {
        stack_frames,
        total_frames,
    })))
}

fn async_stack_trace(server: &mut Server, looked_up: u64, task_id: u64, arguments: &StackTraceArguments) -> Reply
{
    let read = server.controller()?.async_backtrace_stamped(task_id);
    let frames = served(server, Some(looked_up), read)?;
    let total = frames.len();
    let start = index(arguments.start_frame).min(total);
    let end = match index(arguments.levels) {
        0 => total,
        levels => start.saturating_add(levels).min(total),
    };
    let stack_frames = frames
        .into_iter()
        .enumerate()
        .skip(start)
        .take(end - start)
        .map(|(frame_index, frame)| {
            let name = frame.function.clone();
            let location = frame.await_location.clone();
            let id = server.handles.async_frame_id(task_id, frame_index, frame);
            StackFrame {
                id,
                name,
                source: location.as_ref().map(|loc| Source::from_path(loc.file.clone())),
                line: location.as_ref().and_then(|loc| loc.line).map_or(0, i64::from),
                column: location.as_ref().and_then(|loc| loc.column).map_or(0, i64::from),
                instruction_pointer_reference: None,
                presentation_hint: None,
            }
        })
        .collect();
    Ok(Some(to_value(StackTraceResponseBody {
        stack_frames,
        total_frames: Some(number(total)),
    })))
}

fn scopes(server: &mut Server, request: &Request) -> Reply
{
    let arguments: ScopesArguments = arguments(request)?;
    let looked_up = enter_stop(server)?.stop_generation;
    let frame = server.handles.frame(arguments.frame_id)?;
    // Counting the statics reads only the index, not their values. Without one (no debug
    // information) the scope is still listed and fails when opened; any other error is
    // returned to the client.
    let statics_total = if let Some(total) = server.handles.statics_total() {
        Some(number(total))
    } else {
        match server.controller()?.static_nodes_stamped(0, 0) {
            Ok(read) => {
                let (total, _) = served(server, Some(looked_up), Ok(read))?;
                server.handles.set_statics_total(total);
                Some(number(total))
            }
            Err(DebuggerError::NoDebugInfo { .. }) => None,
            Err(error) => return Err(error.to_string()),
        }
    };
    let mut scope = |name: &str, hint: Option<&str>, reference: Reference, expensive: bool| Scope {
        name: name.to_owned(),
        presentation_hint: hint.map(str::to_owned),
        variables_reference: server.handles.reference(reference),
        named_variables: None,
        expensive,
    };
    let locals = scope("Locals", Some("locals"), Reference::Locals(frame), false);
    let mut statics = scope("Statics", None, Reference::Statics, true);
    statics.named_variables = statics_total;
    let mut scopes = vec![locals, statics];
    if let FrameRef::Os { thread, index } = frame {
        scopes.push(scope(
            "Registers",
            Some("registers"),
            Reference::Registers { thread, index },
            false,
        ));
    }
    Ok(Some(to_value(ScopesResponseBody { scopes })))
}

fn variables(server: &mut Server, request: &Request) -> Reply
{
    let arguments: VariablesArguments = arguments(request)?;
    let looked_up = enter_stop(server)?.stop_generation;
    let reference = server.handles.resolve(arguments.variables_reference)?;
    let start = index(arguments.start);
    // DAP: an omitted or zero count asks for every child.
    let count = match index(arguments.count) {
        0 => usize::MAX,
        count => count,
    };
    let indexed = matches!(
        reference,
        Reference::Node {
            kind: ChildKind::Elements | ChildKind::Entries,
            ..
        }
    );
    let wanted = match arguments.filter {
        None => true,
        Some(VariablesFilter::Indexed) => indexed,
        Some(VariablesFilter::Named) => !indexed,
    };
    if !wanted {
        return Ok(Some(to_value(VariablesResponseBody { variables: Vec::new() })));
    }
    let variables = match reference {
        Reference::Locals(FrameRef::Os { thread, index }) => {
            let read = server.controller()?.frame_nodes_stamped(thread, index);
            let nodes = served(server, Some(looked_up), read)?;
            if let Ok(mut notices) = server.controller()?.frame_notices_stamped(thread, index) {
                if notices.stop_generation != looked_up {
                    // The program moved on: what is left to say is about the session.
                    notices.value.retain(|notice| notice.code == NoticeCode::UnverifiedCompiler);
                }
                server.queue_notices(&notices.value);
            }
            page(nodes, start, count)
                .into_iter()
                .map(|node| node_variable(server, node))
                .collect()
        }
        Reference::Locals(FrameRef::Async { task_id, index }) => {
            // Decision (#1098): present upvars first, then locals, each in DWARF order.
            let frame = server.handles.async_frame(task_id, index)?.clone();
            let read = server.controller()?.async_frame_variables_stamped(frame);
            let vars = served(server, Some(looked_up), read)?;
            let nodes: Vec<ValueNode> = vars.upvars.into_iter().chain(vars.locals).collect();
            page(nodes, start, count)
                .into_iter()
                .map(|node| node_variable(server, node))
                .collect()
        }
        Reference::Statics => statics_page(server, looked_up, start, count)?,
        Reference::Registers { thread, index } => {
            let registers = frame_registers(server, looked_up, thread, index)?;
            page(registers, start, count)
        }
        Reference::Node {
            handle, count: total, ..
        } => expand(server, looked_up, handle, total, start, count)?,
    };
    Ok(Some(to_value(VariablesResponseBody { variables })))
}

/// Children `start..start + count` of a node with `total` children, asked of the engine
/// at most [`MAX_PAGE`] at a time. `looked_up` is the stop the node's reference is from.
fn expand(
    server: &mut Server,
    looked_up: u64,
    handle: ValueHandle,
    total: u64,
    start: usize,
    count: usize,
) -> Result<Vec<Variable>, String>
{
    let start = number(start).cast_unsigned();
    let end = start.saturating_add(number(count).cast_unsigned()).min(total);
    let mut variables = Vec::new();
    let mut next = start;
    while next < end {
        let want = usize::try_from(end - next).unwrap_or(usize::MAX).min(MAX_PAGE);
        let read = server.controller()?.expand_value_stamped(handle, next, want);
        let nodes = served(server, Some(looked_up), read)?;
        if nodes.is_empty() {
            break;
        }
        next += number(nodes.len()).cast_unsigned();
        variables.extend(nodes.into_iter().map(|node| node_variable(server, node)));
    }
    Ok(variables)
}

/// How many statics the main executable has, asked of the engine once per stop.
/// `looked_up` is the stop of the ids the request looked up.
fn statics_total(server: &mut Server, looked_up: u64) -> Result<usize, String>
{
    if let Some(total) = server.handles.statics_total() {
        return Ok(total);
    }
    let read = server.controller()?.static_nodes_stamped(0, 0);
    let (total, _) = served(server, Some(looked_up), read)?;
    server.handles.set_statics_total(total);
    Ok(total)
}

/// Contiguous runs in `range` where `is_missing` holds, each split into chunks of at most
/// `max_chunk` elements.
fn missing_chunks(range: Range<usize>, is_missing: impl Fn(usize) -> bool, max_chunk: usize) -> Vec<Range<usize>>
{
    let mut chunks = Vec::new();
    let mut index = range.start;
    while index < range.end {
        if !is_missing(index) {
            index += 1;
            continue;
        }
        let start = index;
        let limit = start.saturating_add(max_chunk).min(range.end);
        while index < limit && is_missing(index) {
            index += 1;
        }
        chunks.push(start..index);
    }
    chunks
}

/// Statics `start..start + count` as variables. Only statics not built earlier in this
/// stop are read, in chunks of at most [`MAX_PAGE`] over each missing run; the rest reuse
/// their variables (and child references).
fn statics_page(server: &mut Server, looked_up: u64, start: usize, count: usize) -> Result<Vec<Variable>, String>
{
    let total = statics_total(server, looked_up)?;
    let end = start.saturating_add(count).min(total);
    let chunks = missing_chunks(start..end, |index| server.handles.static_variable(index).is_none(), MAX_PAGE);
    for chunk in chunks {
        let read = server.controller()?.static_nodes_stamped(chunk.start, chunk.len());
        let (_, nodes) = served(server, Some(looked_up), read)?;
        if nodes.is_empty() {
            break;
        }
        for (index, node) in (chunk.start..).zip(nodes) {
            if server.handles.static_variable(index).is_none() {
                let variable = node_variable(server, node);
                server.handles.set_static_variable(index, variable);
            }
        }
    }
    Ok((start..end)
        .filter_map(|index| server.handles.static_variable(index).cloned())
        .collect())
}

/// Items `start..start + count` of `items`.
fn page<T>(items: Vec<T>, start: usize, count: usize) -> Vec<T>
{
    items.into_iter().skip(start).take(count).collect()
}

/// The children handle and counts of `node`, as DAP fields: the reference (`0` for a
/// leaf), the named count and the indexed count.
fn children(server: &mut Server, node: &ValueNode) -> (i64, Option<i64>, Option<i64>)
{
    let Some(children) = node.children else {
        return (0, None, None);
    };
    let reference = server.handles.reference(Reference::Node {
        handle: children.handle,
        kind: children.kind,
        count: children.count,
    });
    let count = Some(number(children.count));
    match children.kind {
        ChildKind::Elements | ChildKind::Entries => (reference, None, count),
        ChildKind::Fields | ChildKind::Pointee => (reference, count, None),
    }
}

/// `node` as a DAP variable, with a new reference when it has children.
fn node_variable(server: &mut Server, node: ValueNode) -> Variable
{
    let (variables_reference, named_variables, indexed_variables) = children(server, &node);
    Variable {
        name: node.name,
        value: node.summary,
        type_name: node.type_name,
        variables_reference,
        named_variables,
        indexed_variables,
    }
}

/// `value` as a DAP address: `0x` and 16 zero-padded lowercase hex digits (see
/// [Addresses](self#addresses)).
pub(super) fn address(value: u64) -> String
{
    format!("{value:#018x}")
}

/// A register as a DAP variable (a leaf).
fn register(name: impl Into<String>, value: u64) -> Variable
{
    Variable {
        name: name.into(),
        value: address(value),
        type_name: None,
        variables_reference: 0,
        named_variables: None,
        indexed_variables: None,
    }
}

/// The registers of frame `index` on `thread`, whose reference is from stop `looked_up`:
/// the thread's own for the innermost frame, the recovered ones for a caller, named for
/// the thread's architecture.
fn frame_registers(server: &mut Server, looked_up: u64, thread: ThreadId, index: usize) -> Result<Vec<Variable>, String>
{
    let read = server.controller()?.thread_registers_stamped(thread);
    let registers = served(server, Some(looked_up), read)?;
    if index == 0 {
        return Ok(thread_registers(thread, &registers));
    }
    let read = server.controller()?.frame_registers_stamped(thread, index);
    let recovered =
        served(server, Some(looked_up), read)?.ok_or_else(|| format!("no frame {index} on thread {}", thread.raw()))?;
    Ok(recovered_registers(registers.architecture(), &recovered))
}

/// A thread's registers, in the order and with the names of the `registers` command.
fn thread_registers(thread: ThreadId, registers: &Registers) -> Vec<Variable>
{
    let set = RegisterSet::new(thread, registers);
    let mut variables = vec![register("pc", set.pc.0), register("sp", set.sp.0), register("fp", set.fp.0)];
    if let Some(lr) = set.lr {
        variables.push(register("lr", lr.0));
    }
    variables.push(register(set.status_name, set.status.0));
    variables.extend(set.general.into_iter().map(|value| register(value.name, value.value.0)));
    variables
}

/// The highest DWARF register number a [`FrameRegisters`] can hold (`AArch64` pc).
const LAST_DWARF_REGISTER: u16 = 32;

/// The name of DWARF register `number` on `architecture`: for `AArch64`, `x0`..`x28`, then
/// `fp` (x29), `lr` (x30), `sp` (31) and `pc` (32); `r<N>` for any other architecture,
/// whose DWARF numbering this adapter does not name.
fn dwarf_register_name(architecture: Architecture, number: u16) -> String
{
    match (architecture, number) {
        (Architecture::Arm64, 29) => "fp".to_owned(),
        (Architecture::Arm64, 30) => "lr".to_owned(),
        (Architecture::Arm64, 31) => "sp".to_owned(),
        (Architecture::Arm64, 32) => "pc".to_owned(),
        (Architecture::Arm64, number) => format!("x{number}"),
        (_, number) => format!("r{number}"),
    }
}

/// A caller frame's recovered registers, each only when the unwind recovered it: for
/// `AArch64` `pc`, `sp`, `fp`, `lr`, then the general registers; otherwise in DWARF order.
fn recovered_registers(architecture: Architecture, registers: &FrameRegisters) -> Vec<Variable>
{
    let order: Vec<u16> = if architecture == Architecture::Arm64 {
        [32, 31, 29, 30].into_iter().chain(0..29).collect()
    } else {
        (0..=LAST_DWARF_REGISTER).collect()
    };
    order
        .into_iter()
        .filter_map(|number| {
            registers
                .dwarf_register(number)
                .map(|value| register(dwarf_register_name(architecture, number), value))
        })
        .collect()
}

/// The arguments when `expression` is the `handle` command with a signal, which the debug
/// console takes while the program runs too. A bare `handle` stays a variable's name.
fn handle_command(expression: &str) -> Option<&str>
{
    expression
        .strip_prefix("handle")
        .filter(|args| args.starts_with(char::is_whitespace))
}

fn evaluate(server: &mut Server, request: &Request) -> Reply
{
    let arguments: EvaluateArguments = arguments(request)?;
    let expression = arguments.expression.trim();
    if let Some(args) = handle_command(expression) {
        let signals = crate::repl::commands::handle_signals(server.controller()?, args).map_err(|error| error.0.message)?;
        return Ok(Some(to_value(EvaluateResponseBody {
            result: crate::repl::output::signals(&signals).trim_end().to_owned(),
            type_name: None,
            variables_reference: 0,
            named_variables: None,
            indexed_variables: None,
        })));
    }
    let path = Path::parse(expression).map_err(|error| format!("invalid path '{expression}': {error}"))?;
    let status = enter_stop(server)?;
    // The frame, by id or as selected, is the one of the stop the status names.
    let frame = if let Some(id) = arguments.frame_id {
        server.handles.frame(id)?
    } else {
        let thread = status.selected_thread.ok_or_else(|| "no thread is selected".to_owned())?;
        FrameRef::Os {
            thread,
            index: status.selected_frame,
        }
    };
    let node = match frame {
        FrameRef::Os { thread, index } => {
            let read = server.controller()?.evaluate_node_stamped(thread, index, path.clone());
            let evaluation = served(server, Some(status.stop_generation), read)?;
            match evaluation {
                NodeEvaluation::Value(node) => node,
                NodeEvaluation::NotFound => {
                    let notices = server.controller()?.lookup_notices(thread, index).unwrap_or_default();
                    return Err(format!(
                        "no variable or static named '{}' in the frame{}",
                        path.root(),
                        notices::why_not_found(&notices)
                    ));
                }
                NodeEvaluation::Invalid(error) => return Err(format!("cannot evaluate '{path}': {error}")),
            }
        }
        FrameRef::Async { task_id, index } => {
            evaluate_async(server, status.stop_generation, task_id, index, expression, &path)?
        }
    };
    let (variables_reference, named_variables, indexed_variables) = children(server, &node);
    Ok(Some(to_value(EvaluateResponseBody {
        result: node.summary,
        type_name: node.type_name,
        variables_reference,
        named_variables,
        indexed_variables,
    })))
}

/// Evaluate `expression` (parsed as `path`) in an async frame: looks up a variable name
/// (or a dotted field path rooted at one) in the frame's upvars and locals.
fn evaluate_async(
    server: &mut Server,
    looked_up: u64,
    task_id: u64,
    index: usize,
    expression: &str,
    path: &Path,
) -> Result<ValueNode, String>
{
    let frame = server.handles.async_frame(task_id, index)?.clone();
    let read = server.controller()?.async_frame_variables_stamped(frame);
    let vars = served(server, Some(looked_up), read)?;
    let mut node = vars
        .upvars
        .into_iter()
        .chain(vars.locals)
        .find(|candidate| candidate.name == path.root())
        .ok_or_else(|| format!("no variable named '{}' in the async frame", path.root()))?;
    if path.is_variable() {
        return Ok(node);
    }
    if expression.contains(['*', '[', ']', '(', ')', '"']) {
        return Err(format!(
            "cannot evaluate '{path}' in an async frame: only local names and field paths are supported"
        ));
    }
    for field in expression.split('.').skip(1) {
        let Some(children) = node.children else {
            return Err(format!("cannot evaluate '{path}': '{}' has no fields", node.name));
        };
        if !matches!(children.kind, ChildKind::Fields | ChildKind::Pointee) {
            return Err(format!("cannot evaluate '{path}': '{}' has no field '{field}'", node.name));
        }
        node = find_child_node(server, looked_up, children.handle, children.count, field)?
            .ok_or_else(|| format!("cannot evaluate '{path}': no field '{field}'"))?;
    }
    Ok(node)
}

/// Find a child named `name` among the `total` children of `handle`.
fn find_child_node(
    server: &mut Server,
    looked_up: u64,
    handle: ValueHandle,
    total: u64,
    name: &str,
) -> Result<Option<ValueNode>, String>
{
    let mut next = 0;
    while next < total {
        let want = usize::try_from(total - next).unwrap_or(usize::MAX).min(MAX_PAGE);
        let read = server.controller()?.expand_value_stamped(handle, next, want);
        let nodes = served(server, Some(looked_up), read)?;
        if nodes.is_empty() {
            break;
        }
        next += number(nodes.len()).cast_unsigned();
        if let Some(found) = nodes.into_iter().find(|node| node.name == name) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn dwarf_numbers_name_the_aarch64_registers()
    {
        let names: Vec<String> = [0, 28, 29, 30, 31, 32]
            .into_iter()
            .map(|number| dwarf_register_name(Architecture::Arm64, number))
            .collect();
        assert_eq!(names.join(" "), "x0 x28 fp lr sp pc");
    }

    #[test]
    fn other_architectures_get_numeric_register_names()
    {
        let names: Vec<String> = [0, 29, 32]
            .into_iter()
            .map(|number| dwarf_register_name(Architecture::X86_64, number))
            .collect();
        assert_eq!(names.join(" "), "r0 r29 r32");
    }

    #[test]
    fn missing_chunks_splits_missing_runs_by_chunk_size()
    {
        assert_eq!(missing_chunks(0..0, |_| true, 4), Vec::<Range<usize>>::new());
        assert_eq!(missing_chunks(0..10, |_| false, 4), Vec::<Range<usize>>::new());
        assert_eq!(missing_chunks(0..10, |_| true, 4), vec![0..4, 4..8, 8..10]);
        assert_eq!(missing_chunks(0..8, |_| true, 4), vec![0..4, 4..8]);
        // Cached slots at 1, 6, 7 split the missing indices into separate runs, each capped.
        let cached = [1, 6, 7];
        assert_eq!(
            missing_chunks(0..13, |index| !cached.contains(&index), 3),
            vec![0..1, 2..5, 5..6, 8..11, 11..13]
        );
    }
}
