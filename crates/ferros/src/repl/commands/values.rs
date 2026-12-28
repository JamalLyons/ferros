//! Inspect the values visible in the selected frame, expand value-tree handles and run
//! read-only queries over a collection.

use ferros_controller::{Evaluation, MAX_PAGE, Query as ValueQuery, QueryValue, SessionState};
use ferros_core::DebuggerError;
use ferros_core::values::{ChildKind, FormatOptions, Path, ValueHandle, ValueNode};
use ferros_protocol::params::{ExpandValueParams, HandleParam, PrintParams, QueryParams};
use ferros_protocol::payloads::{
    Locals as LocalsData, Print as PrintData, QueryAnswer, QueryBudgetExceeded, QueryResult, QueryVariantCount,
    ValueChildrenPage,
};
use ferros_protocol::{ResponseData, Variable};
use serde_json::{Map, Value};

use super::{CommandError, CommandResult, ReplCommand, decode, no_args, parse_number};
use crate::notices;
use crate::repl::Ctx;

/// `locals`: show the selected frame's variables.
pub struct Locals;

impl ReplCommand for Locals
{
    fn names(&self) -> &'static [&'static str]
    {
        &["locals"]
    }

    fn summary(&self) -> &'static str
    {
        "show the selected frame's arguments and locals"
    }

    fn help(&self) -> &'static str
    {
        "locals\n\nList the arguments and local variables visible in the selected frame with their types and values. \
         A value with children ends in #<handle>, which expand_value takes."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        no_args("locals", args)?;
        let status = ctx.status()?;
        if let Some(task) = ctx.debugger.selected_task(status.stop_generation) {
            let frame_index = task.frame_index;
            let Some(frame) = task.frames.get(frame_index).cloned() else {
                return Ok(ResponseData::Locals(LocalsData {
                    frame_index,
                    variables: Vec::new(),
                    stop: Some(status.stop_generation),
                    notices: Vec::new(),
                }));
            };
            let stamped = ctx.controller().async_frame_variables_stamped(frame)?;
            ctx.debugger.sync_value_handles(stamped.stop_generation);
            // Present upvars first, then locals, each in DWARF order (matching DAP #1098).
            let variables = stamped
                .value
                .upvars
                .iter()
                .chain(&stamped.value.locals)
                .map(|node| {
                    let handle = ctx.debugger.register_value_children(node.children);
                    Variable::from_node(node, handle)
                })
                .collect();
            return Ok(ResponseData::Locals(LocalsData {
                frame_index,
                variables,
                stop: Some(stamped.stop_generation),
                // Notices are about a thread's frame.
                notices: Vec::new(),
            }));
        }
        let values = ctx.controller().locals()?;
        let status = ctx.status()?;
        ctx.debugger.sync_value_handles(status.stop_generation);
        let variables = values
            .iter()
            .map(|value| {
                let handle = ctx.debugger.register_value_children(value.children);
                ctx.debugger.name_value_handle(handle, &value.name);
                Variable::from(value).with_children_handle(handle)
            })
            .collect();
        Ok(ResponseData::Locals(LocalsData {
            frame_index: status.selected_frame,
            variables,
            stop: Some(status.stop_generation),
            notices: ctx.debugger.frame_notices(&status),
        }))
    }
}

/// `print <path>`: show one of the selected frame's variables or a static, or a value inside it.
pub struct Print;

impl ReplCommand for Print
{
    fn names(&self) -> &'static [&'static str]
    {
        &["print", "p"]
    }

    fn summary(&self) -> &'static str
    {
        "show a local or static, or a field, element or pointee inside one"
    }

    fn help(&self) -> &'static str
    {
        "print <path> (alias: p)\n\nShow the type and value of an argument or local variable in the selected frame, or of a \
         value reached from it:\n  name        the variable\n  name.field  a field of a struct or of an enum's \
         active variant (name.0 for a tuple field)\n  name[n]     an element of an array, slice, Vec, VecDeque, \
         LinkedList (link order), BinaryHeap (storage order), or a byte of a String or str; \
         n may be written 1_000, 0x10, 0o7 or 0b1\n  name[key]   a HashMap or BTreeMap value; \
         use integers (including negative signed keys), true, false, 'c', or \"text\" for &str and String keys\n  *name       the value a \
         reference, Box, raw pointer, Rc, Arc, live Weak, Pin, Cell, RefCell or Cow points to or holds\n  \
         (path)      grouping, as in (*name).field\n\nQuoted keys accept \\n, \\r, \\t, \\0, \\\\, \\' and \\\". \
         Map lookup reads target memory and limits the number of entries scanned.\n\nname may also be a static of the main executable, by its \
         qualified name (crate::module::NAME) or a trailing part of it (module::NAME, NAME); a static in an impl \
         method is named after its impl, as globals lists it (<crate::Type>::f::NAME, \
         <crate::Type as crate::Trait>::f::NAME, or crate::{impl#N}::f::NAME for older compilers). A local of the same name comes first. The output names the \
         static, as in 'LIMIT (static my_crate::config::LIMIT): u16 = 512', and a name several statics share is \
         an error listing each with its address. Field access and indexing look through references, boxes, Rc, \
         Arc, Pin, cells and Cow; raw pointers and Weak need an explicit *. Function calls and operators are not \
         supported. A value with children ends in #<handle>, which expand_value takes.\n\nprint <stop>.<handle> (as \
         print 7.1) shows again the variable a locals row's handle expands, failing with stale_handle once the \
         session has left that stop."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        print(ctx, args)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        print(ctx, decode::<PrintParams>("print", args)?.path.trim())
    }
}

/// Evaluate the path `args` in the selected frame (or selected async task frame).
fn print(ctx: &mut Ctx<'_>, args: &str) -> CommandResult
{
    if args.is_empty() {
        return Err(CommandError::invalid("usage: print <path>"));
    }
    if let Some(handle) = HandleParam::parse(args).filter(|_| args.contains(['#', '.'])) {
        return print_handle(ctx, handle);
    }
    let path = Path::parse(args).map_err(|error| CommandError::invalid(format!("invalid path '{args}': {error}")))?;
    let status = ctx.status()?;
    if let Some(task) = ctx.debugger.selected_task(status.stop_generation) {
        let Some(frame) = task.frames.get(task.frame_index).cloned() else {
            return Err(CommandError::invalid(format!(
                "no variable named '{}' in the selected async frame",
                path.root()
            )));
        };
        let (node, stop_generation) = evaluate_async(ctx, frame, args, &path)?;
        ctx.debugger.sync_value_handles(stop_generation);
        let handle = ctx.debugger.register_value_children(node.children);
        let variable = Variable::from_node(&node, handle);
        return Ok(ResponseData::Print(PrintData {
            path: path.to_string(),
            is_static: false,
            static_name: None,
            variable,
            stop: Some(stop_generation),
        }));
    }
    let value = match ctx.controller().evaluate(path.clone())? {
        Evaluation::Value(value) => value,
        Evaluation::NotFound => {
            return Err(CommandError::invalid(format!(
                "no variable or static named '{}' in the selected frame{}",
                path.root(),
                notices::why_not_found(&ctx.debugger.lookup_notices(&status))
            )));
        }
        Evaluation::Invalid(error) => return Err(CommandError::invalid(format!("cannot evaluate '{path}': {error}"))),
    };
    let status = ctx.status()?;
    ctx.debugger.sync_value_handles(status.stop_generation);
    let handle = ctx.debugger.register_value_children(value.children);
    let mut data = PrintData::new(path.to_string(), &value).with_stop(status.stop_generation);
    data.variable = data.variable.with_children_handle(handle);
    Ok(ResponseData::Print(data))
}

/// `print <stop>.<handle>` (or `#<handle>`): the variable a `locals` row's handle
/// expands, read again in the current stop.
fn print_handle(ctx: &mut Ctx<'_>, handle: HandleParam) -> CommandResult
{
    let status = ctx.status()?;
    if handle.stop.is_some_and(|stop| stop != status.stop_generation) {
        return Err(DebuggerError::StaleHandle.into());
    }
    ctx.debugger.sync_value_handles(status.stop_generation);
    let path = ctx
        .debugger
        .value_handle_path(handle.handle)
        .map(str::to_owned)
        .ok_or_else(|| {
            CommandError::invalid(format!(
                "handle {handle} names no variable of this stop; expand it with 'expand_value {handle}'"
            ))
        })?;
    print(ctx, &path)
}

/// Evaluate `expression` (parsed as `path`) in an async frame: looks up a variable name
/// (or a dotted field path rooted at one) in the frame's upvars and locals.
fn evaluate_async(
    ctx: &Ctx<'_>,
    frame: ferros_core::AsyncFrame,
    expression: &str,
    path: &Path,
) -> Result<(ValueNode, u64), CommandError>
{
    let stamped = ctx.controller().async_frame_variables_stamped(frame)?;
    let stop_generation = stamped.stop_generation;
    let mut node = stamped
        .value
        .upvars
        .into_iter()
        .chain(stamped.value.locals)
        .find(|candidate| candidate.name == path.root())
        .ok_or_else(|| CommandError::invalid(format!("no variable named '{}' in the selected async frame", path.root())))?;
    if path.is_variable() {
        return Ok((node, stop_generation));
    }
    if expression.contains(['*', '[', ']', '(', ')', '"']) {
        return Err(CommandError::invalid(format!(
            "cannot evaluate '{path}' in an async frame: only local names and field paths are supported"
        )));
    }
    for field in expression.split('.').skip(1) {
        let Some(children) = node.children else {
            return Err(CommandError::invalid(format!(
                "cannot evaluate '{path}': '{}' has no fields",
                node.name
            )));
        };
        if !matches!(children.kind, ChildKind::Fields | ChildKind::Pointee) {
            return Err(CommandError::invalid(format!(
                "cannot evaluate '{path}': '{}' has no field '{field}'",
                node.name
            )));
        }
        node = find_child_node(ctx, stop_generation, children.handle, children.count, field)?
            .ok_or_else(|| CommandError::invalid(format!("cannot evaluate '{path}': no field '{field}'")))?;
    }
    Ok((node, stop_generation))
}

/// Find a child named `name` among the `total` children of `handle` within `stop_generation`.
fn find_child_node(
    ctx: &Ctx<'_>,
    stop_generation: u64,
    handle: ValueHandle,
    total: u64,
    name: &str,
) -> Result<Option<ValueNode>, CommandError>
{
    let mut next = 0;
    while next < total {
        let want = usize::try_from(total - next).unwrap_or(usize::MAX).min(MAX_PAGE);
        let stamped = ctx.controller().expand_value_stamped(handle, next, want)?;
        if stamped.stop_generation != stop_generation {
            return Err(DebuggerError::StaleHandle.into());
        }
        let nodes = stamped.value;
        if nodes.is_empty() {
            break;
        }
        next = next.saturating_add(u64::try_from(nodes.len()).unwrap_or(u64::MAX));
        if let Some(found) = nodes.into_iter().find(|node| node.name == name) {
            return Ok(Some(found));
        }
    }
    Ok(None)
}

/// `expand_value <handle> [start [count]]`: expand a page of a value's children by handle.
pub struct ExpandValue;

impl ReplCommand for ExpandValue
{
    fn names(&self) -> &'static [&'static str]
    {
        &["expand_value"]
    }

    fn summary(&self) -> &'static str
    {
        "expand a value's children by handle"
    }

    fn help(&self) -> &'static str
    {
        "expand_value <handle> [start [count]] [--stop <n>]\n\nExpand a page of children for a stop-scoped handle returned \
         by locals, globals, print, or expand_value: the #<handle> at the end of a text line, children_handle \
         in JSON, or an agent view's stop-qualified h (<stop>.<handle>, as 7.1), which fails with stale_handle \
         once the session has left that stop. start defaults to 0 and count defaults to 16 (at most 4096). When --stop <n> is given, the command \
         fails with stale_handle unless the session is still at stop <n>. Handles expire when the program \
         resumes or its memory or registers change."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        const USAGE: &str = "usage: expand_value <handle> [start [count]] [--stop <n>]";
        let mut positional = Vec::new();
        let mut expected_stop = None;
        let mut tokens = args.split_whitespace();
        while let Some(token) = tokens.next() {
            if token == "--stop" {
                let raw = tokens.next().ok_or_else(|| CommandError::invalid(USAGE))?;
                if expected_stop.is_some() {
                    return Err(CommandError::invalid(USAGE));
                }
                expected_stop = Some(parse_number(raw)?);
            } else if let Some(raw) = token.strip_prefix("--stop=") {
                if expected_stop.is_some() {
                    return Err(CommandError::invalid(USAGE));
                }
                expected_stop = Some(parse_number(raw)?);
            } else {
                positional.push(token);
            }
        }
        let (handle_str, start_str, count_str) = match positional.as_slice() {
            [handle] => (*handle, None, None),
            [handle, start] => (*handle, Some(*start), None),
            [handle, start, count] => (*handle, Some(*start), Some(*count)),
            _ => return Err(CommandError::invalid(USAGE)),
        };
        let handle = HandleParam::parse(handle_str)
            .ok_or_else(|| CommandError::invalid(format!("invalid handle '{handle_str}' (use 4 or <stop>.<handle>)")))?;
        let expected_stop = qualified_stop(handle, expected_stop)?;
        let handle_id = handle.handle;
        let start_u64 = match start_str {
            Some(text) => parse_number(text)?,
            None => 0,
        };
        let count = count_str.map(parse_number).transpose()?;
        expand_value(ctx, handle_id, start_u64, count, expected_stop)
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        let params: ExpandValueParams = decode("expand_value", args)?;
        let stop = qualified_stop(params.handle, params.stop)?;
        expand_value(ctx, params.handle.handle, params.start.unwrap_or(0), params.count, stop)
    }
}

/// The stop a handle must belong to: its qualifier, or `stop` (`--stop`); both must agree.
fn qualified_stop(handle: HandleParam, stop: Option<u64>) -> Result<Option<u64>, CommandError>
{
    match (handle.stop, stop) {
        (Some(qualifier), Some(stop)) if qualifier != stop => Err(CommandError::invalid(format!(
            "handle {handle} belongs to stop {qualifier}, not stop {stop}"
        ))),
        (qualifier, stop) => Ok(qualifier.or(stop)),
    }
}

/// Expand `count` (default [`FormatOptions::max_elements`], at most [`MAX_PAGE`]) children
/// of handle `handle_id` from `start_u64`. When `expected_stop` is `Some`, fails with
/// `stale_handle` unless the session is still at that stop generation.
fn expand_value(
    ctx: &mut Ctx<'_>,
    handle_id: u64,
    start_u64: u64,
    count: Option<u64>,
    expected_stop: Option<u64>,
) -> CommandResult
{
    let start = usize::try_from(start_u64)
        .map_err(|_| CommandError::invalid(format!("start index '{start_u64}' is too large")))?;
    let count = match count {
        Some(raw) => usize::try_from(raw).map_err(|_| CommandError::invalid(format!("count '{raw}' is too large")))?,
        None => FormatOptions::default().max_elements,
    };

    let status = ctx.status()?;
    if status.state == SessionState::NotStarted {
        return Err(DebuggerError::NotAttached.into());
    }
    if status.running || status.state != SessionState::Stopped {
        return Err(DebuggerError::NotStopped.into());
    }

    if let Some(expected) = expected_stop
        && expected != status.stop_generation
    {
        return Err(DebuggerError::StaleHandle.into());
    }

    ctx.debugger.sync_value_handles(status.stop_generation);
    let entry = ctx
        .debugger
        .lookup_value_handle(handle_id)
        .ok_or(DebuggerError::StaleHandle)?;

    let stamped = ctx.controller().expand_value_stamped(entry.handle, start_u64, count)?;
    if stamped.stop_generation != status.stop_generation {
        ctx.debugger.sync_value_handles(stamped.stop_generation);
        return Err(DebuggerError::StaleHandle.into());
    }

    let children = stamped
        .value
        .iter()
        .map(|node| {
            let child_handle = ctx.debugger.register_value_children(node.children);
            Variable::from_node(node, child_handle)
        })
        .collect();

    Ok(ResponseData::ValueChildren(ValueChildrenPage {
        handle: handle_id,
        start,
        total: usize::try_from(entry.count).ok(),
        children,
        stop: Some(stamped.stop_generation),
    }))
}

/// `query <path> | <stage> ...`: filter, project and count a collection in the selected
/// frame, server-side, within budgets (see `values/query`).
pub struct Query;

impl ReplCommand for Query
{
    fn names(&self) -> &'static [&'static str]
    {
        &["query"]
    }

    fn summary(&self) -> &'static str
    {
        "filter, project and count a collection, read-only and within budgets"
    }

    fn help(&self) -> &'static str
    {
        "query <path> | <stage> | ... [--start <n>]\n\nRun read-only stages over a value of the selected frame, with \
         the path in print's grammar (a local or static, or a field of one):\n  len | count   how many elements\n  keys          \
         the names of the elements (map keys, field names, [n] for a sequence)\n  first n | slice a..b   elements by \
         position\n  map <rel>     each element's value at a path relative to it (.field, [i], *)\n  where <rel> <op> <literal>\
         \n                op: == != < <= > >=; literal: an integer, true, false, 'c' or \"text\"\n  where <rel> is \
         <Variant>   elements whose enum value at <rel> holds that variant (Err, or Result::Err)\n  min | max      the \
         least or greatest integer, bool, char or string element\n  variants      how many elements hold each enum \
         variant\n\nA query with no stage prints the value itself. Elements are read in memory order, up to \
         100,000 elements, 16 MiB and 250 ms; a partial result names its budget and the cursor to resume from with \
         --start <n> (or \"start\" in JSON). A query only reads memory: it calls no function and does no arithmetic. \
         Results with children end in #<handle>, which expand_value takes."
    }

    fn run(&self, ctx: &mut Ctx<'_>, args: &str) -> CommandResult
    {
        let (text, start) = split_start(args)?;
        query(ctx, text, start.unwrap_or(0))
    }

    fn run_structured(&self, ctx: &mut Ctx<'_>, args: &Map<String, Value>) -> CommandResult
    {
        let params: QueryParams = decode("query", args)?;
        query(ctx, params.query.trim(), params.start.unwrap_or(0))
    }
}

/// Split a trailing `--start <n>` off a query's text.
fn split_start(args: &str) -> Result<(&str, Option<u64>), CommandError>
{
    match args.rsplit_once(" --start ") {
        Some((text, raw)) => Ok((text.trim(), Some(parse_number(raw.trim())?))),
        None => Ok((args.trim(), None)),
    }
}

/// Run the query `text` over the selected frame from source position `start`, and answer
/// with its result. Result nodes take children handles, as `print` does.
fn query(ctx: &mut Ctx<'_>, text: &str, start: u64) -> CommandResult
{
    if text.is_empty() {
        return Err(CommandError::invalid("usage: query <path> | <stage> ... [--start <n>]"));
    }
    let query = ValueQuery::parse(text).map_err(|error| CommandError::invalid(format!("cannot run '{text}': {error}")))?;
    let status = ctx.status()?;
    if ctx.debugger.selected_task(status.stop_generation).is_some() {
        return Err(CommandError::invalid(
            "query reads the selected frame's locals and statics, not an async task's; select a frame instead",
        ));
    }
    let query_text = query.to_string();
    let stamped = ctx.controller().query_stamped(query, start)?;
    let stop = stamped.stop_generation;
    ctx.debugger.sync_value_handles(stop);
    let output = stamped.value;
    let answer = match output.value {
        QueryValue::Node(node) => QueryAnswer::Node {
            variable: query_variable(ctx, &node),
        },
        QueryValue::Count(count) => QueryAnswer::Count { count },
        QueryValue::Keys(keys) => QueryAnswer::Keys { keys },
        QueryValue::Nodes(nodes) => QueryAnswer::Nodes {
            nodes: nodes.iter().map(|node| query_variable(ctx, node)).collect(),
        },
        QueryValue::Extreme(node) => QueryAnswer::Extreme {
            variable: node.as_ref().map(|node| query_variable(ctx, node)),
        },
        QueryValue::Variants { counts, other } => QueryAnswer::Variants {
            counts: counts
                .into_iter()
                .map(|count| QueryVariantCount {
                    name: count.name,
                    count: count.count,
                })
                .collect(),
            other,
        },
    };
    Ok(ResponseData::Query(QueryResult {
        query: query_text,
        answer,
        visited: output.visited,
        total: output.total,
        budget_exceeded: output.budget_exceeded.map(|exceeded| QueryBudgetExceeded {
            limit: exceeded.limit.as_str().to_owned(),
            cursor: exceeded.cursor,
        }),
        skipped: output.skipped,
        first_error: output.first_error,
        incomplete: output.incomplete,
        stop: Some(stop),
    }))
}

/// A query's result node as a wire variable, with a children handle when it expands.
fn query_variable(ctx: &mut Ctx<'_>, node: &ValueNode) -> ferros_protocol::Variable
{
    let handle = ctx.debugger.register_value_children(node.children);
    ferros_protocol::Variable::from_node(node, handle)
}

