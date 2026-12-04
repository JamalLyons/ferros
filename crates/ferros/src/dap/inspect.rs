//! Inspection of the stopped program: `stackTrace`, `scopes`, `variables` and `evaluate`.
//!
//! Every id these requests hand out is a stop-scoped handle from [`super::handles`]: a
//! `frameId` names a frame of a thread, a `variablesReference` a scope of a frame or the
//! children of a value-tree node. The server forgets them all on each resume, stop and
//! exit, so an id from an earlier stop fails with `stale_handle`.
//!
//! - `stackTrace`: the thread's frames from one unwind (the controller's
//!   `StackTrace` request), sliced by `startFrame` and `levels`. An inlined frame's name
//!   ends in ` [inlined]`, as in `backtrace`; a frame without a symbol is `??` with
//!   `presentationHint: "subtle"`.
//! - `scopes`: `Locals` (arguments, then locals, as `locals` lists them), `Statics` (the
//!   main executable's statics, as `globals` lists them; `expensive`) and `Registers`.
//!   The innermost frame's registers are the thread's, named as `registers` names them;
//!   a caller's are the ones the unwind recovered, named by their DWARF numbers.
//! - `variables`: a scope's values, or a page (`start`, `count`) of a node's children.
//!   A value with children has a `variablesReference` and its child count in
//!   `indexedVariables` (elements, entries) or `namedVariables` (fields, a pointee).
//! - `evaluate`: a value path in a frame, looked up as `print` looks it up (a local of
//!   the frame, then a static).

use ferros_core::ThreadId;
use ferros_core::controller::{Controller, NodeEvaluation};
use ferros_core::types::{FrameKind, FrameRegisters, Registers};
use ferros_core::values::path::Path;
use ferros_core::values::tree::{ChildKind, MAX_PAGE, ValueNode};
use ferros_protocol::dap::events::core_thread;
use ferros_protocol::dap::{
    EvaluateArguments, EvaluateResponseBody, Request, Scope, ScopesArguments, ScopesResponseBody, Source, StackFrame,
    StackFramePresentationHint, StackTraceArguments, StackTraceResponseBody, Variable, VariablesArguments, VariablesFilter,
    VariablesResponseBody,
};
use ferros_protocol::payloads::RegisterSet;

use super::handles::{FrameRef, Reference};
use super::lifecycle::arguments;
use super::{Handler, Reply, Server, to_value};

/// Most frames one `stackTrace` unwinds, matching `backtrace`'s default.
const MAX_FRAMES: usize = 256;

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

/// The debuggee's controller.
fn controller(server: &Server) -> Result<&Controller, String>
{
    server
        .debuggee
        .as_ref()
        .map(|debuggee| &debuggee.controller)
        .ok_or_else(|| "there is no process".to_owned())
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

fn stack_trace(server: &mut Server, request: &Request) -> Reply
{
    let arguments: StackTraceArguments = arguments(request)?;
    let thread = core_thread(arguments.thread_id);
    let trace = controller(server)?
        .stack_trace_for(thread, MAX_FRAMES)
        .map_err(|error| error.to_string())?;
    let frames = trace.frames();
    let start = index(arguments.start_frame).min(frames.len());
    let end = match index(arguments.levels) {
        0 => frames.len(),
        levels => start.saturating_add(levels).min(frames.len()),
    };
    let stack_frames = frames[start..end]
        .iter()
        .map(|frame| {
            let id = server.handles.frame_id(FrameRef {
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
                instruction_pointer_reference: Some(format!("{:#018x}", frame.pc.value())),
                presentation_hint: frame.symbol.is_none().then_some(StackFramePresentationHint::Subtle),
            }
        })
        .collect();
    Ok(Some(to_value(StackTraceResponseBody {
        stack_frames,
        total_frames: Some(number(frames.len())),
    })))
}

fn scopes(server: &mut Server, request: &Request) -> Reply
{
    let arguments: ScopesArguments = arguments(request)?;
    let frame = server.handles.frame(arguments.frame_id)?;
    let mut scope = |name: &str, hint: Option<&str>, reference: Reference, expensive: bool| Scope {
        name: name.to_owned(),
        presentation_hint: hint.map(str::to_owned),
        variables_reference: server.handles.reference(reference),
        expensive,
    };
    let scopes = vec![
        scope("Locals", Some("locals"), Reference::Locals(frame), false),
        scope("Statics", None, Reference::Statics, true),
        scope("Registers", Some("registers"), Reference::Registers(frame), false),
    ];
    Ok(Some(to_value(ScopesResponseBody { scopes })))
}

fn variables(server: &mut Server, request: &Request) -> Reply
{
    let arguments: VariablesArguments = arguments(request)?;
    let reference = server.handles.resolve(arguments.variables_reference)?;
    let start = index(arguments.start);
    let count = match index(arguments.count) {
        0 => MAX_PAGE,
        count => count.min(MAX_PAGE),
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
    let controller = controller(server)?;
    let variables = match reference {
        Reference::Locals(frame) => {
            let nodes = controller
                .frame_nodes(frame.thread, frame.index)
                .map_err(|error| error.to_string())?;
            page(nodes, start, count)
                .into_iter()
                .map(|node| node_variable(server, node))
                .collect()
        }
        Reference::Statics => {
            let nodes = controller.static_nodes().map_err(|error| error.to_string())?;
            page(nodes, start, count)
                .into_iter()
                .map(|node| node_variable(server, node))
                .collect()
        }
        Reference::Registers(frame) => {
            let registers = frame_registers(controller, frame)?;
            page(registers, start, count)
        }
        Reference::Node { handle, .. } => {
            let nodes = controller
                .expand_value(handle, number(start).cast_unsigned(), count)
                .map_err(|error| error.to_string())?;
            nodes.into_iter().map(|node| node_variable(server, node)).collect()
        }
    };
    Ok(Some(to_value(VariablesResponseBody { variables })))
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

/// A register as a DAP variable (a leaf).
fn register(name: impl Into<String>, value: u64) -> Variable
{
    Variable {
        name: name.into(),
        value: format!("{value:#018x}"),
        type_name: None,
        variables_reference: 0,
        named_variables: None,
        indexed_variables: None,
    }
}

/// The registers of `frame`: the thread's own for the innermost frame, the recovered
/// ones for a caller.
fn frame_registers(controller: &Controller, frame: FrameRef) -> Result<Vec<Variable>, String>
{
    if frame.index == 0 {
        let registers = controller.thread_registers(frame.thread).map_err(|error| error.to_string())?;
        return Ok(thread_registers(frame.thread, &registers));
    }
    let registers = controller
        .frame_registers(frame.thread, frame.index)
        .map_err(|error| error.to_string())?
        .ok_or_else(|| format!("no frame {} on thread {}", frame.index, frame.thread.raw()))?;
    Ok(recovered_registers(&registers))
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

/// The DWARF register numbers a [`FrameRegisters`] holds, with their `AArch64` names:
/// `x0`..`x28`, then `fp` (x29), `lr` (x30), `sp` (31) and `pc` (32).
fn dwarf_register_name(number: u16) -> String
{
    match number {
        29 => "fp".to_owned(),
        30 => "lr".to_owned(),
        31 => "sp".to_owned(),
        32 => "pc".to_owned(),
        number => format!("x{number}"),
    }
}

/// A caller frame's recovered registers: `pc`, `sp`, `fp`, `lr`, then the general
/// registers, each only when the unwind recovered it.
fn recovered_registers(registers: &FrameRegisters) -> Vec<Variable>
{
    [32, 31, 29, 30]
        .into_iter()
        .chain(0..29)
        .filter_map(|number| {
            registers
                .dwarf_register(number)
                .map(|value| register(dwarf_register_name(number), value))
        })
        .collect()
}

fn evaluate(server: &mut Server, request: &Request) -> Reply
{
    let arguments: EvaluateArguments = arguments(request)?;
    let expression = arguments.expression.trim();
    let path = Path::parse(expression).map_err(|error| format!("invalid path '{expression}': {error}"))?;
    let frame = if let Some(id) = arguments.frame_id {
        server.handles.frame(id)?
    } else {
        let status = controller(server)?.status().map_err(|error| error.to_string())?;
        let thread = status.selected_thread.ok_or_else(|| "no thread is selected".to_owned())?;
        FrameRef {
            thread,
            index: status.selected_frame,
        }
    };
    let evaluation = controller(server)?
        .evaluate_node(frame.thread, frame.index, path.clone())
        .map_err(|error| error.to_string())?;
    let node = match evaluation {
        NodeEvaluation::Value(node) => node,
        NodeEvaluation::NotFound => {
            return Err(format!("no variable or static named '{}' in the frame", path.root()));
        }
        NodeEvaluation::Invalid(error) => return Err(format!("cannot evaluate '{path}': {error}")),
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

#[cfg(test)]
mod tests
{
    use super::*;

    #[test]
    fn dwarf_numbers_name_the_aarch64_registers()
    {
        let names: Vec<String> = [0, 28, 29, 30, 31, 32].into_iter().map(dwarf_register_name).collect();
        assert_eq!(names.join(" "), "x0 x28 fp lr sp pc");
    }
}
